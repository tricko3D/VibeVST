use vibe_compiler::diagnostics::closest;
use vibe_compiler::units::{FREQ, PLAIN, TIME, UnitSuffix};
use vibe_compiler::{NoteSpec, ParamKind, ParamSpec};
use vibe_ir::ParamUnit;

fn split_number(text: &str) -> Result<(f64, Option<UnitSuffix>), String> {
    let text = text.trim();
    if let Ok(value) = text.parse::<f64>() {
        return Ok((value, None));
    }
    let mut units = UnitSuffix::ALL.to_vec();
    units.sort_by_key(|unit| std::cmp::Reverse(unit.suffix().len()));
    for unit in units {
        if let Some(number) = text.strip_suffix(unit.suffix())
            && let Ok(value) = number.parse::<f64>()
        {
            return Ok((value, Some(unit)));
        }
    }
    Err(format!(
        "`{text}` is not a number with a unit such as 800Hz, 20ms or -6dB"
    ))
}

pub fn parse_time(text: &str) -> Result<f64, String> {
    match split_number(text)? {
        (value, None) => Ok(value),
        (value, Some(UnitSuffix::S)) => Ok(value),
        (value, Some(UnitSuffix::Ms)) => Ok(value / 1000.0),
        _ => Err(format!("`{text}` is not a time; write `500ms` or `1.5s`")),
    }
}

pub fn parse_note(text: &str) -> Result<NoteSpec, String> {
    let parts: Vec<&str> = text.split(':').collect();
    let pitch: f64 = parts[0]
        .trim()
        .parse()
        .map_err(|_| format!("`{}` is not a MIDI pitch", parts[0]))?;
    if !(0.0..=127.0).contains(&pitch) {
        return Err(format!("pitch {pitch} is outside 0 to 127"));
    }
    let at = parts
        .get(1)
        .map(|p| parse_time(p))
        .transpose()?
        .unwrap_or(0.0);
    let length = parts
        .get(2)
        .map(|p| parse_time(p))
        .transpose()?
        .unwrap_or(1.0);
    let velocity = match parts.get(3) {
        Some(v) => v
            .trim()
            .parse()
            .map_err(|_| format!("`{v}` is not a velocity between 0 and 1"))?,
        None => 0.8,
    };
    if parts.len() > 4 {
        return Err(format!(
            "`{text}` has too many parts; write pitch:start:length:velocity"
        ));
    }
    Ok(NoteSpec {
        pitch,
        at,
        length,
        velocity,
    })
}

pub fn parse_param(text: &str, specs: &[ParamSpec]) -> Result<(usize, f64), String> {
    let Some((name, value)) = text.split_once('=') else {
        return Err(format!("`{text}` should look like name=value"));
    };
    let name = name.trim();
    let value = value.trim().trim_matches('"');
    let Some(index) = specs.iter().position(|spec| spec.name == name) else {
        let hint = closest(name, specs.iter().map(|s| s.name.as_str()))
            .map(|near| format!("; did you mean `{near}`?"))
            .unwrap_or_default();
        return Err(format!("no parameter named `{name}`{hint}"));
    };
    let spec = &specs[index];
    let param = &spec.ir;
    let code = match &spec.kind {
        ParamKind::Labels(labels) => match labels.iter().position(|l| l == value) {
            Some(position) => position as f64,
            None => return Err(format!("`{name}` is one of {}", labels.join(", "))),
        },
        ParamKind::Bool => match value {
            "true" | "on" | "1" => 1.0,
            "false" | "off" | "0" => 0.0,
            _ => return Err(format!("`{name}` is true or false")),
        },
        ParamKind::Int => value
            .parse::<i64>()
            .map_err(|_| format!("`{name}` takes a whole number"))?
            as f64,
        ParamKind::Float(dim) | ParamKind::NumberChoices(dim) => {
            let (number, unit) = split_number(value)?;
            match (unit, *dim) {
                (None, _) => param.unit.to_code(number),
                (Some(UnitSuffix::Hz), FREQ) => number,
                (Some(UnitSuffix::KHz), FREQ) => number * 1000.0,
                (Some(UnitSuffix::S), TIME) => number,
                (Some(UnitSuffix::Ms), TIME) => number / 1000.0,
                (Some(suffix @ (UnitSuffix::Db | UnitSuffix::St | UnitSuffix::Ct)), PLAIN) => {
                    let matches_display = matches!(
                        (&param.unit, suffix),
                        (ParamUnit::Db, UnitSuffix::Db)
                            | (ParamUnit::Semitones, UnitSuffix::St)
                            | (ParamUnit::Cents, UnitSuffix::Ct)
                    );
                    if matches_display {
                        param.unit.to_code(number)
                    } else {
                        suffix.convert(number).map(|(v, _)| v).unwrap_or(number)
                    }
                }
                (Some(unit), _) => return Err(format!("`{name}` does not take {}", unit.suffix())),
            }
        }
    };
    let clamped = param.clamp(code);
    if (clamped - code).abs() > 1e-9 * code.abs().max(1.0) {
        return Err(format!(
            "{} is outside the range of `{name}`",
            param.format(code)
        ));
    }
    Ok((index, clamped))
}
