use crate::ast::*;
use crate::builder::{Builder, Repr};
use crate::diagnostics::{Diagnostic, Result, closest};
use crate::eval::*;
use crate::interval::Interval;
use crate::parser::parse;
use crate::source::{SourceFile, Sources, Span};
use crate::testlib::TestHost;
use crate::units::{FREQ, PLAIN, TIME, UnitSuffix};
use crate::value::*;
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use vibe_ir::{
    AssertSite, IR_VERSION, Input, MAX_PARAMS, MAX_VOICES, NoteField, Param, ParamRange, ParamUnit,
    PluginKind, Program, Rate, StealPolicy,
};

const PRELUDE: &str = include_str!("prelude.vibe");
const STD_MODULES: [&str; 11] = [
    "math",
    "context",
    "oscillators",
    "envelopes",
    "filters",
    "shaping",
    "stereo",
    "transport",
    "wavetables",
    "delay",
    "samples",
];

#[derive(Clone, Copy, Debug, Default)]
pub struct Options {
    pub checks: bool,
}

#[derive(Clone, Debug)]
pub struct Compiled {
    pub program: Program,
    pub sites: Vec<Site>,
    pub params: Vec<ParamSpec>,
    pub warnings: Vec<Diagnostic>,
}

#[derive(Clone, Debug)]
pub struct TestResult {
    pub name: String,
    pub location: String,
    pub failures: Vec<String>,
    pub error: Option<Diagnostic>,
}

impl TestResult {
    pub fn passed(&self) -> bool {
        self.failures.is_empty() && self.error.is_none()
    }
}

pub struct Session {
    sources: Sources,
    entry: u32,
    prelude: u32,
    prelude_module: Module,
    module: Module,
    parse_errors: Vec<Diagnostic>,
}

impl Session {
    pub fn new(name: &str, text: &str) -> Session {
        let mut sources = Sources::default();
        let prelude = sources.add(SourceFile::new("<prelude>", PRELUDE));
        let entry = sources.add(SourceFile::new(name, text));
        let (prelude_module, mut parse_errors) = parse(prelude, PRELUDE);
        let (module, errors) = parse(entry, text);
        parse_errors.extend(errors);
        Session {
            sources,
            entry,
            prelude,
            prelude_module,
            module,
            parse_errors,
        }
    }

    pub fn sources(&self) -> &Sources {
        &self.sources
    }

    pub fn entry(&self) -> u32 {
        self.entry
    }

