pub const IR_VERSION: u32 = 2;
pub const CONTROL_PERIOD: usize = 32;
pub const MAX_VOICES: u32 = 128;
pub const MAX_PARAMS: usize = 128;
pub const MAX_DELAY_SECONDS: f64 = 20.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ValueId(pub u32);

impl ValueId {
    pub fn index(self) -> usize {
        self.0 as usize
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Rate {
    Const,
    Prepare,
    Control,
    Audio,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PluginKind {
    Instrument,
    Effect,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StealPolicy {
    Oldest,
    Quietest,
    Lowest,
    Highest,
    Never,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum NoteField {
    Pitch,
    Freq,
    Velocity,
    ReleaseVelocity,
    Gate,
    KeyDown,
    Pressure,
    Timbre,
    Age,
    Id,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Input {
    AudioIn(u8),
    VoiceSum(u8),
    Param(u32),
    SampleRate,
    Note(NoteField),
}

impl Input {
    pub fn rate(self) -> Rate {
        match self {
            Input::AudioIn(_) | Input::VoiceSum(_) => Rate::Audio,
            Input::Note(NoteField::Gate | NoteField::KeyDown | NoteField::Age) => Rate::Audio,
            Input::Note(_) | Input::Param(_) => Rate::Control,
            Input::SampleRate => Rate::Prepare,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum UnOp {
    Neg,
    Not,
    Abs,
    Sqrt,
    Exp,
    Ln,
    Log2,
    Log10,
    Sin,
    Cos,
    Tan,
    Tanh,
    Floor,
    Trunc,
    IsFinite,
}

impl UnOp {
    pub fn apply(self, a: f64) -> f64 {
        match self {
            UnOp::Neg => -a,
            UnOp::Not => truth(a == 0.0),
            UnOp::Abs => a.abs(),
            UnOp::Sqrt => a.sqrt(),
            UnOp::Exp => a.exp(),
            UnOp::Ln => a.ln(),
            UnOp::Log2 => a.log2(),
            UnOp::Log10 => a.log10(),
            UnOp::Sin => a.sin(),
            UnOp::Cos => a.cos(),
            UnOp::Tan => a.tan(),
            UnOp::Tanh => a.tanh(),
            UnOp::Floor => a.floor(),
            UnOp::Trunc => a.trunc(),
            UnOp::IsFinite => truth(a.is_finite()),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum BinOp {
    Add,
    Sub,
    Mul,
    Div,
    FloorDiv,
    FloorMod,
    Pow,
    Min,
    Max,
    Lt,
    Le,
    Gt,
    Ge,
    Eq,
    Ne,
    And,
    Or,
}

impl BinOp {
    pub fn apply(self, a: f64, b: f64) -> f64 {
        match self {
            BinOp::Add => a + b,
            BinOp::Sub => a - b,
            BinOp::Mul => a * b,
            BinOp::Div => a / b,
            BinOp::FloorDiv => (a / b).floor(),
            BinOp::FloorMod => a - b * (a / b).floor(),
            BinOp::Pow => a.powf(b),
            BinOp::Min => a.min(b),
            BinOp::Max => a.max(b),
            BinOp::Lt => truth(a < b),
            BinOp::Le => truth(a <= b),
            BinOp::Gt => truth(a > b),
            BinOp::Ge => truth(a >= b),
            BinOp::Eq => truth(a == b),
            BinOp::Ne => truth(a != b),
            BinOp::And => truth(a != 0.0 && b != 0.0),
            BinOp::Or => truth(a != 0.0 || b != 0.0),
        }
    }
}

pub fn truth(value: bool) -> f64 {
    if value { 1.0 } else { 0.0 }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Interpolation {
    Linear,
    Cubic,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Inst {
    Const(f64),
    Input(Input),
    LoadState(u32),
    StoreState(u32, ValueId),
    Unary(UnOp, ValueId),
    Binary(BinOp, ValueId, ValueId),
    Select(ValueId, ValueId, ValueId),
    Noise(u32),
    DelayRead(u32, ValueId, Interpolation),
    DelayWrite(u32, ValueId),
    Assert(ValueId, u32),
}

impl Inst {
    pub fn minimum_rate(&self) -> Option<Rate> {
        match *self {
            Inst::LoadState(_)
            | Inst::StoreState(..)
            | Inst::Noise(_)
            | Inst::DelayRead(..)
            | Inst::DelayWrite(..) => Some(Rate::Audio),
            Inst::Input(input) => Some(input.rate()),
            _ => None,
        }
    }

    pub fn operands(&self) -> Vec<ValueId> {
        match *self {
            Inst::Const(_) | Inst::Input(_) | Inst::LoadState(_) | Inst::Noise(_) => Vec::new(),
            Inst::StoreState(_, a)
            | Inst::Unary(_, a)
            | Inst::Assert(a, _)
            | Inst::DelayRead(_, a, _)
            | Inst::DelayWrite(_, a) => vec![a],
            Inst::Binary(_, a, b) => vec![a, b],
            Inst::Select(c, a, b) => vec![c, a, b],
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Body {
    pub insts: Vec<Inst>,
    pub rates: Vec<Rate>,
    pub state_init: Vec<ValueId>,
    pub state_names: Vec<String>,
    pub noise_count: u32,
    pub delay_lines: Vec<f64>,
    pub outputs: [ValueId; 2],
    pub done_when: Option<ValueId>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum ParamUnit {
    Plain,
    Hz,
    Seconds,
    Db,
    Semitones,
    Cents,
    Custom(String),
}

impl ParamUnit {
    pub fn to_code(&self, display: f64) -> f64 {
        match self {
            ParamUnit::Db => 10f64.powf(display / 20.0),
            ParamUnit::Semitones => 2f64.powf(display / 12.0),
            ParamUnit::Cents => 2f64.powf(display / 1200.0),
            _ => display,
        }
    }

    pub fn to_display(&self, code: f64) -> f64 {
        match self {
            ParamUnit::Db => 20.0 * code.log10(),
            ParamUnit::Semitones => 12.0 * code.log2(),
            ParamUnit::Cents => 1200.0 * code.log2(),
            _ => code,
        }
    }

    pub fn format(&self, display: f64) -> String {
        match self {
            ParamUnit::Plain => format!("{display:.3}"),
            ParamUnit::Hz if display.abs() >= 1000.0 => format!("{:.2} kHz", display / 1000.0),
            ParamUnit::Hz => format!("{display:.1} Hz"),
            ParamUnit::Seconds if display.abs() < 1.0 => format!("{:.1} ms", display * 1000.0),
            ParamUnit::Seconds => format!("{display:.2} s"),
            ParamUnit::Db => format!("{display:.1} dB"),
            ParamUnit::Semitones => format!("{display:.2} st"),
            ParamUnit::Cents => format!("{display:.1} ct"),
            ParamUnit::Custom(unit) => format!("{display:.2} {unit}"),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum ParamRange {
    Continuous {
        min: f64,
        max: f64,
        log: bool,
    },
    Integer {
        min: i64,
        max: i64,
    },
    Choice {
        labels: Vec<String>,
        values: Vec<f64>,
    },
    Toggle,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Param {
    pub name: String,
    pub label: String,
    pub unit: ParamUnit,
    pub range: ParamRange,
    pub default: f64,
    pub smooth_seconds: Option<f64>,
    pub previous_names: Vec<String>,
}

impl Param {
    pub fn clamp(&self, code: f64) -> f64 {
        match &self.range {
            ParamRange::Continuous { min, max, .. } => {
                let display = self.unit.to_display(code);
                if display.is_nan() {
                    return self.default;
                }
                self.unit.to_code(display.clamp(*min, *max))
            }
            ParamRange::Integer { min, max } => code.round().clamp(*min as f64, *max as f64),
            ParamRange::Choice { values, .. } => nearest(values, code),
            ParamRange::Toggle => truth(code >= 0.5),
        }
    }

    pub fn normalize(&self, code: f64) -> f64 {
        match &self.range {
            ParamRange::Continuous { min, max, log } => {
                let display = self.unit.to_display(self.clamp(code));
                if (max - min).abs() < f64::EPSILON {
                    0.0
                } else if *log {
                    (display / min).ln() / (max / min).ln()
                } else {
                    (display - min) / (max - min)
                }
            }
            ParamRange::Integer { min, max } => {
                if max == min {
                    0.0
                } else {
                    (self.clamp(code) - *min as f64) / (*max - *min) as f64
                }
            }
            ParamRange::Choice { values, .. } => {
                let index = values
                    .iter()
                    .position(|v| *v == self.clamp(code))
                    .unwrap_or(0);
                if values.len() <= 1 {
                    0.0
                } else {
                    index as f64 / (values.len() - 1) as f64
                }
            }
            ParamRange::Toggle => self.clamp(code),
        }
    }

    pub fn denormalize(&self, normalized: f64) -> f64 {
        let n = normalized.clamp(0.0, 1.0);
        match &self.range {
            ParamRange::Continuous { min, max, log } => {
                let display = if *log {
                    min * (max / min).powf(n)
                } else {
                    min + (max - min) * n
                };
                self.unit.to_code(display)
            }
            ParamRange::Integer { min, max } => (*min as f64 + (*max - *min) as f64 * n).round(),
            ParamRange::Choice { values, .. } => {
                let index = (n * (values.len().saturating_sub(1)) as f64).round() as usize;
                values[index.min(values.len() - 1)]
            }
            ParamRange::Toggle => truth(n >= 0.5),
        }
    }

    pub fn format(&self, code: f64) -> String {
        match &self.range {
            ParamRange::Choice { labels, values } => {
                let index = values
                    .iter()
                    .position(|v| *v == self.clamp(code))
                    .unwrap_or(0);
                labels[index].clone()
            }
            ParamRange::Toggle => if code >= 0.5 { "on" } else { "off" }.to_string(),
            ParamRange::Integer { .. } => format!("{}", code.round() as i64),
            ParamRange::Continuous { .. } => self.unit.format(self.unit.to_display(code)),
        }
    }
}

fn nearest(values: &[f64], code: f64) -> f64 {
    values
        .iter()
        .copied()
        .min_by(|a, b| (a - code).abs().total_cmp(&(b - code).abs()))
        .unwrap_or(code)
}

#[derive(Clone, Debug, PartialEq)]
pub struct AssertSite {
    pub message: String,
    pub location: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Program {
    pub ir_version: u32,
    pub name: String,
    pub kind: PluginKind,
    pub params: Vec<Param>,
    pub voices: u32,
    pub steal: StealPolicy,
    pub input_channels: u8,
    pub voice: Option<Body>,
    pub process: Option<Body>,
    pub asserts: Vec<AssertSite>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ValidationError(pub String);

impl Program {
    pub fn validate(&self) -> Result<(), ValidationError> {
        if self.ir_version != IR_VERSION {
            return Err(ValidationError(format!(
                "IR version {} is not supported; expected {IR_VERSION}",
                self.ir_version
            )));
        }
        if self.params.len() > MAX_PARAMS {
            return Err(ValidationError(format!(
                "{} parameters exceed the limit of {MAX_PARAMS}",
                self.params.len()
            )));
        }
        if self.voices == 0 || self.voices > MAX_VOICES {
            return Err(ValidationError(format!(
                "voice count {} is outside 1 to {MAX_VOICES}",
                self.voices
            )));
        }
        match self.kind {
            PluginKind::Instrument if self.voice.is_none() => {
                return Err(ValidationError("an instrument needs a voice body".into()));
            }
            PluginKind::Effect if self.process.is_none() => {
                return Err(ValidationError("an effect needs a process body".into()));
            }
            _ => {}
        }
        for body in self.voice.iter().chain(self.process.iter()) {
            self.validate_body(body)?;
        }
        Ok(())
    }

    fn validate_body(&self, body: &Body) -> Result<(), ValidationError> {
        let slots = body.state_init.len() as u32;
        if body.rates.len() != body.insts.len() {
            return Err(ValidationError("every instruction needs a rate".into()));
        }
        if body.state_names.len() != body.state_init.len() {
            return Err(ValidationError("every state slot needs a name".into()));
        }
        if let Some(length) = body
            .delay_lines
            .iter()
            .find(|length| !(**length > 0.0 && **length <= MAX_DELAY_SECONDS))
        {
            return Err(ValidationError(format!(
                "delay line length {length} s is outside 0 to {MAX_DELAY_SECONDS} s"
            )));
        }
        let lines = body.delay_lines.len() as u32;
        for (index, inst) in body.insts.iter().enumerate() {
            let rate = body.rates[index];
            for operand in inst.operands() {
                if operand.index() >= index {
                    return Err(ValidationError(format!(
                        "instruction {index} reads value {} before it exists",
                        operand.0
                    )));
                }
                if body.rates[operand.index()] > rate {
                    return Err(ValidationError(format!(
                        "instruction {index} runs slower than its operand {}",
                        operand.0
                    )));
                }
            }
            if let Some(required) = inst.minimum_rate()
                && rate < required
            {
                return Err(ValidationError(format!(
                    "instruction {index} must run at {required:?} rate"
                )));
            }
            match *inst {
                Inst::LoadState(slot) | Inst::StoreState(slot, _) if slot >= slots => {
                    return Err(ValidationError(format!(
                        "instruction {index} uses missing state slot {slot}"
                    )));
                }
                Inst::DelayRead(line, ..) | Inst::DelayWrite(line, _) if line >= lines => {
                    return Err(ValidationError(format!(
                        "instruction {index} uses missing delay line {line}"
                    )));
                }
                Inst::Noise(slot) if slot >= body.noise_count => {
                    return Err(ValidationError(format!(
                        "instruction {index} uses missing noise slot {slot}"
                    )));
                }
                Inst::Assert(_, site) if site as usize >= self.asserts.len() => {
                    return Err(ValidationError(format!(
                        "instruction {index} uses missing assert site {site}"
                    )));
                }
                Inst::Input(Input::Param(param)) if param as usize >= self.params.len() => {
                    return Err(ValidationError(format!(
                        "instruction {index} reads missing parameter {param}"
                    )));
                }
                _ => {}
            }
        }
        let count = body.insts.len();
        for init in &body.state_init {
            if init.index() >= count || body.rates[init.index()] > Rate::Control {
                return Err(ValidationError(format!(
                    "state initializer {} is missing or runs at audio rate",
                    init.0
                )));
            }
        }
        for output in body.outputs.iter().chain(body.done_when.iter()) {
            if output.index() >= count {
                return Err(ValidationError(format!(
                    "output refers to missing value {}",
                    output.0
                )));
            }
        }
        Ok(())
    }
}
