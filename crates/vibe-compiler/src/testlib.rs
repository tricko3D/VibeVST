#[derive(Clone, Debug, PartialEq)]
pub struct Signal {
    pub rate: f64,
    pub left: Vec<f64>,
    pub right: Vec<f64>,
}

impl Signal {
    pub fn len(&self) -> usize {
        self.left.len()
    }

    pub fn is_empty(&self) -> bool {
        self.left.is_empty()
    }

    fn window(&self, from: Option<f64>, to: Option<f64>) -> std::ops::Range<usize> {
        let index =
            |seconds: f64| ((seconds * self.rate).round().max(0.0) as usize).min(self.len());
        let start = from.map(index).unwrap_or(0);
        let end = to.map(index).unwrap_or(self.len()).max(start);
        start..end
    }

    fn samples(&self, range: std::ops::Range<usize>) -> impl Iterator<Item = f64> + '_ {
        self.left[range.clone()]
            .iter()
            .chain(self.right[range].iter())
            .copied()
    }

    pub fn peak(&self, from: Option<f64>, to: Option<f64>) -> f64 {
        self.samples(self.window(from, to))
            .fold(0.0, |peak, x| peak.max(x.abs()))
    }

    pub fn rms(&self, from: Option<f64>, to: Option<f64>) -> f64 {
        let range = self.window(from, to);
        let count = 2 * range.len();
        if count == 0 {
            return 0.0;
        }
        (self.samples(range).map(|x| x * x).sum::<f64>() / count as f64).sqrt()
    }

    pub fn dc(&self, from: Option<f64>, to: Option<f64>) -> f64 {
        let range = self.window(from, to);
        let count = 2 * range.len();
        if count == 0 {
            return 0.0;
        }
        self.samples(range).sum::<f64>() / count as f64
    }

    pub fn pitch(&self, from: Option<f64>, to: Option<f64>) -> Option<f64> {
        let range = self.window(from, to);
        let mono: Vec<f64> = range
            .map(|i| 0.5 * (self.left[i] + self.right[i]))
            .collect();
        estimate_pitch(&mono, self.rate)
    }
}

fn estimate_pitch(samples: &[f64], rate: f64) -> Option<f64> {
    let min_lag = (rate / 5000.0).floor().max(2.0) as usize;
    let max_lag = (rate / 20.0).ceil() as usize;
    if samples.len() < 2 * max_lag {
        return None;
    }
    let window = (samples.len() - (max_lag + 1)).min(8192);
    let mut difference = vec![0.0; max_lag + 2];
    for lag in 1..=max_lag + 1 {
        difference[lag] = (0..window)
            .map(|i| (samples[i] - samples[i + lag]).powi(2))
            .sum();
    }
    let mut normalized = vec![1.0; max_lag + 2];
    let mut running = 0.0;
    for lag in 1..=max_lag + 1 {
        running += difference[lag];
        normalized[lag] = if running > 0.0 {
            difference[lag] * lag as f64 / running
        } else {
            1.0
        };
    }
    let threshold = 0.15;
    let mut chosen = None;
    let mut lag = min_lag;
    while lag <= max_lag {
        if normalized[lag] < threshold {
            while lag < max_lag && normalized[lag + 1] < normalized[lag] {
                lag += 1;
            }
            chosen = Some(lag);
            break;
        }
        lag += 1;
    }
    let lag = chosen.or_else(|| {
        (min_lag..=max_lag)
            .min_by(|a, b| normalized[*a].total_cmp(&normalized[*b]))
            .filter(|best| normalized[*best] < 0.5)
    })?;
    let (before, at, after) = (normalized[lag - 1], normalized[lag], normalized[lag + 1]);
    let curvature = before - 2.0 * at + after;
    let offset = if curvature.abs() > f64::EPSILON {
        0.5 * (before - after) / curvature
    } else {
        0.0
    };
    Some(rate / (lag as f64 + offset.clamp(-1.0, 1.0)))
}