    fn globals(&self) -> std::result::Result<Globals<'_>, Vec<Diagnostic>> {
        if !self.parse_errors.is_empty() {
            return Err(self.parse_errors.clone());
        }
        let mut errors = Vec::new();
        let mut fns: HashMap<String, Rc<FnDecl>> = HashMap::new();
        let mut consts: HashMap<String, Rc<ConstDecl>> = HashMap::new();
        let mut plugin: Option<Rc<PluginDecl>> = None;
        for item in &self.prelude_module.items {
            match item {
                Item::Fn(decl) => {
                    fns.insert(decl.name.name.clone(), Rc::new(decl.clone()));
                }
                Item::Const(decl) => {
                    consts.insert(decl.name.name.clone(), Rc::new(decl.clone()));
                }
                _ => {}
            }
        }
        if let Some((version, span)) = &self.module.version
            && version != "1"
        {
            errors.push(
                Diagnostic::error(
                    "E0401",
                    format!("language version {version} is not supported"),
                    *span,
                )
                .help("this compiler reads `vibe 1`"),
            );
        }
        let mut user_fns: HashSet<String> = HashSet::new();
        for item in &self.module.items {
            match item {
                Item::Use(path, span) => {
                    let known = path.len() == 2
                        && path[0].name == "std"
                        && STD_MODULES.contains(&path[1].name.as_str());
                    if !known {
                        let text: Vec<&str> = path.iter().map(|p| p.name.as_str()).collect();
                        let mut diagnostic = Diagnostic::error(
                            "E0905",
                            format!("cannot import `{}`", text.join(".")),
                            *span,
                        );
                        diagnostic = if path.first().is_some_and(|p| p.name == "std") {
                            match path.get(1).and_then(|m| closest(&m.name, STD_MODULES)) {
                                Some(near) => {
                                    diagnostic.help(format!("did you mean `std.{near}`?"))
                                }
                                None => diagnostic.help(format!(
                                    "standard modules are {}",
                                    STD_MODULES.join(", ")
                                )),
                            }
                        } else {
                            diagnostic.help("local imports come after the first release; keep everything in one file for now")
                        };
                        errors.push(diagnostic);
                    }
                }
                Item::Fn(decl) => {
                    if !user_fns.insert(decl.name.name.clone()) {
                        errors.push(Diagnostic::error(
                            "E0402",
                            format!("`{}` is defined twice", decl.name.name),
                            decl.name.span,
                        ));
                    }
                    fns.insert(decl.name.name.clone(), Rc::new(decl.clone()));
                }
                Item::Const(decl) => {
                    if consts
                        .get(&decl.name.name)
                        .is_some_and(|c| c.name.span.file == self.entry)
                    {
                        errors.push(Diagnostic::error(
                            "E0402",
                            format!("`{}` is defined twice", decl.name.name),
                            decl.name.span,
                        ));
                    }
                    consts.insert(decl.name.name.clone(), Rc::new(decl.clone()));
                }
                Item::Plugin(decl) => {
                    if plugin.is_some() {
                        errors.push(
                            Diagnostic::error(
                                "E0403",
                                "a file holds at most one plugin",
                                decl.name.span,
                            )
                            .help("move the other plugin to its own file"),
                        );
                    } else {
                        plugin = Some(Rc::new(decl.clone()));
                    }
                }
                Item::Test(_) => {}
            }
        }
        if !errors.is_empty() {
            return Err(errors);
        }
        Ok(Globals {
            sources: &self.sources,
            prelude_file: self.prelude,
            fns,
            consts,
            plugin,
            const_cache: RefCell::new(HashMap::new()),
            sites: RefCell::new(Vec::new()),
            site_index: RefCell::new(HashMap::new()),
            params: RefCell::new(None),
            called: RefCell::new(HashSet::new()),
        })
    }

    pub fn compile(&self, options: &Options) -> std::result::Result<Compiled, Vec<Diagnostic>> {
        let g = self.globals()?;
        let program = lower_plugin(&g, options.checks, self.entry).map_err(|d| vec![d])?;
        let unused = check_unused(&g, self.entry);
        if !unused.is_empty() {
            return Err(unused);
        }
        let params = g
            .params
            .borrow()
            .as_ref()
            .map(|p| p.as_ref().clone())
            .unwrap_or_default();
        let sites = g.sites.borrow().clone();
        let warnings = sites
            .iter()
            .filter(|site| {
                site.span.file == self.entry && site.proved + site.tested + site.failed == 0
            })
            .map(|site| {
                Diagnostic::warning(
                    "W0001",
                    format!("this `{}` condition is never reached", site.kind.word()),
                    site.span,
                )
                .help("nothing calls the code it belongs to")
            })
            .collect();
        Ok(Compiled {
            program,
            sites,
            params,
            warnings,
        })
    }

    pub fn tests(&self) -> Vec<(String, String)> {
        self.module
            .items
            .iter()
            .filter_map(|item| match item {
                Item::Test(test) => Some((test.name.clone(), self.sources.describe(test.span))),
                _ => None,
            })
            .collect()
    }

    pub fn run_tests(
        &self,
        host: &mut dyn TestHost,
    ) -> std::result::Result<Vec<TestResult>, Vec<Diagnostic>> {
        let g = self.globals()?;
        if g.plugin.is_some() {
            param_specs(&g).map_err(|d| vec![d])?;
        }
        let mut results = Vec::new();
        for item in &self.module.items {
            let Item::Test(test) = item else { continue };
            let mut eval = Eval::new(&g, Mode::Test, None);
            eval.host = Some(&mut *host);
            let outcome = eval.exec_block(&test.body);
            results.push(TestResult {
                name: test.name.clone(),
                location: self.sources.describe(test.span),
                failures: std::mem::take(&mut eval.test_failures),
                error: outcome.err(),
            });
        }
        Ok(results)
    }
}

fn literal_log_unit(expr: &Expr) -> Option<(f64, UnitSuffix)> {
    match &expr.kind {
        ExprKind::Number {
            value,
            unit: Some(unit),
            ..
        } if unit.is_logarithmic() => Some((*value, *unit)),
        _ => None,
    }
}

fn log_param_unit(unit: UnitSuffix) -> ParamUnit {
    match unit {
        UnitSuffix::Db => ParamUnit::Db,
        UnitSuffix::St => ParamUnit::Semitones,
        _ => ParamUnit::Cents,
    }
}

fn err(code: &'static str, message: impl Into<String>, span: Span) -> Diagnostic {
    Diagnostic::error(code, message, span)
}

