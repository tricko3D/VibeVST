pub type Dim = i8;

pub const PLAIN: Dim = 0;
pub const TIME: Dim = 1;
pub const FREQ: Dim = -1;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum UnitSuffix {
    Hz,
    KHz,
    Ms,
    S,
    Db,
    St,
    Ct,
    Beat,
    Bar,
}

impl UnitSuffix {
    pub const ALL: [UnitSuffix; 9] = [
        UnitSuffix::Hz,
        UnitSuffix::KHz,
        UnitSuffix::Ms,
        UnitSuffix::S,
        UnitSuffix::Db,
        UnitSuffix::St,
        UnitSuffix::Ct,
        UnitSuffix::Beat,
        UnitSuffix::Bar,
    ];

    pub fn from_suffix(text: &str) -> Option<UnitSuffix> {
        UnitSuffix::ALL
            .into_iter()
            .find(|unit| unit.suffix() == text)
    }

    pub fn suffix(self) -> &'static str {
        match self {
            UnitSuffix::Hz => "Hz",
            UnitSuffix::KHz => "kHz",
            UnitSuffix::Ms => "ms",
            UnitSuffix::S => "s",
            UnitSuffix::Db => "dB",
            UnitSuffix::St => "st",
            UnitSuffix::Ct => "ct",
            UnitSuffix::Beat => "beat",
            UnitSuffix::Bar => "bar",
        }
    }

    pub fn is_logarithmic(self) -> bool {
        matches!(self, UnitSuffix::Db | UnitSuffix::St | UnitSuffix::Ct)
    }

    pub fn is_tempo(self) -> bool {
        matches!(self, UnitSuffix::Beat | UnitSuffix::Bar)
    }

    pub fn convert(self, written: f64) -> Option<(f64, Dim)> {
        Some(match self {
            UnitSuffix::Hz => (written, FREQ),
            UnitSuffix::KHz => (written * 1000.0, FREQ),
            UnitSuffix::Ms => (written / 1000.0, TIME),
            UnitSuffix::S => (written, TIME),
            UnitSuffix::Db => (10f64.powf(written / 20.0), PLAIN),
            UnitSuffix::St => (2f64.powf(written / 12.0), PLAIN),
            UnitSuffix::Ct => (2f64.powf(written / 1200.0), PLAIN),
            UnitSuffix::Beat | UnitSuffix::Bar => return None,
        })
    }
}

pub fn dim_name(dim: Dim) -> String {
    match dim {
        PLAIN => "float".into(),
        TIME => "Time".into(),
        FREQ => "Freq".into(),
        other => format!("time^{other}"),
    }
}

pub fn unit_hint(dim: Dim) -> &'static str {
    match dim {
        TIME => "add a unit: `10ms` or `1s`",
        FREQ => "add a unit: `440Hz` or `2kHz`",
        _ => "remove the unit",
    }
}
