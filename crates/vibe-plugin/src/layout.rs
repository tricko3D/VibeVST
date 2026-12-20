use std::collections::BTreeMap;
use vibe_ir::{MAX_PARAMS, Param, ParamRange, ParamUnit};

pub const SLOTS: usize = MAX_PARAMS;
pub const SUSTAIN_ID: u32 = SLOTS as u32;
pub const EMPTY_TITLE: &str = "–";

pub struct Layout {
    pub params: Vec<Param>,
    pub slot_of_param: Vec<usize>,
    param_in_slot: [Option<usize>; SLOTS],
}

impl Layout {
    pub fn new(params: Vec<Param>, slot_of_param: Vec<usize>) -> Layout {
        let mut param_in_slot = [None; SLOTS];
        for (index, slot) in slot_of_param.iter().enumerate() {
            param_in_slot[*slot] = Some(index);
        }
        Layout {
            params,
            slot_of_param,
            param_in_slot,
        }
    }

    pub fn empty() -> Layout {
        Layout::new(Vec::new(), Vec::new())
    }

    pub fn in_slot(&self, slot: u32) -> Option<(usize, &Param)> {
        let index = (*self.param_in_slot.get(slot as usize)?)?;
        Some((index, &self.params[index]))
    }

    pub fn slotted(&self) -> impl Iterator<Item = (usize, usize, &Param)> {
        self.params
            .iter()
            .enumerate()
            .map(|(index, param)| (index, self.slot_of_param[index], param))
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct SlotTable {
    names: Vec<Option<String>>,
}

impl Default for SlotTable {
    fn default() -> SlotTable {
        SlotTable {
            names: vec![None; SLOTS],
        }
    }
}

impl SlotTable {
    pub fn from_map(map: &BTreeMap<String, usize>) -> SlotTable {
        let mut table = SlotTable::default();
        for (name, slot) in map {
            if let Some(entry) = table.names.get_mut(*slot) {
                *entry = Some(name.clone());
            }
        }
        table
    }

    pub fn to_map(&self) -> BTreeMap<String, usize> {
        self.names
            .iter()
            .enumerate()
            .filter_map(|(slot, name)| Some((name.clone()?, slot)))
            .collect()
    }

    pub fn release_unless(&mut self, keep: impl Fn(&str) -> bool) {
        for name in &mut self.names {
            if name.as_deref().is_some_and(|n| !keep(n)) {
                *name = None;
            }
        }
    }

    fn find(&self, name: &str) -> Option<usize> {
        self.names.iter().position(|n| n.as_deref() == Some(name))
    }

    pub fn assign(&mut self, params: &[Param]) -> Option<Vec<usize>> {
        if params.len() > SLOTS {
            return None;
        }
        let mut slots: Vec<Option<usize>> = params.iter().map(|p| self.find(&p.name)).collect();
        let mut taken = [false; SLOTS];
        for slot in slots.iter().flatten() {
            taken[*slot] = true;
        }
        for (param, slot) in params.iter().zip(slots.iter_mut()) {
            if slot.is_some() {
                continue;
            }
            let renamed = param
                .previous_names
                .iter()
                .filter_map(|previous| self.find(previous))
                .find(|candidate| !taken[*candidate]);
            if let Some(found) = renamed {
                self.names[found] = Some(param.name.clone());
                taken[found] = true;
                *slot = Some(found);
            }
        }
        for (param, slot) in params.iter().zip(slots.iter_mut()) {
            if slot.is_some() {
                continue;
            }
            let fresh = (0..SLOTS)
                .find(|s| self.names[*s].is_none())
                .or_else(|| (0..SLOTS).find(|s| !taken[*s]))?;
            self.names[fresh] = Some(param.name.clone());
            taken[fresh] = true;
            *slot = Some(fresh);
        }
        slots.into_iter().collect()
    }
}

pub fn step_count(param: &Param) -> i32 {
    match &param.range {
        ParamRange::Continuous { .. } => 0,
        ParamRange::Integer { min, max } => (max - min).clamp(0, i32::MAX as i64) as i32,
        ParamRange::Choice { values, .. } => values.len().saturating_sub(1) as i32,
        ParamRange::Toggle => 1,
    }
}

pub fn is_list(param: &Param) -> bool {
    matches!(param.range, ParamRange::Choice { .. })
}

pub fn plain_from_code(param: &Param, code: f64) -> f64 {
    let code = param.clamp(code);
    match &param.range {
        ParamRange::Continuous { .. } => param.unit.to_display(code),
        ParamRange::Choice { values, .. } => {
            values.iter().position(|v| *v == code).unwrap_or(0) as f64
        }
        ParamRange::Integer { .. } | ParamRange::Toggle => code,
    }
}

pub fn code_from_plain(param: &Param, plain: f64) -> f64 {
    match &param.range {
        ParamRange::Continuous { .. } => param.clamp(param.unit.to_code(plain)),
        ParamRange::Choice { values, .. } => {
            let index = plain
                .round()
                .clamp(0.0, values.len().saturating_sub(1) as f64) as usize;
            values.get(index).copied().unwrap_or(param.default)
        }
        ParamRange::Integer { .. } | ParamRange::Toggle => param.clamp(plain),
    }
}

pub fn parse_code(param: &Param, text: &str) -> Option<f64> {
    let text = text.trim();
    match &param.range {
        ParamRange::Choice { labels, values } => labels
            .iter()
            .position(|label| label.eq_ignore_ascii_case(text))
            .map(|index| values[index]),
        ParamRange::Toggle => match text.to_ascii_lowercase().as_str() {
            "on" | "true" | "yes" | "1" => Some(1.0),
            "off" | "false" | "no" | "0" => Some(0.0),
            _ => None,
        },
        ParamRange::Integer { .. } => text.parse::<f64>().ok().map(|v| param.clamp(v)),
        ParamRange::Continuous { .. } => {
            let display = parse_display(&param.unit, text)?;
            Some(param.clamp(param.unit.to_code(display)))
        }
    }
}

fn parse_display(unit: &ParamUnit, text: &str) -> Option<f64> {
    let lower = text.to_ascii_lowercase();
    let suffixes: &[(&str, f64)] = match unit {
        ParamUnit::Hz => &[("khz", 1000.0), ("hz", 1.0), ("k", 1000.0)],
        ParamUnit::Seconds => &[("ms", 0.001), ("s", 1.0)],
        ParamUnit::Db => &[("db", 1.0)],
        ParamUnit::Semitones => &[("st", 1.0)],
        ParamUnit::Cents => &[("ct", 1.0)],
        ParamUnit::Plain | ParamUnit::Custom(_) => &[],
    };
    let custom = match unit {
        ParamUnit::Custom(name) => lower.strip_suffix(&name.to_ascii_lowercase()),
        _ => None,
    };
    if let Some(number) = custom {
        return number.trim().parse().ok();
    }
    for (suffix, scale) in suffixes {
        if let Some(number) = lower.strip_suffix(suffix)
            && let Ok(value) = number.trim().parse::<f64>()
        {
            return Some(value * scale);
        }
    }
    lower.parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn param(name: &str, previous: &[&str]) -> Param {
        Param {
            name: name.into(),
            label: name.into(),
            unit: ParamUnit::Plain,
            range: ParamRange::Continuous {
                min: 0.0,
                max: 1.0,
                log: false,
            },
            default: 0.5,
            smooth_seconds: None,
            previous_names: previous.iter().map(|p| p.to_string()).collect(),
        }
    }

    #[test]
    fn names_keep_their_slots_across_reorders() {
        let mut table = SlotTable::default();
        assert_eq!(
            table.assign(&[param("a", &[]), param("b", &[])]),
            Some(vec![0, 1])
        );
        assert_eq!(
            table.assign(&[param("c", &[]), param("b", &[]), param("a", &[])]),
            Some(vec![2, 1, 0])
        );
    }

    #[test]
    fn renames_keep_the_old_slot() {
        let mut table = SlotTable::default();
        table.assign(&[param("cutoff", &[]), param("q", &[])]);
        assert_eq!(
            table.assign(&[param("q", &[]), param("frequency", &["cutoff"])]),
            Some(vec![1, 0])
        );
        assert_eq!(table.to_map().get("frequency"), Some(&0));
        assert_eq!(table.to_map().get("cutoff"), None);
    }

    #[test]
    fn removed_names_are_reused_only_when_slots_run_out() {
        let mut table = SlotTable::default();
        let many: Vec<Param> = (0..SLOTS).map(|i| param(&format!("p{i}"), &[])).collect();
        table.assign(&many);
        assert_eq!(table.assign(&[param("p5", &[])]), Some(vec![5]));
        assert_eq!(table.assign(&[param("new", &[])]), Some(vec![0]));
        let too_many: Vec<Param> = (0..=SLOTS).map(|i| param(&format!("q{i}"), &[])).collect();
        assert_eq!(table.assign(&too_many), None);
    }

    #[test]
    fn display_text_parses_with_units() {
        let cutoff = Param {
            unit: ParamUnit::Hz,
            range: ParamRange::Continuous {
                min: 20.0,
                max: 20000.0,
                log: true,
            },
            default: 1000.0,
            ..param("cutoff", &[])
        };
        assert_eq!(parse_code(&cutoff, "2.5 kHz"), Some(2500.0));
        assert_eq!(parse_code(&cutoff, "440hz"), Some(440.0));
        assert_eq!(parse_code(&cutoff, "99999"), Some(20000.0));
        let gain = Param {
            unit: ParamUnit::Db,
            range: ParamRange::Continuous {
                min: -48.0,
                max: 0.0,
                log: false,
            },
            default: 0.5,
            ..param("gain", &[])
        };
        let half = parse_code(&gain, "-6.0206 dB").expect("parses");
        assert!((half - 0.5).abs() < 1e-4);
        assert!((plain_from_code(&gain, half) + 6.0206).abs() < 1e-3);
    }
}