pub fn param_specs(g: &Globals) -> Result<Rc<Vec<ParamSpec>>> {
    if let Some(specs) = g.params.borrow().as_ref() {
        return Ok(specs.clone());
    }
    let plugin = g.plugin.clone().expect("checked by the caller");
    let mut specs: Vec<ParamSpec> = Vec::new();
    for member in &plugin.members {
        let Member::Param(decl) = member else {
            continue;
        };
        if specs.iter().any(|spec| spec.name == decl.name.name) {
            return Err(err(
                "E0404",
                format!("parameter `{}` is declared twice", decl.name.name),
                decl.name.span,
            ));
        }
        let mut eval = Eval::new(g, Mode::Const, None);
        specs.push(lower_param(&mut eval, decl)?);
    }
    if specs.len() > MAX_PARAMS {
        return Err(err(
            "E0405",
            format!(
                "{} parameters exceed the limit of {MAX_PARAMS}",
                specs.len()
            ),
            plugin.name.span,
        ));
    }
    let specs = Rc::new(specs);
    *g.params.borrow_mut() = Some(specs.clone());
    Ok(specs)
}

fn lower_param(eval: &mut Eval, decl: &ParamDecl) -> Result<ParamSpec> {
    let name = decl.name.name.clone();
    let mut label = name.clone();
    let mut unit_text: Option<(String, Span)> = None;
    let mut log: Option<Span> = None;
    let mut smooth: Option<&Expr> = None;
    let mut previous_names = Vec::new();
    for attr in &decl.attrs {
        match attr {
            ParamAttr::Log(span) => log = Some(*span),
            ParamAttr::Smooth(expr) => smooth = Some(expr),
            ParamAttr::Unit(text, span) => unit_text = Some((text.clone(), *span)),
            ParamAttr::Label(text, _) => label = text.clone(),
            ParamAttr::Was(text, _) => previous_names.push(text.clone()),
        }
    }
    let default = eval.eval(&decl.default)?;
    let default_span = decl.default.span;
    let (kind, range, unit, default_code) = match &default {
        Value::Str(text) => {
            let Some(ParamRangeExpr::Choices(items, _)) = &decl.range else {
                return Err(
                    err("E0406", "a text parameter needs its choices", default_span).help(format!(
                        "write `param {name} = \"{text}\" in [\"{text}\", \"other\"]`"
                    )),
                );
            };
            let mut labels: Vec<String> = Vec::new();
            for item in items {
                match eval.eval(item)? {
                    Value::Str(choice) => {
                        if labels.iter().any(|l| l.as_str() == &*choice) {
                            return Err(err(
                                "E0407",
                                format!("choice \"{choice}\" appears twice"),
                                item.span,
                            ));
                        }
                        labels.push(choice.to_string());
                    }
                    other => {
                        return Err(err(
                            "E0202",
                            format!("choices must all be text, found {}", other.type_name()),
                            item.span,
                        ));
                    }
                }
            }
            let Some(index) = labels.iter().position(|l| l.as_str() == &**text) else {
                return Err(err(
                    "E0408",
                    format!("the default \"{text}\" is not one of the choices"),
                    default_span,
                ));
            };
            let values = (0..labels.len()).map(|i| i as f64).collect();
            let labels = Rc::new(labels);
            (
                ParamKind::Labels(labels.clone()),
                ParamRange::Choice {
                    labels: labels.as_ref().clone(),
                    values,
                },
                ParamUnit::Plain,
                index as f64,
            )
        }
        Value::Num(num) if num.ty == Scalar::Bool => {
            if decl.range.is_some() {
                return Err(err("E0409", "a bool parameter has no range", default_span));
            }
            (
                ParamKind::Bool,
                ParamRange::Toggle,
                ParamUnit::Plain,
                num.as_const().unwrap_or(0.0),
            )
        }
        Value::Num(num) if num.ty == Scalar::Int => {
            let Some(ParamRangeExpr::Between(lo, hi)) = &decl.range else {
                return Err(err("E0410", "an int parameter needs a range", default_span)
                    .help(format!("write `param {name} = 1 in 1 to 4`")));
            };
            let low = eval.eval(lo)?;
            let min = eval.const_int(&low, lo.span, "the range start")?;
            let high = eval.eval(hi)?;
            let max = eval.const_int(&high, hi.span, "the range end")?;
            let value = num.as_const().unwrap_or(0.0) as i64;
            if min >= max {
                return Err(err(
                    "E0411",
                    "the range start must be below its end",
                    lo.span.to(hi.span),
                ));
            }
            if value < min || value > max {
                return Err(err(
                    "E0412",
                    format!("the default {value} is outside {min} to {max}"),
                    default_span,
                ));
            }
            (
                ParamKind::Int,
                ParamRange::Integer { min, max },
                ParamUnit::Plain,
                value as f64,
            )
        }
        Value::Num(num) => {
            let Scalar::Float(dim) = num.ty else {
                unreachable!()
            };
            let code = num.as_const().unwrap_or(0.0);
            match &decl.range {
                Some(ParamRangeExpr::Choices(items, _)) => {
                    let mut values = Vec::new();
                    for item in items {
                        let value = eval.eval(item)?;
                        values.push(eval.const_float(&value, dim, item.span, "a choice")?);
                    }
                    let unit = match dim {
                        FREQ => ParamUnit::Hz,
                        TIME => ParamUnit::Seconds,
                        _ => ParamUnit::Plain,
                    };
                    if !values.iter().any(|v| (v - code).abs() < 1e-12) {
                        return Err(err(
                            "E0408",
                            "the default is not one of the choices",
                            default_span,
                        ));
                    }
                    let labels = values.iter().map(|v| unit.format(*v)).collect();
                    (
                        ParamKind::NumberChoices(dim),
                        ParamRange::Choice { labels, values },
                        unit,
                        code,
                    )
                }
                Some(ParamRangeExpr::Between(lo, hi)) => {
                    let (unit, min, max) = match literal_log_unit(&decl.default) {
                        Some((_, suffix)) => {
                            let ends = (literal_log_unit(lo), literal_log_unit(hi));
                            match ends {
                                (Some((min, a)), Some((max, b))) if a == suffix && b == suffix => {
                                    (log_param_unit(suffix), min, max)
                                }
                                _ => {
                                    return Err(err(
                                        "E0413",
                                        format!("write the range in {} as well", suffix.suffix()),
                                        lo.span.to(hi.span),
                                    )
                                    .help(format!(
                                        "for example `in 0{0} to 12{0}`",
                                        suffix.suffix()
                                    )));
                                }
                            }
                        }
                        None => {
                            if literal_log_unit(lo).is_some() || literal_log_unit(hi).is_some() {
                                return Err(err(
                                    "E0413",
                                    "the default and the range must use the same unit",
                                    default_span,
                                ));
                            }
                            let low = eval.eval(lo)?;
                            let min = eval.const_float(&low, dim, lo.span, "the range start")?;
                            let high = eval.eval(hi)?;
                            let max = eval.const_float(&high, dim, hi.span, "the range end")?;
                            let unit = match (dim, &unit_text) {
                                (FREQ, None) => ParamUnit::Hz,
                                (TIME, None) => ParamUnit::Seconds,
                                (PLAIN, None) => ParamUnit::Plain,
                                (PLAIN, Some((text, _))) => ParamUnit::Custom(text.clone()),
                                (_, Some((_, span))) => {
                                    return Err(err(
                                        "E0414",
                                        "`unit` is for plain numbers; this parameter already has one",
                                        *span,
                                    ));
                                }
                                _ => {
                                    return Err(err(
                                        "E0415",
                                        "this unit cannot be a parameter",
                                        default_span,
                                    ));
                                }
                            };
                            (unit, min, max)
                        }
                    };
                    if min >= max {
                        return Err(err(
                            "E0411",
                            "the range start must be below its end",
                            lo.span.to(hi.span),
                        ));
                    }
                    let display = unit.to_display(code);
                    if display < min - 1e-9 || display > max + 1e-9 {
                        return Err(err(
                            "E0412",
                            format!("the default {} is outside the range", unit.format(display)),
                            default_span,
                        ));
                    }
                    if let Some(span) = log {
                        if matches!(
                            unit,
                            ParamUnit::Db | ParamUnit::Semitones | ParamUnit::Cents
                        ) {
                            return Err(err(
                                "E0416",
                                "this unit is already logarithmic, so `log` does not apply",
                                span,
                            ));
                        }
                        if min <= 0.0 {
                            return Err(err("E0416", "a `log` range must start above zero", span));
                        }
                    }
                    (
                        ParamKind::Float(dim),
                        ParamRange::Continuous {
                            min,
                            max,
                            log: log.is_some(),
                        },
                        unit,
                        code,
                    )
                }
                None => {
                    return Err(
                        err("E0410", "a number parameter needs a range", default_span)
                            .help(format!("write `param {name} = ... in <start> to <end>`")),
                    );
                }
            }
        }
        other => {
            return Err(err(
                "E0417",
                format!("a parameter cannot hold {}", other.type_name()),
                default_span,
            )
            .help("use a number, a bool or one of a list of names"));
        }
    };
    if let Some((_, span)) = &unit_text
        && !matches!(unit, ParamUnit::Custom(_))
    {
        return Err(err("E0414", "`unit` is for plain number ranges", *span));
    }
    let smooth_seconds = match smooth {
        Some(expr) => {
            if !matches!(kind, ParamKind::Float(_)) {
                return Err(err(
                    "E0418",
                    "only continuous number parameters can be smoothed",
                    expr.span,
                ));
            }
            let value = eval.eval(expr)?;
            let seconds = eval.const_float(&value, TIME, expr.span, "`smooth`")?;
            if !(0.0..=10.0).contains(&seconds) {
                return Err(err(
                    "E0418",
                    "a smoothing time must be between 0s and 10s",
                    expr.span,
                ));
            }
            Some(seconds)
        }
        None => None,
    };
    Ok(ParamSpec {
        name: name.clone(),
        ir: Param {
            name,
            label,
            unit,
            range,
            default: default_code,
            smooth_seconds,
            previous_names,
        },
        kind,
        span: decl.name.span,
    })
}