#[derive(Clone, Debug, PartialEq)]
pub enum InputSpec {
    Silence,
    Impulse,
    Sine(f64),
    Noise(u64),
    Sweep { from: f64, to: f64 },
    Scaled(Box<InputSpec>, f64),
    Sum(Box<InputSpec>, Box<InputSpec>),
}

impl InputSpec {
    pub fn sample(&self, index: usize, rate: f64, length: usize) -> f64 {
        match self {
            InputSpec::Silence => 0.0,
            InputSpec::Impulse => {
                if index == 0 {
                    1.0
                } else {
                    0.0
                }
            }
            InputSpec::Sine(freq) => (std::f64::consts::TAU * freq * index as f64 / rate).sin(),
            InputSpec::Noise(seed) => white_noise(*seed, index as u64),
            InputSpec::Sweep { from, to } => {
                let duration = length.max(1) as f64 / rate;
                let t = index as f64 / rate;
                let ratio = to / from;
                let phase = from * duration / ratio.ln() * (ratio.powf(t / duration) - 1.0);
                (std::f64::consts::TAU * phase).sin()
            }
            InputSpec::Scaled(inner, gain) => inner.sample(index, rate, length) * gain,
            InputSpec::Sum(a, b) => a.sample(index, rate, length) + b.sample(index, rate, length),
        }
    }

    pub fn describe(&self) -> String {
        match self {
            InputSpec::Silence => "silence".into(),
            InputSpec::Impulse => "impulse()".into(),
            InputSpec::Sine(freq) => format!("sine({freq}Hz)"),
            InputSpec::Noise(seed) => format!("noise(seed: {seed})"),
            InputSpec::Sweep { from, to } => format!("sweep({from}Hz to {to}Hz)"),
            InputSpec::Scaled(inner, gain) => format!("{} * {gain}", inner.describe()),
            InputSpec::Sum(a, b) => format!("{} + {}", a.describe(), b.describe()),
        }
    }
}

pub fn white_noise(seed: u64, index: u64) -> f64 {
    let mut x =
        seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ index.wrapping_mul(0xBF58_476D_1CE4_E5B9);
    x ^= x >> 30;
    x = x.wrapping_mul(0xBF58_476D_1CE4_E5B9);
    x ^= x >> 27;
    x = x.wrapping_mul(0x94D0_49BB_1331_11EB);
    x ^= x >> 31;
    (x >> 11) as f64 / (1u64 << 52) as f64 - 1.0
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct NoteSpec {
    pub pitch: f64,
    pub at: f64,
    pub length: f64,
    pub velocity: f64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct RenderRequest {
    pub params: Vec<(usize, f64)>,
    pub notes: Vec<NoteSpec>,
    pub input: Option<InputSpec>,
    pub seconds: f64,
    pub rate: f64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct CheckFailure {
    pub site: Option<u32>,
    pub message: String,
    pub time: f64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct RenderOutput {
    pub signal: Signal,
    pub failures: Vec<CheckFailure>,
}

pub trait TestHost {
    fn render(&mut self, request: &RenderRequest) -> Result<RenderOutput, String>;
}

#[cfg(test)]
mod tests {
    use super::estimate_pitch;

    #[test]
    fn pitch_of_a_window_exactly_three_lags_long() {
        let rate = 48000.0;
        let max_lag = (rate / 20.0) as usize;
        for length in [2 * max_lag, 3 * max_lag, 3 * max_lag + 1] {
            let samples: Vec<f64> = (0..length)
                .map(|i| (std::f64::consts::TAU * 440.0 * i as f64 / rate).sin())
                .collect();
            let pitch = estimate_pitch(&samples, rate).expect("a pitch");
            assert!(
                (pitch - 440.0).abs() < 1.0,
                "{length} samples gave {pitch} Hz"
            );
        }
    }
}
