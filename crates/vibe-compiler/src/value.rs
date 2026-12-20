use crate::ast::Expr;
use crate::builder::Repr;
use crate::testlib::{InputSpec, NoteSpec, Signal};
use crate::units::{self, Dim, PLAIN};
use std::rc::Rc;
use vibe_ir::UnOp;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scalar {
    Float(Dim),
    Int,
    Bool,
}

impl Scalar {
    pub const FLOAT: Scalar = Scalar::Float(PLAIN);

    pub fn name(self) -> String {
        match self {
            Scalar::Float(dim) => units::dim_name(dim),
            Scalar::Int => "int".into(),
            Scalar::Bool => "bool".into(),
        }
    }

    pub fn dim(self) -> Option<Dim> {
        match self {
            Scalar::Float(dim) => Some(dim),
            Scalar::Int => Some(PLAIN),
            Scalar::Bool => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Num {
    pub ty: Scalar,
    pub repr: Repr,
}

impl Num {
    pub fn constant(ty: Scalar, value: f64) -> Num {
        Num {
            ty,
            repr: Repr::Const(value),
        }
    }

    pub fn float(value: f64) -> Num {
        Num::constant(Scalar::FLOAT, value)
    }

    pub fn boolean(value: bool) -> Num {
        Num::constant(Scalar::Bool, vibe_ir::truth(value))
    }

    pub fn as_const(self) -> Option<f64> {
        match self.repr {
            Repr::Const(value) => Some(value),
            Repr::Val(_) => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Builtin {
    Math(UnOp),
    Frac,
    Int,
    Float,
    Hz,
    Seconds,
    Samples,
    Min,
    Max,
    Pow,
    Noise,
    DelayLine,
    Stereo,
    Render,
    Note,
    Impulse,
    TestSine,
    TestNoise,
    Sweep,
    Peak,
    Rms,
    Dc,
    Pitch,
}

impl Builtin {
    pub fn runtime(name: &str) -> Option<Builtin> {
        Some(match name {
            "sin" => Builtin::Math(UnOp::Sin),
            "cos" => Builtin::Math(UnOp::Cos),
            "tan" => Builtin::Math(UnOp::Tan),
            "tanh" => Builtin::Math(UnOp::Tanh),
            "exp" => Builtin::Math(UnOp::Exp),
            "log" => Builtin::Math(UnOp::Ln),
            "log2" => Builtin::Math(UnOp::Log2),
            "log10" => Builtin::Math(UnOp::Log10),
            "sqrt" => Builtin::Math(UnOp::Sqrt),
            "abs" => Builtin::Math(UnOp::Abs),
            "floor" => Builtin::Math(UnOp::Floor),
            "frac" => Builtin::Frac,
            "int" => Builtin::Int,
            "float" => Builtin::Float,
            "hz" => Builtin::Hz,
            "seconds" => Builtin::Seconds,
            "samples" => Builtin::Samples,
            "min" => Builtin::Min,
            "max" => Builtin::Max,
            "pow" => Builtin::Pow,
            "noise" => Builtin::Noise,
            "delayline" => Builtin::DelayLine,
            "Stereo" => Builtin::Stereo,
            _ => return None,
        })
    }

    pub fn test(name: &str) -> Option<Builtin> {
        Some(match name {
            "render" => Builtin::Render,
            "note" => Builtin::Note,
            "impulse" => Builtin::Impulse,
            "sine" => Builtin::TestSine,
            "noise" => Builtin::TestNoise,
            "sweep" => Builtin::Sweep,
            "peak" => Builtin::Peak,
            "rms" => Builtin::Rms,
            "dc" => Builtin::Dc,
            "pitch" => Builtin::Pitch,
            _ => return None,
        })
    }

    pub const RUNTIME_NAMES: [&'static str; 23] = [
        "sin",
        "cos",
        "tan",
        "tanh",
        "exp",
        "log",
        "log2",
        "log10",
        "sqrt",
        "abs",
        "floor",
        "frac",
        "int",
        "float",
        "hz",
        "seconds",
        "samples",
        "min",
        "max",
        "pow",
        "noise",
        "delayline",
        "Stereo",
    ];

    pub const TEST_NAMES: [&'static str; 10] = [
        "render", "note", "impulse", "sine", "noise", "sweep", "peak", "rms", "dc", "pitch",
    ];

    pub fn params(self) -> &'static [(&'static str, bool)] {
        match self {
            Builtin::Math(_)
            | Builtin::Frac
            | Builtin::Int
            | Builtin::Float
            | Builtin::Hz
            | Builtin::Seconds => &[("x", true)],
            Builtin::Samples => &[("time", true)],
            Builtin::DelayLine => &[("max", true)],
            Builtin::Min | Builtin::Max => &[("a", true), ("b", true)],
            Builtin::Pow => &[("base", true), ("exponent", true)],
            Builtin::Noise | Builtin::Impulse => &[],
            Builtin::Stereo => &[("left", true), ("right", true)],
            Builtin::Render => &[
                ("plugin", true),
                ("input", false),
                ("notes", false),
                ("params", false),
                ("length", true),
                ("rate", false),
            ],
            Builtin::Note => &[
                ("pitch", true),
                ("at", true),
                ("length", true),
                ("velocity", false),
            ],
            Builtin::TestSine => &[("freq", true)],
            Builtin::TestNoise => &[("seed", false)],
            Builtin::Sweep => &[("from", true), ("to", true)],
            Builtin::Peak | Builtin::Rms | Builtin::Dc | Builtin::Pitch => {
                &[("signal", true), ("from", false), ("to", false)]
            }
        }
    }
}

#[derive(Clone, Debug)]
pub struct Lambda {
    pub param: String,
    pub body: Expr,
    pub scopes: Vec<Scope>,
}

#[derive(Clone, Debug)]
pub enum Callable {
    Fn(Rc<str>),
    Builtin(Builtin),
    Lambda(Rc<Lambda>),
}

#[derive(Clone, Debug)]
pub struct StateVar {
    pub template: Value,
    pub slots: Vec<u32>,
}

#[derive(Clone, Debug)]
pub enum Binding {
    Let(Value),
    Var(Value),
    State(StateVar),
}

pub type Scope = Vec<(String, Binding)>;

#[derive(Clone, Debug)]
pub enum Value {
    Unit,
    Num(Num),
    Stereo(Num, Num),
    Tuple(Rc<Vec<(String, Value)>>),
    Array(Rc<Vec<Value>>),
    Str(Rc<str>),
    Choice { labels: Rc<Vec<String>>, index: Num },
    Note,
    Func(Callable),
    Plugin(Rc<str>),
    Signal(Rc<Signal>),
    Input(Rc<InputSpec>),
    NoteSpec(NoteSpec),
    LineSpec(f64),
    Line(u32),
}

impl Value {
    pub fn type_name(&self) -> String {
        match self {
            Value::Unit => "nothing".into(),
            Value::Num(num) => num.ty.name(),
            Value::Stereo(num, _) => match num.ty {
                Scalar::Float(PLAIN) => "Stereo".into(),
                other => format!("Stereo of {}", other.name()),
            },
            Value::Tuple(fields) => {
                let inner: Vec<String> = fields
                    .iter()
                    .map(|(name, value)| format!("{name}: {}", value.type_name()))
                    .collect();
                format!("({})", inner.join(", "))
            }
            Value::Array(items) => match items.first() {
                Some(first) => format!("[{}; {}]", first.type_name(), items.len()),
                None => "an empty list".into(),
            },
            Value::Str(_) => "string".into(),
            Value::Choice { .. } => "choice".into(),
            Value::Note => "Note".into(),
            Value::Func(_) => "function".into(),
            Value::Plugin(_) => "plugin".into(),
            Value::Signal(_) => "Signal".into(),
            Value::Input(_) => "test input".into(),
            Value::NoteSpec(_) => "test note".into(),
            Value::LineSpec(_) | Value::Line(_) => "DelayLine".into(),
        }
    }

    pub fn flatten(&self, out: &mut Vec<Num>) -> bool {
        match self {
            Value::Unit => true,
            Value::Num(num) => {
                out.push(*num);
                true
            }
            Value::Stereo(left, right) => {
                out.push(*left);
                out.push(*right);
                true
            }
            Value::Tuple(fields) => fields.iter().all(|(_, value)| value.flatten(out)),
            Value::Array(items) => items.iter().all(|value| value.flatten(out)),
            Value::Choice { index, .. } => {
                out.push(*index);
                true
            }
            _ => false,
        }
    }

    pub fn rebuild(&self, nums: &mut impl Iterator<Item = Num>) -> Value {
        let mut next = |template: &Num| {
            let num = nums.next().unwrap_or(*template);
            Num {
                ty: template.ty,
                repr: num.repr,
            }
        };
        match self {
            Value::Num(num) => Value::Num(next(num)),
            Value::Stereo(left, right) => {
                let left = next(left);
                Value::Stereo(left, next(right))
            }
            Value::Tuple(fields) => Value::Tuple(Rc::new(
                fields
                    .iter()
                    .map(|(name, value)| (name.clone(), value.rebuild(nums)))
                    .collect(),
            )),
            Value::Array(items) => Value::Array(Rc::new(
                items.iter().map(|value| value.rebuild(nums)).collect(),
            )),
            Value::Choice { labels, index } => Value::Choice {
                labels: labels.clone(),
                index: next(index),
            },
            other => other.clone(),
        }
    }

    pub fn same_shape(&self, other: &Value) -> bool {
        match (self, other) {
            (Value::Unit, Value::Unit) | (Value::Note, Value::Note) => true,
            (Value::Num(a), Value::Num(b)) => a.ty == b.ty,
            (Value::Stereo(a, _), Value::Stereo(b, _)) => a.ty == b.ty,
            (Value::Tuple(a), Value::Tuple(b)) => {
                a.len() == b.len()
                    && a.iter()
                        .zip(b.iter())
                        .all(|((na, va), (nb, vb))| na == nb && va.same_shape(vb))
            }
            (Value::Array(a), Value::Array(b)) => {
                a.len() == b.len() && a.iter().zip(b.iter()).all(|(x, y)| x.same_shape(y))
            }
            (Value::Choice { labels: a, .. }, Value::Choice { labels: b, .. }) => a == b,
            (Value::Str(a), Value::Str(b)) => a == b,
            _ => false,
        }
    }

    pub fn holds_lines(&self) -> bool {
        match self {
            Value::LineSpec(_) | Value::Line(_) => true,
            Value::Tuple(fields) => fields.iter().any(|(_, value)| value.holds_lines()),
            Value::Array(items) => items.iter().any(Value::holds_lines),
            _ => false,
        }
    }

    pub fn is_const(&self) -> bool {
        let mut nums = Vec::new();
        !self.flatten(&mut nums) || nums.iter().all(|num| num.as_const().is_some())
    }
}