fn param_value(builder: &mut Builder, spec: &ParamSpec, index: u32) -> Value {
    let repr = builder.input(Input::Param(index));
    match &spec.kind {
        ParamKind::Float(dim) | ParamKind::NumberChoices(dim) => Value::Num(Num {
            ty: Scalar::Float(*dim),
            repr,
        }),
        ParamKind::Int => Value::Num(Num {
            ty: Scalar::Int,
            repr,
        }),
        ParamKind::Bool => Value::Num(Num {
            ty: Scalar::Bool,
            repr,
        }),
        ParamKind::Labels(labels) => Value::Choice {
            labels: labels.clone(),
            index: Num {
                ty: Scalar::Int,
                repr,
            },
        },
    }
}

fn code_interval(param: &Param) -> Interval {
    match &param.range {
        ParamRange::Continuous { min, max, .. } => {
            Interval::new(param.unit.to_code(*min), param.unit.to_code(*max))
        }
        ParamRange::Integer { min, max } => Interval::new(*min as f64, *max as f64),
        ParamRange::Choice { values, .. } => {
            let lo = values.iter().copied().fold(f64::INFINITY, f64::min);
            let hi = values.iter().copied().fold(f64::NEG_INFINITY, f64::max);
            Interval::new(lo, hi)
        }
        ParamRange::Toggle => Interval::BOOL,
    }
}

fn new_builder(specs: &[ParamSpec]) -> Builder {
    let mut rates = HashMap::new();
    let mut intervals = HashMap::new();
    for (index, spec) in specs.iter().enumerate() {
        let input = Input::Param(index as u32);
        rates.insert(
            input,
            if spec.ir.smooth_seconds.is_some() {
                Rate::Audio
            } else {
                Rate::Control
            },
        );
        intervals.insert(input, code_interval(&spec.ir));
    }
    for (field, interval) in [
        (NoteField::Pitch, Interval::new(0.0, 128.0)),
        (NoteField::Freq, Interval::new(8.0, 13300.0)),
        (NoteField::Velocity, Interval::new(0.0, 1.0)),
        (NoteField::ReleaseVelocity, Interval::new(0.0, 1.0)),
        (NoteField::Gate, Interval::BOOL),
        (NoteField::KeyDown, Interval::BOOL),
        (NoteField::Pressure, Interval::new(0.0, 1.0)),
        (NoteField::Timbre, Interval::new(0.0, 1.0)),
        (NoteField::Age, Interval::new(0.0, f64::INFINITY)),
        (NoteField::Id, Interval::new(0.0, f64::INFINITY)),
    ] {
        intervals.insert(Input::Note(field), interval);
    }
    intervals.insert(Input::SampleRate, Interval::new(8000.0, 768000.0));
    Builder::new(rates, intervals)
}

fn bind_params(eval: &mut Eval, specs: &[ParamSpec]) {
    for (index, spec) in specs.iter().enumerate() {
        let value = param_value(
            eval.builder.as_mut().expect("bodies have a builder"),
            spec,
            index as u32,
        );
        eval.bind(&spec.name, Binding::Let(value));
    }
}

fn stereo_outputs(value: &Value) -> [Repr; 2] {
    match value {
        Value::Stereo(left, right) => [left.repr, right.repr],
        Value::Num(num) => [num.repr, num.repr],
        _ => unreachable!("conformed to Stereo"),
    }
}

struct Members<'p> {
    voices: Option<(u32, Span)>,
    steal: Option<&'p Ident>,
    voice: Option<&'p Member>,
    process: Option<&'p Member>,
    ensures: Vec<&'p Contract>,
    states: Vec<&'p Member>,
}

fn collect_members(plugin: &PluginDecl) -> Result<Members<'_>> {
    let mut members = Members {
        voices: None,
        steal: None,
        voice: None,
        process: None,
        ensures: Vec::new(),
        states: Vec::new(),
    };
    for member in &plugin.members {
        match member {
            Member::Param(_) => {}
            Member::Voices(count, span) => {
                if members.voices.replace((*count, *span)).is_some() {
                    return Err(err("E0419", "`voices` is declared twice", *span));
                }
            }
            Member::Steal(policy) => {
                if members.steal.replace(policy).is_some() {
                    return Err(err("E0419", "`steal` is declared twice", policy.span));
                }
            }
            Member::Voice { span, .. } => {
                if members.voice.replace(member).is_some() {
                    return Err(err("E0419", "a plugin has one `voice` body", *span));
                }
            }
            Member::Process { span, .. } => {
                if members.process.replace(member).is_some() {
                    return Err(err("E0419", "a plugin has one `process` body", *span));
                }
            }
            Member::Contract(contract) => {
                if contract.kind == ContractKind::Requires {
                    return Err(err(
                        "E0420",
                        "a plugin states what its output guarantees with `ensures`; `requires` belongs on functions",
                        contract.span,
                    ));
                }
                members.ensures.push(contract);
            }
            Member::State { .. } => members.states.push(member),
            Member::On { span, .. } | Member::Every { span, .. } => {
                return Err(err(
                    "E0903",
                    "note handlers and `every` come after the first release",
                    *span,
                ));
            }
        }
    }
    Ok(members)
}

fn steal_policy(ident: Option<&Ident>) -> Result<StealPolicy> {
    let Some(ident) = ident else {
        return Ok(StealPolicy::Oldest);
    };
    let names = ["oldest", "quietest", "lowest", "highest", "none"];
    Ok(match ident.name.as_str() {
        "oldest" => StealPolicy::Oldest,
        "quietest" => StealPolicy::Quietest,
        "lowest" => StealPolicy::Lowest,
        "highest" => StealPolicy::Highest,
        "none" => StealPolicy::Never,
        other => {
            let mut diagnostic = err(
                "E0421",
                format!("unknown steal policy `{other}`"),
                ident.span,
            );
            diagnostic = match closest(other, names) {
                Some(near) => diagnostic.help(format!("did you mean `{near}`?")),
                None => diagnostic.help("use oldest, quietest, lowest, highest or none"),
            };
            return Err(diagnostic);
        }
    })
}

fn check_plugin_ensures(
    eval: &mut Eval,
    ensures: &[&Contract],
    output: &Value,
    owner: &str,
) -> Result<()> {
    if ensures.is_empty() {
        return Ok(());
    }
    eval.scopes
        .push(vec![("output".to_string(), Binding::Let(output.clone()))]);
    for contract in ensures {
        eval.check_condition(&contract.cond, ConditionKind::PluginEnsures, owner)?;
    }
    eval.scopes.pop();
    Ok(())
}

pub fn lower_plugin(g: &Globals, checks: bool, entry: u32) -> Result<Program> {
    let Some(plugin) = g.plugin.clone() else {
        return Err(
            err("E0422", "this file has no plugin", Span::new(entry, 0, 0))
                .help("declare one with `instrument Name { ... }` or `effect Name { ... }`"),
        );
    };
    let name = plugin.name.name.clone();
    let kind = match plugin.kind {
        PluginKindAst::Instrument => PluginKind::Instrument,
        PluginKindAst::Effect => PluginKind::Effect,
        PluginKindAst::NoteEffect => {
            return Err(err(
                "E0906",
                "`note_effect` comes after the first release",
                plugin.name.span,
            )
            .help("put note logic inside an instrument for now"));
        }
    };
    let specs = param_specs(g)?;
    let members = collect_members(&plugin)?;
    if kind == PluginKind::Effect {
        if let Some((_, span)) = members.voices {
            return Err(err("E0423", "only instruments have voices", span));
        }
        if let Some(Member::Voice { span, .. }) = members.voice {
            return Err(err("E0423", "only instruments have a `voice` body", *span));
        }
        if members.process.is_none() {
            return Err(err(
                "E0424",
                "an effect needs a `process` body",
                plugin.name.span,
            )
            .help("add `process(input: Stereo) -> Stereo { return input }`"));
        }
    }
    if kind == PluginKind::Instrument && members.voice.is_none() {
        return Err(err(
            "E0424",
            "an instrument needs a `voice` body",
            plugin.name.span,
        )
        .help("add `voice(note: Note) -> Stereo { ... }`"));
    }
    let voices = match members.voices {
        Some((count, span)) if count == 0 || count > MAX_VOICES => {
            return Err(err(
                "E0425",
                format!("`voices` must be between 1 and {MAX_VOICES}"),
                span,
            ));
        }
        Some((count, _)) => count,
        None => 16,
    };
    let steal = steal_policy(members.steal)?;

    let voice = match members.voice {
        Some(Member::Voice {
            note,
            note_ty,
            ret,
            body,
            span,
        }) => {
            let mut eval = Eval::new(g, Mode::Body, Some(new_builder(&specs)));
            eval.checks = checks;
            eval.voice_body = true;
            eval.path = vec![name.clone(), "voice".into()];
            if eval.resolve_type(note_ty)? != Ty::Note {
                return Err(err("E0426", "a voice takes a `Note`", note_ty.span()));
            }
            check_output_type(&eval, ret)?;
            bind_params(&mut eval, &specs);
            eval.bind(&note.name, Binding::Let(Value::Note));
            let result = eval.run_body("voice", body, Some(ret), *span)?;
            let result = eval.conform_ty(result, &Ty::Stereo, *span)?;
            let outputs = stereo_outputs(&result);
            let done = eval.done;
            let builder = eval.builder.take().expect("voice builder");
            Some(builder.finish(outputs, (done != Repr::Const(0.0)).then_some(done)))
        }
        _ => None,
    };

    let mut input_channels = 2;
    let mut eval = Eval::new(g, Mode::Body, Some(new_builder(&specs)));
    eval.checks = checks;
    eval.path = vec![name.clone(), "process".into()];
    bind_params(&mut eval, &specs);
    for member in &members.states {
        if let Member::State {
            name: state_name,
            ty,
            value,
            ..
        } = member
        {
            eval.declare_state(state_name, ty.as_ref(), value)?;
        }
    }
    let signal_input = |eval: &mut Eval, input: fn(u8) -> Input| -> Value {
        let builder = eval.builder.as_mut().expect("process builder");
        let left = builder.input(input(0));
        let right = builder.input(input(1));
        Value::Stereo(
            Num {
                ty: Scalar::FLOAT,
                repr: left,
            },
            Num {
                ty: Scalar::FLOAT,
                repr: right,
            },
        )
    };
    let output = match members.process {
        Some(Member::Process {
            params,
            ret,
            body,
            span,
        }) => {
            check_output_type(&eval, ret)?;
            let Some(first) = params.first() else {
                return Err(err(
                    "E0427",
                    "`process` takes its input as the first parameter",
                    *span,
                )
                .help("write `process(input: Stereo) -> Stereo`"));
            };
            if let Some(extra) = params.get(1) {
                return Err(err(
                    "E0907",
                    "sidechain inputs come after the first release",
                    extra.name.span,
                ));
            }
            let ty = match &first.ty {
                Some(ty) => eval.resolve_type(ty)?,
                None => {
                    return Err(err(
                        "E0427",
                        "give the input a type: `Stereo` or `float`",
                        first.name.span,
                    ));
                }
            };
            let value = match (kind, &ty) {
                (PluginKind::Instrument, Ty::Stereo) => signal_input(&mut eval, Input::VoiceSum),
                (PluginKind::Effect, Ty::Stereo) => signal_input(&mut eval, Input::AudioIn),
                (PluginKind::Effect, Ty::Scalar(Scalar::Float(PLAIN))) => {
                    input_channels = 1;
                    let repr = eval
                        .builder
                        .as_mut()
                        .expect("process builder")
                        .input(Input::AudioIn(0));
                    Value::Num(Num {
                        ty: Scalar::FLOAT,
                        repr,
                    })
                }
                (PluginKind::Instrument, _) => {
                    return Err(err(
                        "E0427",
                        "an instrument's `process` receives the voices as `Stereo`",
                        first.name.span,
                    ));
                }
                _ => {
                    return Err(err(
                        "E0427",
                        "the input must be `Stereo` or `float`",
                        first.name.span,
                    ));
                }
            };
            eval.bind(&first.name.name, Binding::Let(value));
            let result = eval.run_body("process", body, Some(ret), *span)?;
            eval.conform_ty(result, &Ty::Stereo, *span)?
        }
        _ => signal_input(&mut eval, Input::VoiceSum),
    };
    check_plugin_ensures(&mut eval, &members.ensures, &output, &format!("`{name}`"))?;
    let builder = eval.builder.take().expect("process builder");
    let process = Some(builder.finish(stereo_outputs(&output), None));

    let asserts = g
        .sites
        .borrow()
        .iter()
        .map(|site| AssertSite {
            message: site.message(),
            location: site.location.clone(),
        })
        .collect();
    let program = Program {
        ir_version: IR_VERSION,
        name,
        kind,
        params: specs.iter().map(|spec| spec.ir.clone()).collect(),
        voices,
        steal,
        input_channels,
        voice,
        process,
        asserts,
    };
    program.validate().map_err(|e| {
        err(
            "E0999",
            format!("internal compiler error: {}", e.0),
            plugin.name.span,
        )
    })?;
    Ok(program)
}

fn check_output_type(eval: &Eval, ret: &TypeExpr) -> Result<()> {
    match eval.resolve_type(ret)? {
        Ty::Stereo | Ty::Scalar(Scalar::Float(PLAIN)) => Ok(()),
        other => Err(err(
            "E0428",
            format!(
                "a plugin body returns `Stereo` or `float`, not {}",
                other.name()
            ),
            ret.span(),
        )),
    }
}

fn abstract_value(builder: &mut Builder, ty: &Ty, rate: Option<RateQualifier>) -> Value {
    let repr = match rate {
        Some(RateQualifier::Const) => Repr::Const(1.0),
        Some(RateQualifier::Control) => builder.input(Input::SampleRate),
        None => builder.input(Input::AudioIn(0)),
    };
    match ty {
        Ty::Scalar(scalar) => Value::Num(Num { ty: *scalar, repr }),
        Ty::Stereo => Value::Stereo(
            Num {
                ty: Scalar::FLOAT,
                repr,
            },
            Num {
                ty: Scalar::FLOAT,
                repr,
            },
        ),
        Ty::Note => Value::Note,
        Ty::Array(element, length) => Value::Array(Rc::new(
            (0..*length)
                .map(|_| abstract_value(builder, element, rate))
                .collect(),
        )),
        Ty::Tuple(fields) => Value::Tuple(Rc::new(
            fields
                .iter()
                .map(|(name, field)| (name.clone(), abstract_value(builder, field, rate)))
                .collect(),
        )),
    }
}

fn check_unused(g: &Globals, entry: u32) -> Vec<Diagnostic> {
    let saved_sites = g.sites.borrow().clone();
    let saved_index = g.site_index.borrow().clone();
    let mut unused: Vec<Rc<FnDecl>> = g
        .fns
        .values()
        .filter(|decl| decl.name.span.file == entry && !g.called.borrow().contains(&decl.name.name))
        .cloned()
        .collect();
    unused.sort_by_key(|decl| decl.span.start);
    let mut diagnostics = Vec::new();
    for decl in unused {
        if decl.params.iter().any(|param| param.ty.is_none()) {
            continue;
        }
        let mut eval = Eval::new(
            g,
            Mode::Body,
            Some(Builder::new(HashMap::new(), HashMap::new())),
        );
        eval.dry_run = true;
        let mut args = Vec::new();
        let mut failed = None;
        for param in &decl.params {
            let ty = match eval.resolve_type(param.ty.as_ref().expect("typed")) {
                Ok(ty) => ty,
                Err(diagnostic) => {
                    failed = Some(diagnostic);
                    break;
                }
            };
            let value = abstract_value(
                eval.builder.as_mut().expect("dry-run builder"),
                &ty,
                param.rate,
            );
            args.push(ArgValue {
                name: None,
                value,
                span: param.name.span,
            });
        }
        let outcome = match failed {
            Some(diagnostic) => Err(diagnostic),
            None => eval.call_fn(decl.clone(), args, decl.name.span),
        };
        if let Err(diagnostic) = outcome {
            diagnostics.push(diagnostic);
        }
    }
    *g.sites.borrow_mut() = saved_sites;
    *g.site_index.borrow_mut() = saved_index;
    diagnostics
}
