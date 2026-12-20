use crate::ast::*;
use crate::builder::{Builder, Repr};
use crate::diagnostics::{Diagnostic, Result, closest};
use crate::interval::Interval;
use crate::source::{Sources, Span};
use crate::testlib::{InputSpec, NoteSpec, RenderRequest, TestHost};
use crate::units::{self, Dim, FREQ, PLAIN, TIME};
use crate::value::*;
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use vibe_ir::{BinOp, Input, Interpolation, MAX_DELAY_SECONDS, NoteField, UnOp};

const STEP_LIMIT: u64 = 10_000_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ConditionKind {
    Requires,
    Ensures,
    Assert,
    PluginEnsures,
}

impl ConditionKind {
    pub fn word(self) -> &'static str {
        match self {
            ConditionKind::Requires => "requires",
            ConditionKind::Ensures | ConditionKind::PluginEnsures => "ensures",
            ConditionKind::Assert => "assert",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConditionStatus {
    Proved,
    Tested,
    Failed,
    Unreached,
}

#[derive(Clone, Debug)]
pub struct Site {
    pub kind: ConditionKind,
    pub span: Span,
    pub text: String,
    pub owner: String,
    pub location: String,
    pub proved: u32,
    pub tested: u32,
    pub failed: u32,
}

impl Site {
    pub fn status(&self) -> ConditionStatus {
        if self.failed > 0 {
            ConditionStatus::Failed
        } else if self.tested > 0 {
            ConditionStatus::Tested
        } else if self.proved > 0 {
            ConditionStatus::Proved
        } else {
            ConditionStatus::Unreached
        }
    }

    pub fn message(&self) -> String {
        format!("{} {{ {} }} in {}", self.kind.word(), self.text, self.owner)
    }
}

#[derive(Clone, Debug)]
pub enum ParamKind {
    Float(Dim),
    Int,
    Bool,
    Labels(Rc<Vec<String>>),
    NumberChoices(Dim),
}

#[derive(Clone, Debug)]
pub struct ParamSpec {
    pub name: String,
    pub ir: vibe_ir::Param,
    pub kind: ParamKind,
    pub span: Span,
}

pub struct Globals<'a> {
    pub sources: &'a Sources,
    pub prelude_file: u32,
    pub fns: HashMap<String, Rc<FnDecl>>,
    pub consts: HashMap<String, Rc<ConstDecl>>,
    pub plugin: Option<Rc<PluginDecl>>,
    pub const_cache: RefCell<HashMap<String, Option<Value>>>,
    pub sites: RefCell<Vec<Site>>,
    pub site_index: RefCell<HashMap<(Span, ConditionKind), u32>>,
    pub params: RefCell<Option<Rc<Vec<ParamSpec>>>>,
    pub called: RefCell<HashSet<String>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Const,
    Body,
    Test,
}

struct Frame {
    name: String,
    ret: Option<Value>,
    ret_ty: Option<TypeExpr>,
    returned: Repr,
}

pub struct ArgValue {
    pub name: Option<Ident>,
    pub value: Value,
    pub span: Span,
}

pub struct Eval<'g, 'a, 'h> {
    pub g: &'g Globals<'a>,
    pub builder: Option<Builder>,
    pub mode: Mode,
    pub scopes: Vec<Scope>,
    pub alive: Repr,
    frames: Vec<Frame>,
    steps: u64,
    pub checks: bool,
    pub dry_run: bool,
    pub path: Vec<String>,
    path_counts: HashMap<String, u32>,
    pub done: Repr,
    pub voice_body: bool,
    pub host: Option<&'h mut dyn TestHost>,
    pub test_failures: Vec<String>,
}

fn err(code: &'static str, message: impl Into<String>, span: Span) -> Diagnostic {
    Diagnostic::error(code, message, span)
}

impl<'g, 'a, 'h> Eval<'g, 'a, 'h> {
    pub fn new(g: &'g Globals<'a>, mode: Mode, builder: Option<Builder>) -> Self {
        Eval {
            g,
            builder,
            mode,
            scopes: vec![Vec::new()],
            alive: Repr::Const(1.0),
            frames: Vec::new(),
            steps: 0,
            checks: false,
            dry_run: false,
            path: Vec::new(),
            path_counts: HashMap::new(),
            done: Repr::Const(0.0),
            voice_body: false,
            host: None,
            test_failures: Vec::new(),
        }
    }

    fn step(&mut self, span: Span) -> Result<()> {
        self.steps += 1;
        if self.steps > STEP_LIMIT {
            return Err(err(
                "E0207",
                "compile-time evaluation stopped after 10 million steps",
                span,
            )
            .help("look for a loop or table that is much larger than intended"));
        }
        Ok(())
    }

    fn b(&mut self) -> &mut Builder {
        self.builder
            .as_mut()
            .expect("run-time values exist only while a body is being built")
    }

    pub fn runtime(&mut self, span: Span, what: &str) -> Result<&mut Builder> {
        match self.builder.as_mut() {
            Some(builder) => Ok(builder),
            None => Err(err(
                "E0208",
                format!("{what} is only known while the plugin runs"),
                span,
            )
            .help("compile-time values and tests can use constants only")),
        }
    }

    pub fn bin(&mut self, op: BinOp, a: Repr, b: Repr) -> Repr {
        match (a, b) {
            (Repr::Const(x), Repr::Const(y)) => Repr::Const(op.apply(x, y)),
            _ => self.b().binary(op, a, b),
        }
    }

    pub fn un(&mut self, op: UnOp, a: Repr) -> Repr {
        match a {
            Repr::Const(x) => Repr::Const(op.apply(x)),
            _ => self.b().unary(op, a),
        }
    }

    pub fn sel(&mut self, c: Repr, a: Repr, b: Repr) -> Repr {
        match c {
            Repr::Const(value) => {
                if value != 0.0 {
                    a
                } else {
                    b
                }
            }
            _ => self.b().select(c, a, b),
        }
    }

    fn interval(&self, repr: Repr) -> Interval {
        match (&self.builder, repr) {
            (_, Repr::Const(value)) => Interval::point(value),
            (Some(builder), _) => builder.interval(repr),
            (None, _) => Interval::FULL,
        }
    }

    pub fn bind(&mut self, name: &str, binding: Binding) {
        self.scopes
            .last_mut()
            .expect("a scope is always open")
            .push((name.to_string(), binding));
    }

    fn find_binding(&self, name: &str) -> Option<Binding> {
        for scope in self.scopes.iter().rev() {
            for (bound, binding) in scope.iter().rev() {
                if bound == name {
                    return Some(binding.clone());
                }
            }
        }
        None
    }

    fn replace_binding(&mut self, name: &str, binding: Binding) {
        for scope in self.scopes.iter_mut().rev() {
            for (bound, slot) in scope.iter_mut().rev() {
                if bound == name {
                    *slot = binding;
                    return;
                }
            }
        }
    }

    fn visible_names(&self) -> Vec<String> {
        let mut names: Vec<String> = self
            .scopes
            .iter()
            .flatten()
            .map(|(name, _)| name.clone())
            .collect();
        names.extend(self.g.consts.keys().cloned());
        names.extend(self.g.fns.keys().cloned());
        names.extend(Builtin::RUNTIME_NAMES.iter().map(|name| name.to_string()));
        names.extend(
            ["pi", "tau", "samplerate"]
                .iter()
                .map(|name| name.to_string()),
        );
        if self.mode == Mode::Test {
            names.extend(Builtin::TEST_NAMES.iter().map(|name| name.to_string()));
            names.push("silence".into());
        }
        names
    }

    pub fn lookup(&mut self, name: &str, span: Span) -> Result<Value> {
        if let Some(binding) = self.find_binding(name) {
            return match binding {
                Binding::Let(value) | Binding::Var(value) => Ok(value),
                Binding::State(state) => Ok(self.read_state(&state)),
            };
        }
        if self.mode == Mode::Test {
            if let Some(builtin) = Builtin::test(name) {
                return Ok(Value::Func(Callable::Builtin(builtin)));
            }
            if name == "silence" {
                return Ok(Value::Input(Rc::new(InputSpec::Silence)));
            }
        }
        if let Some(decl) = self.g.consts.get(name).cloned() {
            return self.const_value(decl);
        }
        if self.g.fns.contains_key(name) {
            return Ok(Value::Func(Callable::Fn(name.into())));
        }
        if let Some(builtin) = Builtin::runtime(name) {
            return Ok(Value::Func(Callable::Builtin(builtin)));
        }
        match name {
            "pi" => return Ok(Value::Num(Num::float(std::f64::consts::PI))),
            "tau" => return Ok(Value::Num(Num::float(std::f64::consts::TAU))),
            "samplerate" => {
                let repr = self.runtime(span, "`samplerate`")?.input(Input::SampleRate);
                return Ok(Value::Num(Num {
                    ty: Scalar::Float(FREQ),
                    repr,
                }));
            }
            _ => {}
        }
        if let Some(plugin) = &self.g.plugin
            && plugin.name.name == name
        {
            return Ok(Value::Plugin(name.into()));
        }
        let mut diagnostic =
            err("E0201", format!("unknown name `{name}`"), span).label("not defined here");
        let names = self.visible_names();
        if let Some(near) = closest(name, names.iter().map(String::as_str)) {
            diagnostic = diagnostic.help(format!("did you mean `{near}`?"));
        }
        Err(diagnostic)
    }

    fn const_value(&mut self, decl: Rc<ConstDecl>) -> Result<Value> {
        let name = decl.name.name.clone();
        if let Some(entry) = self.g.const_cache.borrow().get(&name) {
            return match entry {
                Some(value) => Ok(value.clone()),
                None => Err(err(
                    "E0209",
                    format!("`{name}` is defined in terms of itself"),
                    decl.name.span,
                )),
            };
        }
        self.g.const_cache.borrow_mut().insert(name.clone(), None);
        let mut sub = Eval::new(self.g, Mode::Const, None);
        sub.steps = self.steps;
        let value = sub.eval(&decl.value)?;
        let value = match &decl.ty {
            Some(ty) => sub.conform(value, ty, decl.value.span)?,
            None => value,
        };
        self.steps = sub.steps;
        self.g
            .const_cache
            .borrow_mut()
            .insert(name, Some(value.clone()));
        Ok(value)
    }

    pub fn read_state(&mut self, state: &StateVar) -> Value {
        let nums: Vec<Num> = state
            .slots
            .iter()
            .map(|slot| Num {
                ty: Scalar::FLOAT,
                repr: self.b().read_state(*slot),
            })
            .collect();
        state.template.rebuild(&mut nums.into_iter())
    }

    fn write_state(&mut self, state: &StateVar, value: &Value) {
        let mut nums = Vec::new();
        value.flatten(&mut nums);
        for (slot, num) in state.slots.iter().zip(nums) {
            self.b().write_state(*slot, num.repr);
        }
    }

    pub fn eval(&mut self, expr: &Expr) -> Result<Value> {
        self.step(expr.span)?;
        match &expr.kind {
            ExprKind::Number {
                value,
                is_int,
                unit,
            } => self.number(*value, *is_int, *unit, expr.span),
            ExprKind::Str(text) => Ok(Value::Str(text.as_str().into())),
            ExprKind::Bool(value) => Ok(Value::Num(Num::boolean(*value))),
            ExprKind::Name(name) => self.lookup(name, expr.span),
            ExprKind::Unary(op, operand) => {
                let value = self.eval(operand)?;
                self.unary(*op, value, expr.span)
            }
            ExprKind::Binary(op, left, right) => {
                let a = self.eval(left)?;
                let b = self.eval(right)?;
                self.binary(*op, a, b, left.span, right.span)
            }
            ExprKind::Call { callee, args } => self.call(callee, args, expr.span),
            ExprKind::Field(base, field) => {
                let value = self.eval(base)?;
                self.field(value, field)
            }
            ExprKind::Index(base, index) => {
                let value = self.eval(base)?;
                let position = self.eval(index)?;
                self.index(value, position, base.span, index.span)
            }
            ExprKind::If {
                cond,
                then,
                otherwise,
            } => self.if_expr(cond, then, otherwise.as_deref(), true, expr.span),
            ExprKind::Block(block) => self.exec_block(block),
            ExprKind::List(items) => {
                let mut values = Vec::new();
                for item in items {
                    let value = self.eval(item)?;
                    if let Some(first) = values.first()
                        && !Value::same_shape(first, &value)
                        && !matches!(value, Value::NoteSpec(_))
                    {
                        return Err(err(
                            "E0202",
                            format!(
                                "list items must share one type: this is {}, the first is {}",
                                value.type_name(),
                                Value::type_name(first)
                            ),
                            item.span,
                        ));
                    }
                    values.push(value);
                }
                Ok(Value::Array(Rc::new(values)))
            }
            ExprKind::Repeat(item, count) => {
                let value = self.eval(item)?;
                let count_value = self.eval(count)?;
                let n = self.const_int(&count_value, count.span, "an array length")?;
                if !(1..=65536).contains(&n) {
                    return Err(err(
                        "E0210",
                        format!("array length {n} is outside 1 to 65536"),
                        count.span,
                    ));
                }
                Ok(Value::Array(Rc::new(vec![value; n as usize])))
            }
            ExprKind::Tuple(fields) => {
                let mut values: Vec<(String, Value)> = Vec::new();
                for (name, value) in fields {
                    if values.iter().any(|(existing, _)| existing == &name.name) {
                        return Err(err(
                            "E0211",
                            format!("field `{}` appears twice", name.name),
                            name.span,
                        ));
                    }
                    let value = self.eval(value)?;
                    values.push((name.name.clone(), value));
                }
                Ok(Value::Tuple(Rc::new(values)))
            }
            ExprKind::Lambda(param, body) => Ok(Value::Func(Callable::Lambda(Rc::new(Lambda {
                param: param.name.clone(),
                body: (**body).clone(),
                scopes: self.scopes.clone(),
            })))),
            ExprKind::Oversample(..) => Err(err(
                "E0901",
                "`oversample` comes after the first release",
                expr.span,
            )),
        }
    }

    fn number(
        &mut self,
        value: f64,
        is_int: bool,
        unit: Option<units::UnitSuffix>,
        span: Span,
    ) -> Result<Value> {
        match unit {
            None if is_int => {
                if value > i32::MAX as f64 {
                    return Err(err("E0212", "integer is too large for 32 bits", span));
                }
                Ok(Value::Num(Num::constant(Scalar::Int, value)))
            }
            None => Ok(Value::Num(Num::float(value))),
            Some(unit) => match unit.convert(value) {
                Some((converted, dim)) => {
                    Ok(Value::Num(Num::constant(Scalar::Float(dim), converted)))
                }
                None => Err(err(
                    "E0902",
                    format!(
                        "`{}` needs the host transport, which comes after the first release",
                        unit.suffix()
                    ),
                    span,
                )
                .help("use a time such as `250ms` for now")),
            },
        }
    }

    pub fn const_int(&mut self, value: &Value, span: Span, what: &str) -> Result<i64> {
        match value {
            Value::Num(Num {
                ty: Scalar::Int,
                repr: Repr::Const(n),
            }) => Ok(*n as i64),
            Value::Num(Num {
                ty: Scalar::Int, ..
            }) => Err(err(
                "E0213",
                format!("{what} must be known at compile time"),
                span,
            )),
            other => Err(err(
                "E0202",
                format!("{what} must be an int, found {}", other.type_name()),
                span,
            )),
        }
    }

    pub fn const_float(&mut self, value: &Value, dim: Dim, span: Span, what: &str) -> Result<f64> {
        match value {
            Value::Num(
                num @ Num {
                    ty: Scalar::Float(_) | Scalar::Int,
                    ..
                },
            ) => {
                let found = num.ty.dim().unwrap_or(PLAIN);
                if found != dim {
                    return Err(self.unit_error(dim, found, span, what));
                }
                num.as_const().ok_or_else(|| {
                    err(
                        "E0213",
                        format!("{what} must be known at compile time"),
                        span,
                    )
                })
            }
            other => Err(err(
                "E0202",
                format!(
                    "{what} must be {}, found {}",
                    article(&units::dim_name(dim)),
                    other.type_name()
                ),
                span,
            )),
        }
    }

    pub fn unit_error(&self, expected: Dim, found: Dim, span: Span, what: &str) -> Diagnostic {
        let expected_name = units::dim_name(expected);
        let found_name = if found == PLAIN {
            "a plain number".to_string()
        } else {
            article(&units::dim_name(found))
        };
        let message = format!("expected {}, found {found_name}", article(&expected_name));
        let message = if what.is_empty() {
            message
        } else {
            format!("{what} {message}")
        };
        let mut diagnostic = err("E0203", message, span).label(if found == PLAIN {
            "plain number".to_string()
        } else {
            units::dim_name(found)
        });
        if found == PLAIN {
            diagnostic = diagnostic.help(units::unit_hint(expected));
        } else if expected == PLAIN {
            diagnostic =
                diagnostic.help("divide by a unit to get a plain number, such as `t / 1s`");
        }
        diagnostic
    }

    fn map_num(
        &mut self,
        value: Value,
        span: Span,
        what: &str,
        mut f: impl FnMut(&mut Self, Num) -> Result<Num>,
    ) -> Result<Value> {
        match value {
            Value::Num(num) => Ok(Value::Num(f(self, num)?)),
            Value::Stereo(left, right) => {
                let left = f(self, left)?;
                Ok(Value::Stereo(left, f(self, right)?))
            }
            other => Err(err(
                "E0202",
                format!("{what} needs a number, found {}", other.type_name()),
                span,
            )),
        }
    }

    fn unary(&mut self, op: UnaryOp, value: Value, span: Span) -> Result<Value> {
        if let Value::Input(spec) = &value
            && op == UnaryOp::Neg
        {
            return Ok(Value::Input(Rc::new(InputSpec::Scaled(
                Box::new((**spec).clone()),
                -1.0,
            ))));
        }
        match op {
            UnaryOp::Plus => self.map_num(value, span, "`+`", |_, num| {
                if num.ty == Scalar::Bool {
                    Err(err("E0202", "`+` needs a number, found bool", span))
                } else {
                    Ok(num)
                }
            }),
            UnaryOp::Neg => self.map_num(value, span, "`-`", |this, num| {
                if num.ty == Scalar::Bool {
                    return Err(err("E0202", "`-` needs a number, found bool", span)
                        .help("use `!` to negate a bool"));
                }
                Ok(Num {
                    ty: num.ty,
                    repr: this.un(UnOp::Neg, num.repr),
                })
            }),
            UnaryOp::Not => self.map_num(value, span, "`!`", |this, num| {
                if num.ty != Scalar::Bool {
                    return Err(err(
                        "E0202",
                        format!("`!` needs a bool, found {}", num.ty.name()),
                        span,
                    ));
                }
                Ok(Num {
                    ty: Scalar::Bool,
                    repr: this.un(UnOp::Not, num.repr),
                })
            }),
        }
    }

    pub fn binary(
        &mut self,
        op: BinaryOp,
        a: Value,
        b: Value,
        a_span: Span,
        b_span: Span,
    ) -> Result<Value> {
        let span = a_span.to(b_span);
        match (&a, &b) {
            (Value::Str(x), Value::Str(y)) if matches!(op, BinaryOp::Eq | BinaryOp::Ne) => {
                return Ok(Value::Num(Num::boolean((x == y) == (op == BinaryOp::Eq))));
            }
            (Value::Choice { labels, index }, Value::Str(label))
            | (Value::Str(label), Value::Choice { labels, index })
                if matches!(op, BinaryOp::Eq | BinaryOp::Ne) =>
            {
                let label_span = if matches!(a, Value::Str(_)) {
                    a_span
                } else {
                    b_span
                };
                let position = labels
                    .iter()
                    .position(|candidate| candidate.as_str() == &**label);
                let Some(position) = position else {
                    let mut diagnostic = err(
                        "E0214",
                        format!("`{label}` is not one of this parameter's choices"),
                        label_span,
                    )
                    .label("unknown choice");
                    diagnostic = match closest(label, labels.iter().map(String::as_str)) {
                        Some(near) => diagnostic.help(format!("did you mean \"{near}\"?")),
                        None => diagnostic.help(format!("the choices are {}", quoted(labels))),
                    };
                    return Err(diagnostic);
                };
                let bin_op = if op == BinaryOp::Eq {
                    BinOp::Eq
                } else {
                    BinOp::Ne
                };
                let repr = self.bin(bin_op, index.repr, Repr::Const(position as f64));
                return Ok(Value::Num(Num {
                    ty: Scalar::Bool,
                    repr,
                }));
            }
            (Value::Input(x), Value::Num(n)) | (Value::Num(n), Value::Input(x))
                if op == BinaryOp::Mul =>
            {
                let gain = n.as_const().unwrap_or(1.0);
                return Ok(Value::Input(Rc::new(InputSpec::Scaled(
                    Box::new((**x).clone()),
                    gain,
                ))));
            }
            (Value::Input(x), Value::Num(n)) if op == BinaryOp::Div => {
                let gain = 1.0 / n.as_const().unwrap_or(1.0);
                return Ok(Value::Input(Rc::new(InputSpec::Scaled(
                    Box::new((**x).clone()),
                    gain,
                ))));
            }
            (Value::Input(x), Value::Input(y)) if op == BinaryOp::Add => {
                return Ok(Value::Input(Rc::new(InputSpec::Sum(
                    Box::new((**x).clone()),
                    Box::new((**y).clone()),
                ))));
            }
            _ => {}
        }
        match (a, b) {
            (Value::Num(x), Value::Num(y)) => {
                Ok(Value::Num(self.num_binary(op, x, y, a_span, b_span)?))
            }
            (Value::Stereo(xl, xr), Value::Num(y)) => {
                let left = self.num_binary(op, xl, y, a_span, b_span)?;
                Ok(Value::Stereo(
                    left,
                    self.num_binary(op, xr, y, a_span, b_span)?,
                ))
            }
            (Value::Num(x), Value::Stereo(yl, yr)) => {
                let left = self.num_binary(op, x, yl, a_span, b_span)?;
                Ok(Value::Stereo(
                    left,
                    self.num_binary(op, x, yr, a_span, b_span)?,
                ))
            }
            (Value::Stereo(xl, xr), Value::Stereo(yl, yr)) => {
                let left = self.num_binary(op, xl, yl, a_span, b_span)?;
                Ok(Value::Stereo(
                    left,
                    self.num_binary(op, xr, yr, a_span, b_span)?,
                ))
            }
            (x, y) => {
                let mut diagnostic = err(
                    "E0202",
                    format!(
                        "`{}` cannot combine {} and {}",
                        op.symbol(),
                        x.type_name(),
                        y.type_name()
                    ),
                    span,
                );
                if matches!(x, Value::Choice { .. }) || matches!(y, Value::Choice { .. }) {
                    diagnostic = diagnostic.help("compare a choice parameter with one of its names, as in `mode == \"lowpass\"`");
                }
                if matches!(x, Value::Tuple(_)) || matches!(y, Value::Tuple(_)) {
                    diagnostic = diagnostic.help("pick a field first, as in `f.lp`");
                }
                Err(diagnostic)
            }
        }
    }

    fn num_binary(
        &mut self,
        op: BinaryOp,
        a: Num,
        b: Num,
        a_span: Span,
        b_span: Span,
    ) -> Result<Num> {
        let span = a_span.to(b_span);
        let symbol = op.symbol();
        if matches!(op, BinaryOp::And | BinaryOp::Or) {
            for (num, side) in [(a, a_span), (b, b_span)] {
                if num.ty != Scalar::Bool {
                    return Err(err(
                        "E0202",
                        format!("`{symbol}` needs bools, found {}", num.ty.name()),
                        side,
                    ));
                }
            }
            let bin_op = if op == BinaryOp::And {
                BinOp::And
            } else {
                BinOp::Or
            };
            return Ok(Num {
                ty: Scalar::Bool,
                repr: self.bin(bin_op, a.repr, b.repr),
            });
        }
        let compare = match op {
            BinaryOp::Eq => Some(BinOp::Eq),
            BinaryOp::Ne => Some(BinOp::Ne),
            BinaryOp::Lt => Some(BinOp::Lt),
            BinaryOp::Le => Some(BinOp::Le),
            BinaryOp::Gt => Some(BinOp::Gt),
            BinaryOp::Ge => Some(BinOp::Ge),
            _ => None,
        };
        if a.ty == Scalar::Bool || b.ty == Scalar::Bool {
            if a.ty == b.ty && matches!(op, BinaryOp::Eq | BinaryOp::Ne) {
                return Ok(Num {
                    ty: Scalar::Bool,
                    repr: self.bin(compare.expect("equality"), a.repr, b.repr),
                });
            }
            let side = if a.ty == Scalar::Bool { a_span } else { b_span };
            return Err(err(
                "E0202",
                format!("`{symbol}` needs numbers, found bool"),
                side,
            )
            .help("use `if` to turn a bool into a number"));
        }
        if a.ty == Scalar::Int && b.ty == Scalar::Int {
            let (ty, bin_op) = match op {
                BinaryOp::Add => (Scalar::Int, BinOp::Add),
                BinaryOp::Sub => (Scalar::Int, BinOp::Sub),
                BinaryOp::Mul => (Scalar::Int, BinOp::Mul),
                BinaryOp::Div => (Scalar::Int, BinOp::FloorDiv),
                BinaryOp::Rem => (Scalar::Int, BinOp::FloorMod),
                _ => (Scalar::Bool, compare.expect("comparison")),
            };
            return Ok(Num {
                ty,
                repr: self.bin(bin_op, a.repr, b.repr),
            });
        }
        let da = a.ty.dim().unwrap_or(PLAIN);
        let db = b.ty.dim().unwrap_or(PLAIN);
        let same = |this: &Self| -> Result<()> {
            if da == db {
                return Ok(());
            }
            let (expected, found, side) = if db == PLAIN {
                (da, db, b_span)
            } else if da == PLAIN {
                (db, da, a_span)
            } else {
                (da, db, b_span)
            };
            if expected != PLAIN && found != PLAIN {
                return Err(err(
                    "E0203",
                    format!(
                        "`{symbol}` cannot combine {} and {}",
                        units::dim_name(da),
                        units::dim_name(db)
                    ),
                    span,
                ));
            }
            Err(this.unit_error(expected, found, side, &format!("`{symbol}`")))
        };
        let (dim, bin_op) = match op {
            BinaryOp::Add => {
                same(self)?;
                (Some(da), BinOp::Add)
            }
            BinaryOp::Sub => {
                same(self)?;
                (Some(da), BinOp::Sub)
            }
            BinaryOp::Rem => {
                same(self)?;
                (Some(da), BinOp::FloorMod)
            }
            BinaryOp::Mul => (Some(da + db), BinOp::Mul),
            BinaryOp::Div => (Some(da - db), BinOp::Div),
            _ => {
                same(self)?;
                (None, compare.expect("comparison"))
            }
        };
        let repr = self.bin(bin_op, a.repr, b.repr);
        Ok(Num {
            ty: dim.map(Scalar::Float).unwrap_or(Scalar::Bool),
            repr,
        })
    }

    fn field(&mut self, value: Value, field: &Ident) -> Result<Value> {
        let name = field.name.as_str();
        match &value {
            Value::Tuple(fields) => {
                if let Some((_, found)) = fields.iter().find(|(candidate, _)| candidate == name) {
                    return Ok(found.clone());
                }
                let mut diagnostic = err(
                    "E0215",
                    format!("{} has no field `{name}`", value.type_name()),
                    field.span,
                );
                if let Some(near) = closest(name, fields.iter().map(|(n, _)| n.as_str())) {
                    diagnostic = diagnostic.help(format!("did you mean `{near}`?"));
                }
                Err(diagnostic)
            }
            Value::Stereo(left, right) => match name {
                "left" => Ok(Value::Num(*left)),
                "right" => Ok(Value::Num(*right)),
                _ => Err(
                    err("E0215", format!("Stereo has no field `{name}`"), field.span)
                        .help("use `.left` or `.right`"),
                ),
            },
            Value::Note => {
                let (note_field, ty) = match name {
                    "pitch" => (NoteField::Pitch, Scalar::FLOAT),
                    "freq" => (NoteField::Freq, Scalar::Float(FREQ)),
                    "velocity" => (NoteField::Velocity, Scalar::FLOAT),
                    "release_velocity" => (NoteField::ReleaseVelocity, Scalar::FLOAT),
                    "gate" => (NoteField::Gate, Scalar::Bool),
                    "key_down" => (NoteField::KeyDown, Scalar::Bool),
                    "pressure" => (NoteField::Pressure, Scalar::FLOAT),
                    "timbre" => (NoteField::Timbre, Scalar::FLOAT),
                    "age" => (NoteField::Age, Scalar::Float(TIME)),
                    "id" => (NoteField::Id, Scalar::Int),
                    _ => {
                        let fields = [
                            "pitch",
                            "freq",
                            "velocity",
                            "release_velocity",
                            "gate",
                            "key_down",
                            "pressure",
                            "timbre",
                            "age",
                            "id",
                        ];
                        let mut diagnostic =
                            err("E0215", format!("Note has no field `{name}`"), field.span);
                        if let Some(near) = closest(name, fields) {
                            diagnostic = diagnostic.help(format!("did you mean `{near}`?"));
                        }
                        return Err(diagnostic);
                    }
                };
                let repr = self
                    .runtime(field.span, "a note")?
                    .input(Input::Note(note_field));
                Ok(Value::Num(Num { ty, repr }))
            }
            other => Err(err(
                "E0215",
                format!("{} has no field `{name}`", other.type_name()),
                field.span,
            )),
        }
    }

    fn index(
        &mut self,
        value: Value,
        position: Value,
        base_span: Span,
        index_span: Span,
    ) -> Result<Value> {
        let Value::Array(items) = &value else {
            return Err(err(
                "E0202",
                format!("only arrays can be indexed, found {}", value.type_name()),
                base_span,
            ));
        };
        let Value::Num(Num {
            ty: Scalar::Int,
            repr,
        }) = position
        else {
            return Err(err(
                "E0202",
                format!("an index must be an int, found {}", position.type_name()),
                index_span,
            )
            .help("use `int(x)` to truncate a float"));
        };
        let len = items.len();
        if let Repr::Const(at) = repr {
            let at = at as i64;
            if at < 0 || at as usize >= len {
                return Err(err(
                    "E0216",
                    format!("index {at} is outside this array of {len}"),
                    index_span,
                ));
            }
            return Ok(items[at as usize].clone());
        }
        let wrapped = self.bin(BinOp::FloorMod, repr, Repr::Const(len as f64));
        let mut result = items[len - 1].clone();
        for at in (0..len - 1).rev() {
            let hit = self.bin(BinOp::Eq, wrapped, Repr::Const(at as f64));
            result = self.merge(hit, &items[at], &result, index_span)?;
        }
        Ok(result)
    }

    pub fn merge(&mut self, cond: Repr, a: &Value, b: &Value, span: Span) -> Result<Value> {
        if let Repr::Const(c) = cond {
            return Ok(if c != 0.0 { a.clone() } else { b.clone() });
        }
        let (a, b) = coerce_pair(a, b);
        if !a.same_shape(&b) {
            return Err(err(
                "E0217",
                format!(
                    "the two branches give different types: {} and {}",
                    a.type_name(),
                    b.type_name()
                ),
                span,
            ));
        }
        let mut xs = Vec::new();
        let mut ys = Vec::new();
        if !a.flatten(&mut xs) || !b.flatten(&mut ys) {
            return Err(err(
                "E0217",
                format!("a {} cannot depend on a run-time condition", a.type_name()),
                span,
            ));
        }
        let merged: Vec<Num> = xs
            .into_iter()
            .zip(ys)
            .map(|(x, y)| Num {
                ty: x.ty,
                repr: self.sel(cond, x.repr, y.repr),
            })
            .collect();
        Ok(a.rebuild(&mut merged.into_iter()))
    }

    pub fn expect_bool(&self, value: Value, span: Span, what: &str) -> Result<Num> {
        match value {
            Value::Num(num) if num.ty == Scalar::Bool => Ok(num),
            Value::Stereo(..) => Err(err(
                "E0202",
                format!("{what} must be one bool, found a Stereo value"),
                span,
            )
            .help("compare each channel, as in `x.left > 0.0`")),
            other => Err(err(
                "E0202",
                format!("{what} must be a bool, found {}", other.type_name()),
                span,
            )),
        }
    }

    fn returned(&self) -> Repr {
        self.frames
            .last()
            .map(|frame| frame.returned)
            .unwrap_or(Repr::Const(0.0))
    }

    fn dead(&self) -> bool {
        self.alive == Repr::Const(0.0)
    }

    fn if_expr(
        &mut self,
        cond: &Expr,
        then: &Block,
        otherwise: Option<&Expr>,
        want_value: bool,
        span: Span,
    ) -> Result<Value> {
        let c = self.eval(cond)?;
        let c = self.expect_bool(c, cond.span, "an `if` condition")?;
        if let Repr::Const(value) = c.repr {
            return if value != 0.0 {
                self.exec_block(then)
            } else {
                match otherwise {
                    Some(branch) => self.else_branch(branch, want_value),
                    None => Ok(Value::Unit),
                }
            };
        }
        let entry = self.alive;
        self.alive = self.bin(BinOp::And, entry, c.repr);
        let a = self.exec_block(then)?;
        let then_dead = self.dead();
        let not_c = self.un(UnOp::Not, c.repr);
        self.alive = self.bin(BinOp::And, entry, not_c);
        let b = match otherwise {
            Some(branch) => self.else_branch(branch, want_value)?,
            None => Value::Unit,
        };
        let else_dead = self.dead();
        let returned = self.returned();
        let not_returned = self.un(UnOp::Not, returned);
        self.alive = self.bin(BinOp::And, entry, not_returned);
        if !want_value {
            return Ok(Value::Unit);
        }
        match (then_dead, else_dead) {
            (true, true) => Ok(Value::Unit),
            (true, false) => Ok(b),
            (false, true) => Ok(a),
            _ => {
                if otherwise.is_none() && !matches!(a, Value::Unit) {
                    return Err(err(
                        "E0218",
                        "an `if` used as a value needs an `else`",
                        span,
                    ));
                }
                self.merge(c.repr, &a, &b, span)
            }
        }
    }

    fn else_branch(&mut self, branch: &Expr, want_value: bool) -> Result<Value> {
        match &branch.kind {
            ExprKind::If {
                cond,
                then,
                otherwise,
            } => self.if_expr(cond, then, otherwise.as_deref(), want_value, branch.span),
            _ => self.eval(branch),
        }
    }

    pub fn exec_block(&mut self, block: &Block) -> Result<Value> {
        self.scopes.push(Vec::new());
        let result = self.exec_block_inner(block);
        self.scopes.pop();
        result
    }

    fn exec_block_inner(&mut self, block: &Block) -> Result<Value> {
        for stmt in &block.stmts {
            if self.dead() {
                return Ok(Value::Unit);
            }
            self.exec(stmt)?;
        }
        if self.dead() {
            return Ok(Value::Unit);
        }
        match &block.tail {
            Some(tail) => self.eval(tail),
            None => Ok(Value::Unit),
        }
    }

    fn exec(&mut self, stmt: &Stmt) -> Result<()> {
        self.step(stmt.span)?;
        match &stmt.kind {
            StmtKind::Let { pattern, ty, value } => {
                let mut result = self.eval(value)?;
                if let Some(ty) = ty {
                    result = self.conform(result, ty, value.span)?;
                }
                self.bind_pattern(pattern, result, value.span)
            }
            StmtKind::Var { name, ty, value } => {
                let mut result = self.eval(value)?;
                if let Some(ty) = ty {
                    result = self.conform(result, ty, value.span)?;
                }
                self.bind(&name.name, Binding::Var(result));
                Ok(())
            }
            StmtKind::State { name, ty, value } => self.declare_state(name, ty.as_ref(), value),
            StmtKind::Assign { target, op, value } => self.assign(target, *op, value, stmt.span),
            StmtKind::Expr(expr) => {
                match &expr.kind {
                    ExprKind::If {
                        cond,
                        then,
                        otherwise,
                    } => {
                        self.if_expr(cond, then, otherwise.as_deref(), false, expr.span)?;
                    }
                    _ => {
                        self.eval(expr)?;
                    }
                }
                Ok(())
            }
            StmtKind::Return(value) => self.do_return(value.as_ref(), stmt.span),
            StmtKind::For {
                var,
                start,
                end,
                body,
            } => {
                let from = self.eval(start)?;
                let from = self.const_int(&from, start.span, "a loop bound")?;
                let to = self.eval(end)?;
                let to = self.const_int(&to, end.span, "a loop bound")?;
                if to - from > 65536 {
                    return Err(err(
                        "E0210",
                        format!("a loop of {} iterations is too long", to - from),
                        end.span,
                    ));
                }
                let entry = self.alive;
                for i in from..to {
                    self.scopes.push(vec![(
                        var.name.clone(),
                        Binding::Let(Value::Num(Num::constant(Scalar::Int, i as f64))),
                    )]);
                    let result = self.exec_block(body);
                    self.scopes.pop();
                    result?;
                    let returned = self.returned();
                    let not_returned = self.un(UnOp::Not, returned);
                    self.alive = self.bin(BinOp::And, entry, not_returned);
                    if self.dead() {
                        break;
                    }
                }
                Ok(())
            }
            StmtKind::Emit(_) => Err(err(
                "E0903",
                "`emit` comes with note handlers after the first release",
                stmt.span,
            )),
            StmtKind::DoneWhen(cond) => {
                if !self.voice_body || self.frames.len() != 1 {
                    return Err(err(
                        "E0219",
                        "`done when` belongs directly in a voice body",
                        stmt.span,
                    ));
                }
                let value = self.eval(cond)?;
                let value = self.expect_bool(value, cond.span, "`done when`")?;
                let now = self.bin(BinOp::And, self.alive, value.repr);
                self.done = self.bin(BinOp::Or, self.done, now);
                Ok(())
            }
            StmtKind::Assert(cond) => {
                if self.mode == Mode::Test {
                    self.test_assert(cond, stmt.span)
                } else {
                    let owner = self
                        .frames
                        .last()
                        .map(|frame| frame.name.clone())
                        .unwrap_or_else(|| "this body".into());
                    self.check_condition(cond, ConditionKind::Assert, &owner)
                }
            }
        }
    }

    fn bind_pattern(&mut self, pattern: &Pattern, value: Value, span: Span) -> Result<()> {
        match pattern {
            Pattern::Name(name) => {
                self.bind(&name.name, Binding::Let(value));
                Ok(())
            }
            Pattern::Tuple(names) => {
                let parts: Vec<Value> = match &value {
                    Value::Tuple(fields) => fields.iter().map(|(_, v)| v.clone()).collect(),
                    Value::Stereo(left, right) => vec![Value::Num(*left), Value::Num(*right)],
                    Value::Array(items) => items.as_ref().clone(),
                    other => {
                        return Err(err(
                            "E0202",
                            format!("cannot unpack {}", other.type_name()),
                            span,
                        ));
                    }
                };
                if parts.len() != names.len() {
                    return Err(err(
                        "E0202",
                        format!(
                            "this unpacks {} names from a value with {} parts",
                            names.len(),
                            parts.len()
                        ),
                        span,
                    ));
                }
                for (name, part) in names.iter().zip(parts) {
                    self.bind(&name.name, Binding::Let(part));
                }
                Ok(())
            }
        }
    }

    fn allocate_lines(&mut self, value: &Value, span: Span) -> Result<Value> {
        match value {
            Value::LineSpec(seconds) => Ok(Value::Line(self.b().new_line(*seconds))),
            Value::Array(items) => Ok(Value::Array(Rc::new(
                items
                    .iter()
                    .map(|item| self.allocate_lines(item, span))
                    .collect::<Result<_>>()?,
            ))),
            Value::Tuple(fields) => Ok(Value::Tuple(Rc::new(
                fields
                    .iter()
                    .map(|(name, item)| Ok((name.clone(), self.allocate_lines(item, span)?)))
                    .collect::<Result<_>>()?,
            ))),
            Value::Line(_) => Err(err(
                "E0220",
                "this delay line already belongs to another `state`",
                span,
            )
            .help("call `delayline(...)` here to make a new one")),
            other => Err(err(
                "E0220",
                format!(
                    "a `state` holds either numbers or delay lines, and this one also holds {}",
                    other.type_name()
                ),
                span,
            )
            .help("declare the numbers in a `state` of their own")),
        }
    }

    fn line_method(
        &mut self,
        target: Value,
        method: &Ident,
        args: &[Arg],
        span: Span,
    ) -> Result<Value> {
        let line = match target {
            Value::Line(line) => line,
            Value::LineSpec(_) => {
                return Err(err(
                    "E0905",
                    "a delay line needs a `state` before it can be read or written",
                    span,
                )
                .help("write `state echo = delayline(1s)`, then `echo.read(...)`"));
            }
            other => {
                return Err(err(
                    "E0904",
                    format!("{} has no method `.{}()`", other.type_name(), method.name),
                    method.span,
                ));
            }
        };
        let (param, interpolation) = match method.name.as_str() {
            "read" => ("time", Some(Interpolation::Linear)),
            "read_cubic" => ("time", Some(Interpolation::Cubic)),
            "write" => ("x", None),
            _ => {
                return Err(err(
                    "E0904",
                    format!("a delay line has no method `.{}()`", method.name),
                    method.span,
                )
                .help("delay lines have `.read(time)`, `.read_cubic(time)` and `.write(x)`"));
            }
        };
        let mut values = Vec::with_capacity(args.len());
        for arg in args {
            values.push(ArgValue {
                name: arg.name.clone(),
                value: self.eval(&arg.value)?,
                span: arg.value.span,
            });
        }
        let what = format!("`.{}`", method.name);
        let mut bound = self.bind_args(&what, &[(param.to_string(), true)], values, span)?;
        let arg = bound[0].take().expect("required");
        let num = match arg.value {
            Value::Num(num) => num,
            other => {
                return Err(err(
                    "E0202",
                    format!("{what} takes one number, found {}", other.type_name()),
                    arg.span,
                )
                .help("use one delay line per channel"));
            }
        };
        match interpolation {
            Some(interpolation) => {
                if num.ty != Scalar::Float(TIME) {
                    return Err(self.unit_error(
                        TIME,
                        num.ty.dim().unwrap_or(PLAIN),
                        arg.span,
                        &what,
                    ));
                }
                let rate = self.runtime(span, &what)?.input(Input::SampleRate);
                let samples = self.bin(BinOp::Mul, num.repr, rate);
                let repr = self.b().read_line(line, samples, interpolation);
                Ok(Value::Num(Num {
                    ty: Scalar::FLOAT,
                    repr,
                }))
            }
            None => {
                if num.ty != Scalar::FLOAT {
                    return Err(err(
                        "E0202",
                        format!("{what} takes a plain float, found {}", num.ty.name()),
                        arg.span,
                    ));
                }
                let previous = self.b().written(line);
                let alive = self.alive;
                let value = self.sel(alive, num.repr, previous);
                self.b().write_line(line, value);
                Ok(Value::Unit)
            }
        }
    }

    fn state_path(&self, name: &str) -> String {
        let mut parts = self.path.clone();
        parts.push(name.to_string());
        parts.join("/")
    }

    pub fn declare_state(
        &mut self,
        name: &Ident,
        ty: Option<&TypeExpr>,
        value: &Expr,
    ) -> Result<()> {
        if self.builder.is_none() {
            return Err(
                err("E0220", "`state` needs a voice or process body", name.span)
                    .help("functions with state can only run inside a plugin"),
            );
        }
        let mut init = self.eval(value)?;
        if init.holds_lines() {
            if let Some(ty) = ty {
                return Err(err(
                    "E0220",
                    "a delay line's type comes from `delayline`",
                    ty.span(),
                )
                .help(format!("write `state {} = ...` without a type", name.name)));
            }
            let lines = self.allocate_lines(&init, value.span)?;
            self.bind(&name.name, Binding::Let(lines));
            return Ok(());
        }
        if let Some(ty) = ty {
            init = self.conform(init, ty, value.span)?;
        }
        let mut nums = Vec::new();
        if !init.flatten(&mut nums) || matches!(init, Value::Unit) {
            return Err(err(
                "E0220",
                format!("state cannot hold {}", init.type_name()),
                value.span,
            ));
        }
        for num in &nums {
            if self.b().rate(num.repr) > vibe_ir::Rate::Control {
                return Err(err("E0221", "a state initializer cannot depend on audio-rate values", value.span)
                    .help("start from a constant or a parameter, then assign the audio value on the next line"));
            }
        }
        let path = self.state_path(&name.name);
        let count = nums.len();
        let slots: Vec<u32> = nums
            .iter()
            .enumerate()
            .map(|(i, num)| {
                let slot_name = if count == 1 {
                    path.clone()
                } else {
                    format!("{path}[{i}]")
                };
                self.b().new_state(slot_name, num.repr)
            })
            .collect();
        self.bind(
            &name.name,
            Binding::State(StateVar {
                template: init,
                slots,
            }),
        );
        Ok(())
    }

    fn assign(&mut self, target: &Expr, op: AssignOp, value: &Expr, span: Span) -> Result<()> {
        let rhs = self.eval(value)?;
        let (name, index) = match &target.kind {
            ExprKind::Name(name) => (name.clone(), None),
            ExprKind::Index(base, index) => match &base.kind {
                ExprKind::Name(name) => (name.clone(), Some(index.as_ref())),
                _ => {
                    return Err(err(
                        "E0222",
                        "only a named array can be assigned by index",
                        target.span,
                    ));
                }
            },
            _ => {
                return Err(err(
                    "E0222",
                    "only a `var` or `state` name can be assigned",
                    target.span,
                )
                .help("assign the whole value, as in `x = (lp: a, hp: b)`"));
            }
        };
        let binding = match self.find_binding(&name) {
            Some(binding) => binding,
            None => {
                self.lookup(&name, target.span)?;
                return Err(
                    err("E0222", format!("`{name}` cannot be assigned"), target.span)
                        .help("only `var` and `state` names can change"),
                );
            }
        };
        let old = match &binding {
            Binding::Var(value) => value.clone(),
            Binding::State(state) => self.read_state(state),
            Binding::Let(_) => {
                return Err(err(
                    "E0222",
                    format!("`{name}` was declared with `let` and cannot change"),
                    target.span,
                )
                .help(format!(
                    "declare it with `var {name} = ...` or `state {name} = ...`"
                )));
            }
        };
        let new = match index {
            None => self.combine(op, old.clone(), rhs, target.span, value.span)?,
            Some(index_expr) => {
                let Value::Array(items) = &old else {
                    return Err(err(
                        "E0202",
                        format!("`{name}` is {}, not an array", old.type_name()),
                        target.span,
                    ));
                };
                let position = self.eval(index_expr)?;
                let Value::Num(Num {
                    ty: Scalar::Int,
                    repr,
                }) = position
                else {
                    return Err(err("E0202", "an index must be an int", index_expr.span));
                };
                let len = items.len();
                let wrapped = match repr {
                    Repr::Const(at) => {
                        if at < 0.0 || at as usize >= len {
                            return Err(err(
                                "E0216",
                                format!("index {at} is outside this array of {len}"),
                                index_expr.span,
                            ));
                        }
                        repr
                    }
                    _ => self.bin(BinOp::FloorMod, repr, Repr::Const(len as f64)),
                };
                let mut updated = Vec::with_capacity(len);
                for (at, item) in items.iter().enumerate() {
                    let replaced =
                        self.combine(op, item.clone(), rhs.clone(), target.span, value.span)?;
                    let hit = self.bin(BinOp::Eq, wrapped, Repr::Const(at as f64));
                    updated.push(self.merge(hit, &replaced, item, span)?);
                }
                Value::Array(Rc::new(updated))
            }
        };
        let alive = self.alive;
        let merged = self.merge(alive, &new, &old, span)?;
        match binding {
            Binding::Var(_) => self.replace_binding(&name, Binding::Var(merged)),
            Binding::State(state) => self.write_state(&state, &merged),
            Binding::Let(_) => {}
        }
        Ok(())
    }

    fn combine(
        &mut self,
        op: AssignOp,
        old: Value,
        rhs: Value,
        target_span: Span,
        value_span: Span,
    ) -> Result<Value> {
        let new = match op {
            AssignOp::Set => rhs,
            AssignOp::Add => {
                self.binary(BinaryOp::Add, old.clone(), rhs, target_span, value_span)?
            }
            AssignOp::Sub => {
                self.binary(BinaryOp::Sub, old.clone(), rhs, target_span, value_span)?
            }
            AssignOp::Mul => {
                self.binary(BinaryOp::Mul, old.clone(), rhs, target_span, value_span)?
            }
            AssignOp::Div => {
                self.binary(BinaryOp::Div, old.clone(), rhs, target_span, value_span)?
            }
        };
        let new = coerce_to(&old, new);
        if !new.same_shape(&old) {
            return Err(err(
                "E0202",
                format!(
                    "cannot assign {} to a {} variable",
                    new.type_name(),
                    old.type_name()
                ),
                value_span,
            ));
        }
        Ok(new)
    }

    fn do_return(&mut self, value: Option<&Expr>, span: Span) -> Result<()> {
        if self.frames.is_empty() {
            return Err(err(
                "E0223",
                "`return` belongs in a function or a plugin body",
                span,
            ));
        }
        let mut result = match value {
            Some(expr) => self.eval(expr)?,
            None => Value::Unit,
        };
        self.record_return(&mut result, span)?;
        self.alive = Repr::Const(0.0);
        Ok(())
    }

    fn record_return(&mut self, result: &mut Value, span: Span) -> Result<()> {
        let ret_ty = self.frames.last().and_then(|frame| frame.ret_ty.clone());
        if let Some(ty) = ret_ty {
            *result = self.conform(result.clone(), &ty, span)?;
        }
        let alive = self.alive;
        let previous = self.frames.last_mut().and_then(|frame| frame.ret.take());
        let merged = match previous {
            None => result.clone(),
            Some(old) => {
                let (new, old) = coerce_pair(result, &old);
                if !new.same_shape(&old) {
                    return Err(err(
                        "E0217",
                        format!(
                            "this returns {}, but an earlier return gives {}",
                            new.type_name(),
                            old.type_name()
                        ),
                        span,
                    ));
                }
                self.merge(alive, &new, &old, span)?
            }
        };
        let returned = self.returned();
        let now = self.bin(BinOp::Or, returned, alive);
        let frame = self.frames.last_mut().expect("checked above");
        frame.ret = Some(merged);
        frame.returned = now;
        Ok(())
    }

    pub fn run_body(
        &mut self,
        name: &str,
        body: &Block,
        ret_ty: Option<&TypeExpr>,
        end: Span,
    ) -> Result<Value> {
        self.frames.push(Frame {
            name: name.to_string(),
            ret: None,
            ret_ty: ret_ty.cloned(),
            returned: Repr::Const(0.0),
        });
        let result = self.run_frame(body, ret_ty, end);
        self.frames.pop();
        result
    }

    fn run_frame(&mut self, body: &Block, ret_ty: Option<&TypeExpr>, end: Span) -> Result<Value> {
        let mut tail = self.exec_block(body)?;
        let tail_value = !matches!(tail, Value::Unit);
        if tail_value && !self.dead() {
            self.record_return(&mut tail, body.tail.as_ref().map(|t| t.span).unwrap_or(end))?;
            self.alive = Repr::Const(0.0);
        }
        let frame = self.frames.last_mut().expect("pushed by run_body");
        match frame.ret.take() {
            None => match ret_ty {
                Some(ty) => Err(err("E0224", "this body never returns a value", end).help(
                    format!("end it with `return` and a value of type {}", type_text(ty)),
                )),
                None => Ok(Value::Unit),
            },
            Some(value) => {
                if !self.dead() && !definitely_returns(body) {
                    return Err(err(
                        "E0224",
                        "not every path through this body returns a value",
                        end,
                    )
                    .help("add a `return` at the end"));
                }
                Ok(value)
            }
        }
    }

    fn call(&mut self, callee: &Expr, args: &[Arg], span: Span) -> Result<Value> {
        if let ExprKind::Field(base, method) = &callee.kind {
            let target = self.eval(base)?;
            return self.line_method(target, method, args, span);
        }
        let target = self.eval(callee)?;
        let Value::Func(callable) = target else {
            return Err(err(
                "E0202",
                format!("{} is not a function", target.type_name()),
                callee.span,
            ));
        };
        let mut values = Vec::with_capacity(args.len());
        for arg in args {
            values.push(ArgValue {
                name: arg.name.clone(),
                value: self.eval(&arg.value)?,
                span: arg.value.span,
            });
        }
        match callable {
            Callable::Fn(name) => {
                let decl = self.g.fns.get(&*name).cloned().expect("resolved by lookup");
                self.call_fn(decl, values, span)
            }
            Callable::Builtin(builtin) => self.call_builtin(builtin, values, span),
            Callable::Lambda(lambda) => {
                if values.len() != 1 || values[0].name.is_some() {
                    return Err(err("E0204", "a lambda takes exactly one argument", span));
                }
                let saved = std::mem::replace(&mut self.scopes, lambda.scopes.clone());
                self.scopes.push(vec![(
                    lambda.param.clone(),
                    Binding::Let(values.remove(0).value),
                )]);
                let result = self.eval(&lambda.body);
                self.scopes = saved;
                result
            }
        }
    }

    fn bind_args(
        &self,
        what: &str,
        params: &[(String, bool)],
        args: Vec<ArgValue>,
        span: Span,
    ) -> Result<Vec<Option<ArgValue>>> {
        let mut bound: Vec<Option<ArgValue>> = params.iter().map(|_| None).collect();
        let mut position = 0;
        let mut seen_named = false;
        for arg in args {
            let slot = match &arg.name {
                Some(name) => {
                    seen_named = true;
                    match params.iter().position(|(param, _)| *param == name.name) {
                        Some(slot) => slot,
                        None => {
                            let mut diagnostic = err(
                                "E0204",
                                format!("{what} has no parameter `{}`", name.name),
                                name.span,
                            );
                            if let Some(near) =
                                closest(&name.name, params.iter().map(|(p, _)| p.as_str()))
                            {
                                diagnostic = diagnostic.help(format!("did you mean `{near}`?"));
                            }
                            return Err(diagnostic);
                        }
                    }
                }
                None => {
                    if seen_named {
                        return Err(err(
                            "E0204",
                            "positional arguments must come before named ones",
                            arg.span,
                        ));
                    }
                    if position >= params.len() {
                        return Err(err(
                            "E0204",
                            format!(
                                "{what} takes {} argument{}",
                                params.len(),
                                if params.len() == 1 { "" } else { "s" }
                            ),
                            arg.span,
                        )
                        .label("extra argument"));
                    }
                    position += 1;
                    position - 1
                }
            };
            if bound[slot].is_some() {
                return Err(err(
                    "E0204",
                    format!("`{}` is given twice", params[slot].0),
                    arg.span,
                ));
            }
            bound[slot] = Some(arg);
        }
        for (slot, (param, required)) in params.iter().enumerate() {
            if *required && bound[slot].is_none() {
                return Err(err(
                    "E0204",
                    format!("{what} is missing the argument `{param}`"),
                    span,
                )
                .help(format!("pass it as `{param}: ...`")));
            }
        }
        Ok(bound)
    }

    pub fn call_fn(&mut self, decl: Rc<FnDecl>, args: Vec<ArgValue>, span: Span) -> Result<Value> {
        let name = decl.name.name.clone();
        if self.frames.iter().any(|frame| frame.name == name) {
            return Err(err(
                "E0206",
                format!("`{name}` calls itself, and recursion is not allowed"),
                span,
            )
            .help("use a `for` loop with a constant bound"));
        }
        self.g.called.borrow_mut().insert(name.clone());
        let params: Vec<(String, bool)> = decl
            .params
            .iter()
            .map(|param| (param.name.name.clone(), param.default.is_none()))
            .collect();
        let bound = self.bind_args(&format!("`{name}`"), &params, args, span)?;
        let lift = decl.params.iter().zip(&bound).any(|(param, arg)| {
            matches!(
                arg,
                Some(ArgValue {
                    value: Value::Stereo(..),
                    ..
                })
            ) && param.ty.as_ref().is_some_and(is_scalar_float_type)
        });
        if lift {
            let channel = |bound: &Vec<Option<ArgValue>>, right: bool| -> Vec<Option<ArgValue>> {
                bound
                    .iter()
                    .map(|arg| {
                        arg.as_ref().map(|arg| ArgValue {
                            name: arg.name.clone(),
                            value: match &arg.value {
                                Value::Stereo(l, r) => Value::Num(if right { *r } else { *l }),
                                other => other.clone(),
                            },
                            span: arg.span,
                        })
                    })
                    .collect()
            };
            let left_args = channel(&bound, false);
            let right_args = channel(&bound, true);
            let left = self.invoke(&decl, left_args, span)?;
            let right = self.invoke(&decl, right_args, span)?;
            return zip_channels(left, right).ok_or_else(|| {
                err(
                    "E0225",
                    format!("`{name}` returns Stereo, so it cannot run once per channel"),
                    span,
                )
                .help("pass a float, or mix the input to mono first")
            });
        }
        self.invoke(&decl, bound, span)
    }

    fn invoke(&mut self, decl: &FnDecl, bound: Vec<Option<ArgValue>>, span: Span) -> Result<Value> {
        let name = decl.name.name.clone();
        let result = self.invoke_inner(decl, bound);
        result.map_err(|mut diagnostic| {
            if diagnostic.span.file == self.g.prelude_file && span.file != self.g.prelude_file {
                if diagnostic.code != "E0301" {
                    diagnostic.message = format!("in `{name}`: {}", diagnostic.message);
                }
                diagnostic.span = span;
                diagnostic.label = format!("in this call to `{name}`");
            }
            diagnostic
        })
    }

    fn invoke_inner(&mut self, decl: &FnDecl, bound: Vec<Option<ArgValue>>) -> Result<Value> {
        let name = decl.name.name.clone();
        let saved_scopes = std::mem::replace(&mut self.scopes, vec![Vec::new()]);
        let saved_alive = self.alive;
        let base = self.path.join("/");
        let counter = self
            .path_counts
            .entry(format!("{base}/{name}"))
            .or_insert(0);
        *counter += 1;
        self.path.push(format!("{name}#{counter}"));
        let result = (|| -> Result<Value> {
            for (param, arg) in decl.params.iter().zip(bound) {
                let (value, arg_span) = match arg {
                    Some(arg) => (arg.value, arg.span),
                    None => {
                        let default = param
                            .default
                            .as_ref()
                            .expect("required parameters are bound");
                        (self.eval(default)?, default.span)
                    }
                };
                let value = match &param.ty {
                    Some(ty) => self.conform(value, ty, arg_span)?,
                    None => value,
                };
                if let Some(rate) = param.rate {
                    self.check_rate(&value, rate, arg_span, &param.name.name)?;
                }
                self.bind(&param.name.name, Binding::Let(value));
            }
            for contract in decl
                .contracts
                .iter()
                .filter(|c| c.kind == ContractKind::Requires)
            {
                self.check_condition(
                    &contract.cond,
                    ConditionKind::Requires,
                    &format!("`{name}`"),
                )?;
            }
            let result = self.run_body(&name, &decl.body, decl.ret.as_ref(), decl.body.span)?;
            self.alive = saved_alive;
            let ensures: Vec<&Contract> = decl
                .contracts
                .iter()
                .filter(|c| c.kind == ContractKind::Ensures)
                .collect();
            if !ensures.is_empty() {
                self.scopes
                    .push(vec![("result".to_string(), Binding::Let(result.clone()))]);
                for contract in ensures {
                    self.check_condition(
                        &contract.cond,
                        ConditionKind::Ensures,
                        &format!("`{name}`"),
                    )?;
                    self.refine_result(&contract.cond, &result)?;
                }
                self.scopes.pop();
            }
            Ok(result)
        })();
        self.path.pop();
        self.scopes = saved_scopes;
        self.alive = saved_alive;
        result
    }

    fn check_rate(
        &mut self,
        value: &Value,
        rate: RateQualifier,
        span: Span,
        name: &str,
    ) -> Result<()> {
        let mut nums = Vec::new();
        value.flatten(&mut nums);
        let limit = match rate {
            RateQualifier::Const => vibe_ir::Rate::Const,
            RateQualifier::Control => vibe_ir::Rate::Control,
        };
        for num in nums {
            let actual = match (&self.builder, num.repr) {
                (_, Repr::Const(_)) => vibe_ir::Rate::Const,
                (Some(builder), repr) => builder.rate(repr),
                (None, _) => vibe_ir::Rate::Const,
            };
            if actual > limit {
                let wanted = if rate == RateQualifier::Const {
                    "known at compile time"
                } else {
                    "at most control rate"
                };
                return Err(err(
                    "E0205",
                    format!("`{name}` must be {wanted}, but this runs at {actual:?} rate"),
                    span,
                ));
            }
        }
        Ok(())
    }

    fn refine_result(&mut self, cond: &Condition, result: &Value) -> Result<()> {
        if self.builder.is_none() {
            return Ok(());
        }
        let ExprKind::Name(name) = &cond.expr.kind else {
            return Ok(());
        };
        if name != "result" {
            return Ok(());
        }
        let Some((lo, hi)) = &cond.range else {
            return Ok(());
        };
        let lo = self.eval(lo)?;
        let hi = self.eval(hi)?;
        let (Value::Num(lo), Value::Num(hi)) = (lo, hi) else {
            return Ok(());
        };
        let (Some(lo), Some(hi)) = (lo.as_const(), hi.as_const()) else {
            return Ok(());
        };
        let mut nums = Vec::new();
        result.flatten(&mut nums);
        for num in nums {
            self.b().refine(num.repr, Interval::new(lo, hi));
        }
        Ok(())
    }

    pub fn condition_value(&mut self, cond: &Condition) -> Result<Num> {
        let value = self.eval(&cond.expr)?;
        let value = match &cond.range {
            Some((lo, hi)) => {
                let low = self.eval(lo)?;
                let high = self.eval(hi)?;
                let above =
                    self.binary(BinaryOp::Ge, value.clone(), low, cond.expr.span, lo.span)?;
                let below = self.binary(BinaryOp::Le, value, high, cond.expr.span, hi.span)?;
                self.binary(BinaryOp::And, above, below, cond.span, cond.span)?
            }
            None => value,
        };
        match value {
            Value::Stereo(left, right) if left.ty == Scalar::Bool => Ok(Num {
                ty: Scalar::Bool,
                repr: self.bin(BinOp::And, left.repr, right.repr),
            }),
            other => self.expect_bool(other, cond.span, "a condition"),
        }
    }

    pub fn check_condition(
        &mut self,
        cond: &Condition,
        kind: ConditionKind,
        owner: &str,
    ) -> Result<()> {
        let holds = self.condition_value(cond)?;
        if self.dry_run {
            return Ok(());
        }
        let not_alive = self.un(UnOp::Not, self.alive);
        let check = self.bin(BinOp::Or, not_alive, holds.repr);
        let interval = self.interval(check);
        let site = self.site(cond.span, kind, owner);
        if interval.is_true() {
            self.g.sites.borrow_mut()[site as usize].proved += 1;
            return Ok(());
        }
        if interval.is_false() {
            self.g.sites.borrow_mut()[site as usize].failed += 1;
            let text = self
                .g
                .sources
                .get(cond.span.file)
                .slice(cond.span)
                .to_string();
            return Err(err(
                "E0301",
                format!("`{} {{ {text} }}` of {owner} never holds here", kind.word()),
                cond.span,
            )
            .label("never holds")
            .help("check the values passed in against the declared ranges"));
        }
        self.g.sites.borrow_mut()[site as usize].tested += 1;
        if self.checks
            && let Some(builder) = self.builder.as_mut()
        {
            builder.assert(check, site);
        }
        Ok(())
    }

    fn site(&mut self, span: Span, kind: ConditionKind, owner: &str) -> u32 {
        if let Some(index) = self.g.site_index.borrow().get(&(span, kind)) {
            return *index;
        }
        let mut sites = self.g.sites.borrow_mut();
        let index = sites.len() as u32;
        sites.push(Site {
            kind,
            span,
            text: self.g.sources.get(span.file).slice(span).to_string(),
            owner: owner.to_string(),
            location: self.g.sources.describe(span),
            proved: 0,
            tested: 0,
            failed: 0,
        });
        self.g.site_index.borrow_mut().insert((span, kind), index);
        index
    }

    pub fn resolve_type(&self, ty: &TypeExpr) -> Result<Ty> {
        match ty {
            TypeExpr::Named(ident) => Ok(match ident.name.as_str() {
                "float" => Ty::Scalar(Scalar::FLOAT),
                "int" => Ty::Scalar(Scalar::Int),
                "bool" => Ty::Scalar(Scalar::Bool),
                "Freq" => Ty::Scalar(Scalar::Float(FREQ)),
                "Time" => Ty::Scalar(Scalar::Float(TIME)),
                "Stereo" => Ty::Stereo,
                "Note" => Ty::Note,
                other => {
                    let known = ["float", "int", "bool", "Freq", "Time", "Stereo", "Note"];
                    let mut diagnostic =
                        err("E0226", format!("unknown type `{other}`"), ident.span);
                    if let Some(near) = closest(other, known) {
                        diagnostic = diagnostic.help(format!("did you mean `{near}`?"));
                    }
                    return Err(diagnostic);
                }
            }),
            TypeExpr::Array(element, length, _) => {
                Ok(Ty::Array(Box::new(self.resolve_type(element)?), *length))
            }
            TypeExpr::Tuple(fields, _) => {
                let mut resolved = Vec::new();
                for (name, field) in fields {
                    resolved.push((name.name.clone(), self.resolve_type(field)?));
                }
                Ok(Ty::Tuple(resolved))
            }
        }
    }

    pub fn conform(&mut self, value: Value, ty: &TypeExpr, span: Span) -> Result<Value> {
        let resolved = self.resolve_type(ty)?;
        self.conform_ty(value, &resolved, span)
    }

    pub fn conform_ty(&mut self, value: Value, ty: &Ty, span: Span) -> Result<Value> {
        let mismatch = |value: &Value| {
            err(
                "E0202",
                format!(
                    "expected {}, found {}",
                    article(&ty.name()),
                    value.type_name()
                ),
                span,
            )
        };
        match (ty, &value) {
            (Ty::Scalar(Scalar::Float(dim)), Value::Num(num)) => match num.ty {
                Scalar::Float(found) if found == *dim => Ok(value),
                Scalar::Int if *dim == PLAIN => Ok(Value::Num(Num {
                    ty: Scalar::FLOAT,
                    repr: num.repr,
                })),
                Scalar::Int | Scalar::Float(_) => {
                    Err(self.unit_error(*dim, num.ty.dim().unwrap_or(PLAIN), span, ""))
                }
                Scalar::Bool => Err(mismatch(&value)),
            },
            (Ty::Scalar(Scalar::Int), Value::Num(num)) if num.ty == Scalar::Int => Ok(value),
            (Ty::Scalar(Scalar::Int), Value::Num(num)) if matches!(num.ty, Scalar::Float(_)) => {
                Err(mismatch(&value).help("use `int(x)` to truncate toward zero"))
            }
            (Ty::Scalar(Scalar::Bool), Value::Num(num)) if num.ty == Scalar::Bool => Ok(value),
            (Ty::Stereo, Value::Stereo(left, _)) if left.ty == Scalar::FLOAT => Ok(value),
            (Ty::Stereo, Value::Num(num))
                if matches!(num.ty, Scalar::Float(PLAIN) | Scalar::Int) =>
            {
                let num = Num {
                    ty: Scalar::FLOAT,
                    repr: num.repr,
                };
                Ok(Value::Stereo(num, num))
            }
            (Ty::Note, Value::Note) => Ok(value),
            (Ty::Array(element, length), Value::Array(items)) => {
                if items.len() != *length as usize {
                    return Err(err(
                        "E0202",
                        format!("expected {} items, found {}", length, items.len()),
                        span,
                    ));
                }
                let mut converted = Vec::new();
                for item in items.iter() {
                    converted.push(self.conform_ty(item.clone(), element, span)?);
                }
                Ok(Value::Array(Rc::new(converted)))
            }
            (Ty::Tuple(fields), Value::Tuple(values)) => {
                if fields.len() != values.len()
                    || fields
                        .iter()
                        .zip(values.iter())
                        .any(|((a, _), (b, _))| a != b)
                {
                    return Err(mismatch(&value));
                }
                let mut converted = Vec::new();
                for ((name, field), (_, item)) in fields.iter().zip(values.iter()) {
                    converted.push((name.clone(), self.conform_ty(item.clone(), field, span)?));
                }
                Ok(Value::Tuple(Rc::new(converted)))
            }
            _ => Err(mismatch(&value)),
        }
    }

    fn call_builtin(&mut self, builtin: Builtin, args: Vec<ArgValue>, span: Span) -> Result<Value> {
        let params: Vec<(String, bool)> = builtin
            .params()
            .iter()
            .map(|(n, r)| (n.to_string(), *r))
            .collect();
        let what = format!("`{}`", builtin_name(builtin));
        let mut bound = self.bind_args(&what, &params, args, span)?;
        let mut take = |i: usize| bound[i].take();
        match builtin {
            Builtin::Math(op) => {
                let arg = take(0).expect("required");
                self.map_num(arg.value, arg.span, &what, |this, num| {
                    let dim = this.math_dim(op, num, arg.span, &what)?;
                    let repr = this.un(op, num.repr);
                    Ok(Num { ty: dim, repr })
                })
            }
            Builtin::Frac => {
                let arg = take(0).expect("required");
                self.map_num(arg.value, arg.span, &what, |this, num| {
                    let ty = match num.ty {
                        Scalar::Bool => {
                            return Err(err("E0202", "`frac` needs a number", arg.span));
                        }
                        Scalar::Int => Scalar::FLOAT,
                        other => other,
                    };
                    let floor = this.un(UnOp::Floor, num.repr);
                    let repr = this.bin(BinOp::Sub, num.repr, floor);
                    if let Some(builder) = this.builder.as_mut() {
                        builder.refine(repr, Interval::new(0.0, 1.0));
                    }
                    Ok(Num { ty, repr })
                })
            }
            Builtin::Int => {
                let arg = take(0).expect("required");
                self.map_num(arg.value, arg.span, &what, |this, num| match num.ty {
                    Scalar::Int => Ok(num),
                    Scalar::Float(PLAIN) => Ok(Num {
                        ty: Scalar::Int,
                        repr: this.un(UnOp::Trunc, num.repr),
                    }),
                    Scalar::Float(dim) => Err(this.unit_error(PLAIN, dim, arg.span, "`int`")),
                    Scalar::Bool => Ok(Num {
                        ty: Scalar::Int,
                        repr: num.repr,
                    }),
                })
            }
            Builtin::Float => {
                let arg = take(0).expect("required");
                self.map_num(arg.value, arg.span, &what, |_, num| match num.ty {
                    Scalar::Int | Scalar::Bool => Ok(Num {
                        ty: Scalar::FLOAT,
                        repr: num.repr,
                    }),
                    _ => Ok(num),
                })
            }
            Builtin::Hz | Builtin::Seconds => {
                let arg = take(0).expect("required");
                let dim = if builtin == Builtin::Hz { FREQ } else { TIME };
                self.map_num(arg.value, arg.span, &what, |this, num| match num.ty {
                    Scalar::Int | Scalar::Float(PLAIN) => Ok(Num {
                        ty: Scalar::Float(dim),
                        repr: num.repr,
                    }),
                    other => {
                        Err(this.unit_error(PLAIN, other.dim().unwrap_or(PLAIN), arg.span, &what))
                    }
                })
            }
            Builtin::Samples => {
                let arg = take(0).expect("required");
                let rate = self.runtime(span, "`samples`")?.input(Input::SampleRate);
                self.map_num(arg.value, arg.span, &what, |this, num| {
                    if num.ty != Scalar::Float(TIME) {
                        return Err(this.unit_error(
                            TIME,
                            num.ty.dim().unwrap_or(PLAIN),
                            arg.span,
                            &what,
                        ));
                    }
                    Ok(Num {
                        ty: Scalar::FLOAT,
                        repr: this.bin(BinOp::Mul, num.repr, rate),
                    })
                })
            }
            Builtin::Min | Builtin::Max | Builtin::Pow => {
                let a = take(0).expect("required");
                let b = take(1).expect("required");
                self.binary_builtin(builtin, a, b, &what)
            }
            Builtin::DelayLine => {
                let arg = take(0).expect("required");
                let seconds = match arg.value {
                    Value::Num(num) if num.ty == Scalar::Float(TIME) => num.as_const(),
                    _ => None,
                };
                match seconds {
                    Some(seconds) if seconds > 0.0 && seconds <= MAX_DELAY_SECONDS => {
                        Ok(Value::LineSpec(seconds))
                    }
                    _ => Err(err(
                        "E0906",
                        format!(
                            "a delay line's length must be a constant time above 0 and at most {MAX_DELAY_SECONDS}s"
                        ),
                        arg.span,
                    )
                    .help("write a length such as `delayline(50ms)`")),
                }
            }
            Builtin::Noise => {
                let repr = self.runtime(span, "`noise()`")?.noise();
                Ok(Value::Num(Num {
                    ty: Scalar::FLOAT,
                    repr,
                }))
            }
            Builtin::Stereo => {
                let left = take(0).expect("required");
                let right = take(1).expect("required");
                let l = self.conform_ty(left.value, &Ty::Scalar(Scalar::FLOAT), left.span)?;
                let r = self.conform_ty(right.value, &Ty::Scalar(Scalar::FLOAT), right.span)?;
                match (l, r) {
                    (Value::Num(l), Value::Num(r)) => Ok(Value::Stereo(l, r)),
                    _ => unreachable!(),
                }
            }
            Builtin::Render => {
                self.test_render(take(0), take(1), take(2), take(3), take(4), take(5), span)
            }
            Builtin::Note => {
                let pitch = take(0).expect("required");
                let at = take(1).expect("required");
                let length = take(2).expect("required");
                let pitch_value = match pitch.value {
                    Value::Num(Num {
                        ty: Scalar::Int | Scalar::Float(PLAIN),
                        repr: Repr::Const(p),
                    }) => p,
                    other => {
                        return Err(err(
                            "E0202",
                            format!("a note pitch is a MIDI number, found {}", other.type_name()),
                            pitch.span,
                        ));
                    }
                };
                if !(0.0..=127.0).contains(&pitch_value) {
                    return Err(err(
                        "E0227",
                        "a note pitch must be between 0 and 127",
                        pitch.span,
                    ));
                }
                let at = self.const_float(&at.value, TIME, at.span, "`at`")?;
                let length = self.const_float(&length.value, TIME, length.span, "`length`")?;
                let velocity = match take(3) {
                    Some(v) => self.const_float(&v.value, PLAIN, v.span, "`velocity`")?,
                    None => 0.8,
                };
                Ok(Value::NoteSpec(NoteSpec {
                    pitch: pitch_value,
                    at,
                    length,
                    velocity,
                }))
            }
            Builtin::Impulse => Ok(Value::Input(Rc::new(InputSpec::Impulse))),
            Builtin::TestSine => {
                let freq = take(0).expect("required");
                let hz = self.const_float(&freq.value, FREQ, freq.span, "`sine`")?;
                Ok(Value::Input(Rc::new(InputSpec::Sine(hz))))
            }
            Builtin::TestNoise => {
                let seed = match take(0) {
                    Some(seed) => self.const_int(&seed.value, seed.span, "`seed`")? as u64,
                    None => 1,
                };
                Ok(Value::Input(Rc::new(InputSpec::Noise(seed))))
            }
            Builtin::Sweep => {
                let from = take(0).expect("required");
                let to = take(1).expect("required");
                let from = self.const_float(&from.value, FREQ, from.span, "`from`")?;
                let to = self.const_float(&to.value, FREQ, to.span, "`to`")?;
                Ok(Value::Input(Rc::new(InputSpec::Sweep { from, to })))
            }
            Builtin::Peak | Builtin::Rms | Builtin::Dc | Builtin::Pitch => {
                let signal = take(0).expect("required");
                let Value::Signal(signal_value) = &signal.value else {
                    return Err(err(
                        "E0202",
                        format!(
                            "expected a Signal from `render`, found {}",
                            signal.value.type_name()
                        ),
                        signal.span,
                    ));
                };
                let from = match take(1) {
                    Some(v) => Some(self.const_float(&v.value, TIME, v.span, "`from`")?),
                    None => None,
                };
                let to = match take(2) {
                    Some(v) => Some(self.const_float(&v.value, TIME, v.span, "`to`")?),
                    None => None,
                };
                let (value, dim) = match builtin {
                    Builtin::Peak => (signal_value.peak(from, to), PLAIN),
                    Builtin::Rms => (signal_value.rms(from, to), PLAIN),
                    Builtin::Dc => (signal_value.dc(from, to), PLAIN),
                    _ => (signal_value.pitch(from, to).unwrap_or(f64::NAN), FREQ),
                };
                Ok(Value::Num(Num::constant(Scalar::Float(dim), value)))
            }
        }
    }

    fn math_dim(&self, op: UnOp, num: Num, span: Span, what: &str) -> Result<Scalar> {
        match num.ty {
            Scalar::Bool => Err(err(
                "E0202",
                format!("{what} needs a number, found bool"),
                span,
            )),
            Scalar::Int if matches!(op, UnOp::Abs | UnOp::Floor) => Ok(Scalar::Int),
            Scalar::Int => Ok(Scalar::FLOAT),
            Scalar::Float(dim) => match op {
                UnOp::Abs | UnOp::Floor => Ok(Scalar::Float(dim)),
                UnOp::Sqrt if dim % 2 == 0 => Ok(Scalar::Float(dim / 2)),
                _ if dim == PLAIN => Ok(Scalar::FLOAT),
                _ => Err(self.unit_error(PLAIN, dim, span, what)),
            },
        }
    }

    fn binary_builtin(
        &mut self,
        builtin: Builtin,
        a: ArgValue,
        b: ArgValue,
        what: &str,
    ) -> Result<Value> {
        let pairs: Vec<(Num, Num)> = match (&a.value, &b.value) {
            (Value::Num(x), Value::Num(y)) => vec![(*x, *y)],
            (Value::Stereo(xl, xr), Value::Num(y)) => vec![(*xl, *y), (*xr, *y)],
            (Value::Num(x), Value::Stereo(yl, yr)) => vec![(*x, *yl), (*x, *yr)],
            (Value::Stereo(xl, xr), Value::Stereo(yl, yr)) => vec![(*xl, *yl), (*xr, *yr)],
            (x, y) => {
                return Err(err(
                    "E0202",
                    format!(
                        "{what} needs numbers, found {} and {}",
                        x.type_name(),
                        y.type_name()
                    ),
                    a.span.to(b.span),
                ));
            }
        };
        let mut results = Vec::new();
        for (x, y) in pairs {
            if x.ty == Scalar::Bool || y.ty == Scalar::Bool {
                return Err(err(
                    "E0202",
                    format!("{what} needs numbers, found bool"),
                    a.span.to(b.span),
                ));
            }
            let result = match builtin {
                Builtin::Pow => {
                    if x.ty.dim() != Some(PLAIN) {
                        return Err(self.unit_error(
                            PLAIN,
                            x.ty.dim().unwrap_or(PLAIN),
                            a.span,
                            what,
                        ));
                    }
                    if y.ty.dim() != Some(PLAIN) {
                        return Err(self.unit_error(
                            PLAIN,
                            y.ty.dim().unwrap_or(PLAIN),
                            b.span,
                            what,
                        ));
                    }
                    Num {
                        ty: Scalar::FLOAT,
                        repr: self.bin(BinOp::Pow, x.repr, y.repr),
                    }
                }
                _ => {
                    let op = if builtin == Builtin::Min {
                        BinOp::Min
                    } else {
                        BinOp::Max
                    };
                    let ty = if x.ty == Scalar::Int && y.ty == Scalar::Int {
                        Scalar::Int
                    } else {
                        let (dx, dy) = (x.ty.dim().unwrap_or(PLAIN), y.ty.dim().unwrap_or(PLAIN));
                        if dx != dy {
                            return Err(self.unit_error(dx, dy, b.span, what));
                        }
                        Scalar::Float(dx)
                    };
                    Num {
                        ty,
                        repr: self.bin(op, x.repr, y.repr),
                    }
                }
            };
            results.push(result);
        }
        Ok(match results.as_slice() {
            [single] => Value::Num(*single),
            [left, right] => Value::Stereo(*left, *right),
            _ => unreachable!(),
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn test_render(
        &mut self,
        plugin: Option<ArgValue>,
        input: Option<ArgValue>,
        notes: Option<ArgValue>,
        params: Option<ArgValue>,
        length: Option<ArgValue>,
        rate: Option<ArgValue>,
        span: Span,
    ) -> Result<Value> {
        let plugin = plugin.expect("required");
        let Value::Plugin(_) = plugin.value else {
            return Err(err(
                "E0202",
                format!(
                    "`render` needs the plugin's name, found {}",
                    plugin.value.type_name()
                ),
                plugin.span,
            ));
        };
        let decl = self
            .g
            .plugin
            .clone()
            .expect("a plugin value implies a plugin");
        let length = length.expect("required");
        let seconds = self.const_float(&length.value, TIME, length.span, "`length`")?;
        if !(0.0..=600.0).contains(&seconds) {
            return Err(err(
                "E0228",
                "a test render must be between 0 and 600 seconds",
                length.span,
            ));
        }
        let rate = match rate {
            Some(rate) => self.const_float(&rate.value, FREQ, rate.span, "`rate`")?,
            None => 48000.0,
        };
        let input = match input {
            Some(arg) => match arg.value {
                Value::Input(spec) => Some((*spec).clone()),
                other => {
                    return Err(err(
                        "E0202",
                        format!(
                            "`input` must be a test input such as `sine(1kHz)`, found {}",
                            other.type_name()
                        ),
                        arg.span,
                    ));
                }
            },
            None => None,
        };
        let mut note_specs = Vec::new();
        if let Some(arg) = notes {
            match &arg.value {
                Value::Array(items) => {
                    for item in items.iter() {
                        match item {
                            Value::NoteSpec(spec) => note_specs.push(*spec),
                            other => {
                                return Err(err(
                                    "E0202",
                                    format!(
                                        "`notes` must hold `note(...)` values, found {}",
                                        other.type_name()
                                    ),
                                    arg.span,
                                ));
                            }
                        }
                    }
                }
                other => {
                    return Err(err(
                        "E0202",
                        format!("`notes` must be a list, found {}", other.type_name()),
                        arg.span,
                    ));
                }
            }
        }
        match decl.kind {
            PluginKindAst::Instrument if input.is_some() => {
                return Err(err(
                    "E0229",
                    "an instrument takes `notes:`, not `input:`",
                    span,
                ));
            }
            PluginKindAst::Effect if !note_specs.is_empty() => {
                return Err(err("E0229", "an effect takes `input:`, not `notes:`", span));
            }
            _ => {}
        }
        let mut param_values = Vec::new();
        if let Some(arg) = params {
            let Value::Tuple(fields) = &arg.value else {
                return Err(err(
                    "E0202",
                    "`params` must be a named tuple, as in `(cutoff: 200Hz)`",
                    arg.span,
                ));
            };
            let specs = self
                .g
                .params
                .borrow()
                .clone()
                .expect("parameters are lowered before tests run");
            for (name, value) in fields.iter() {
                let Some(index) = specs.iter().position(|spec| &spec.name == name) else {
                    let mut diagnostic = err(
                        "E0230",
                        format!("{} has no parameter `{name}`", decl.name.name),
                        arg.span,
                    );
                    if let Some(near) = closest(name, specs.iter().map(|spec| spec.name.as_str())) {
                        diagnostic = diagnostic.help(format!("did you mean `{near}`?"));
                    }
                    return Err(diagnostic);
                };
                let code = self.param_code_value(&specs[index], value, arg.span)?;
                param_values.push((index, code));
            }
        }
        let request = RenderRequest {
            params: param_values,
            notes: note_specs,
            input,
            seconds,
            rate,
        };
        let Some(host) = self.host.as_mut() else {
            return Err(err("E0231", "`render` runs only under `vibe test`", span));
        };
        let output = host
            .render(&request)
            .map_err(|message| err("E0232", format!("render failed: {message}"), span))?;
        for failure in &output.failures {
            self.test_failures.push(format!(
                "during render at {:.4}s: {}",
                failure.time, failure.message
            ));
        }
        Ok(Value::Signal(Rc::new(output.signal)))
    }

    pub fn param_code_value(&mut self, spec: &ParamSpec, value: &Value, span: Span) -> Result<f64> {
        let code = match (&spec.kind, value) {
            (ParamKind::Labels(labels), Value::Str(label)) => {
                match labels.iter().position(|l| l.as_str() == &**label) {
                    Some(index) => index as f64,
                    None => {
                        return Err(err(
                            "E0214",
                            format!("`{label}` is not a choice of `{}`", spec.name),
                            span,
                        )
                        .help(format!("the choices are {}", quoted(labels))));
                    }
                }
            }
            (ParamKind::Bool, Value::Num(num)) if num.ty == Scalar::Bool => {
                num.as_const().unwrap_or(0.0)
            }
            (ParamKind::Int, Value::Num(_)) => {
                self.const_int(value, span, &format!("`{}`", spec.name))? as f64
            }
            (ParamKind::Float(dim) | ParamKind::NumberChoices(dim), Value::Num(_)) => {
                self.const_float(value, *dim, span, &format!("`{}`", spec.name))?
            }
            (_, other) => {
                return Err(err(
                    "E0202",
                    format!("`{}` cannot take {}", spec.name, other.type_name()),
                    span,
                ));
            }
        };
        let clamped = spec.ir.clamp(code);
        if (clamped - code).abs() > 1e-9 * code.abs().max(1.0) {
            return Err(err(
                "E0233",
                format!(
                    "{} is outside the range of `{}`",
                    spec.ir.format(code),
                    spec.name
                ),
                span,
            ));
        }
        Ok(clamped)
    }

    fn test_assert(&mut self, cond: &Condition, span: Span) -> Result<()> {
        let describe = |this: &mut Self, value: &Value| this.describe_value(value);
        let (holds, detail) = match (&cond.range, &cond.expr.kind) {
            (Some((lo, hi)), _) => {
                let value = self.eval(&cond.expr)?;
                let low = self.eval(lo)?;
                let high = self.eval(hi)?;
                let above = self.binary(
                    BinaryOp::Ge,
                    value.clone(),
                    low.clone(),
                    cond.expr.span,
                    lo.span,
                )?;
                let below = self.binary(
                    BinaryOp::Le,
                    value.clone(),
                    high.clone(),
                    cond.expr.span,
                    hi.span,
                )?;
                let both = self.binary(BinaryOp::And, above, below, span, span)?;
                let detail = format!(
                    "value {}, expected {} to {}",
                    describe(self, &value),
                    describe(self, &low),
                    describe(self, &high)
                );
                (both, detail)
            }
            (None, ExprKind::Binary(op, left, right))
                if matches!(
                    op,
                    BinaryOp::Lt
                        | BinaryOp::Le
                        | BinaryOp::Gt
                        | BinaryOp::Ge
                        | BinaryOp::Eq
                        | BinaryOp::Ne
                ) =>
            {
                let a = self.eval(left)?;
                let b = self.eval(right)?;
                let result = self.binary(*op, a.clone(), b.clone(), left.span, right.span)?;
                let detail = format!("left {}, right {}", describe(self, &a), describe(self, &b));
                (result, detail)
            }
            _ => (self.eval(&cond.expr)?, String::new()),
        };
        let holds = self.expect_bool(holds, cond.span, "an assert")?;
        match holds.repr {
            Repr::Const(value) if value != 0.0 => Ok(()),
            _ => {
                let text = self
                    .g
                    .sources
                    .get(cond.span.file)
                    .slice(cond.span)
                    .to_string();
                let location = self.g.sources.describe(cond.span);
                let mut message = format!("assert {text} failed at {location}");
                if !detail.is_empty() {
                    message.push_str(&format!(": {detail}"));
                }
                self.test_failures.push(message);
                Ok(())
            }
        }
    }

    fn describe_value(&mut self, value: &Value) -> String {
        match value {
            Value::Num(num) => match num.as_const() {
                Some(v) if v.is_nan() => "none".into(),
                Some(v) => match num.ty {
                    Scalar::Float(FREQ) => format!("{v:.2} Hz"),
                    Scalar::Float(TIME) => format!("{v:.4} s"),
                    Scalar::Float(PLAIN) if v > 0.0 => {
                        format!("{v:.6} ({:.1} dB)", 20.0 * v.log10())
                    }
                    Scalar::Bool => (v != 0.0).to_string(),
                    _ => format!("{v}"),
                },
                None => "a run-time value".into(),
            },
            other => other.type_name(),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Ty {
    Scalar(Scalar),
    Stereo,
    Note,
    Array(Box<Ty>, u32),
    Tuple(Vec<(String, Ty)>),
}

impl Ty {
    pub fn name(&self) -> String {
        match self {
            Ty::Scalar(scalar) => scalar.name(),
            Ty::Stereo => "Stereo".into(),
            Ty::Note => "Note".into(),
            Ty::Array(element, length) => format!("[{}; {length}]", element.name()),
            Ty::Tuple(fields) => {
                let inner: Vec<String> = fields
                    .iter()
                    .map(|(n, t)| format!("{n}: {}", t.name()))
                    .collect();
                format!("({})", inner.join(", "))
            }
        }
    }
}

fn is_scalar_float_type(ty: &TypeExpr) -> bool {
    matches!(ty, TypeExpr::Named(ident) if matches!(ident.name.as_str(), "float" | "Freq" | "Time"))
}

fn type_text(ty: &TypeExpr) -> String {
    match ty {
        TypeExpr::Named(ident) => ident.name.clone(),
        TypeExpr::Array(element, length, _) => format!("[{}; {length}]", type_text(element)),
        TypeExpr::Tuple(fields, _) => {
            let inner: Vec<String> = fields
                .iter()
                .map(|(n, t)| format!("{}: {}", n.name, type_text(t)))
                .collect();
            format!("({})", inner.join(", "))
        }
    }
}

pub fn article(noun: &str) -> String {
    let first = noun.chars().next().unwrap_or('x').to_ascii_lowercase();
    if noun.starts_with('[') || noun.starts_with('(') || noun.starts_with("Stereo of") {
        return noun.to_string();
    }
    if "aeiou".contains(first) {
        format!("an {noun}")
    } else {
        format!("a {noun}")
    }
}

fn quoted(labels: &[String]) -> String {
    labels
        .iter()
        .map(|l| format!("\"{l}\""))
        .collect::<Vec<_>>()
        .join(", ")
}

fn builtin_name(builtin: Builtin) -> String {
    Builtin::RUNTIME_NAMES
        .iter()
        .chain(Builtin::TEST_NAMES.iter())
        .find(|name| {
            Builtin::runtime(name) == Some(builtin) || Builtin::test(name) == Some(builtin)
        })
        .map(|name| name.to_string())
        .unwrap_or_else(|| format!("{builtin:?}").to_lowercase())
}

fn coerce_to(template: &Value, value: Value) -> Value {
    match (template, &value) {
        (Value::Num(t), Value::Num(v)) if t.ty == Scalar::FLOAT && v.ty == Scalar::Int => {
            Value::Num(Num {
                ty: Scalar::FLOAT,
                repr: v.repr,
            })
        }
        _ => value,
    }
}

fn coerce_pair(a: &Value, b: &Value) -> (Value, Value) {
    (coerce_to(b, a.clone()), coerce_to(a, b.clone()))
}

fn zip_channels(left: Value, right: Value) -> Option<Value> {
    match (left, right) {
        (Value::Unit, Value::Unit) => Some(Value::Unit),
        (Value::Num(l), Value::Num(r)) if l.ty == r.ty => Some(Value::Stereo(l, r)),
        (Value::Tuple(l), Value::Tuple(r)) if l.len() == r.len() => {
            let mut fields = Vec::new();
            for ((name, a), (_, b)) in l.iter().zip(r.iter()) {
                fields.push((name.clone(), zip_channels(a.clone(), b.clone())?));
            }
            Some(Value::Tuple(Rc::new(fields)))
        }
        _ => None,
    }
}

pub fn definitely_returns(block: &Block) -> bool {
    block.stmts.iter().any(stmt_returns) || block.tail.as_deref().is_some_and(expr_returns)
}

fn stmt_returns(stmt: &Stmt) -> bool {
    match &stmt.kind {
        StmtKind::Return(_) => true,
        StmtKind::Expr(expr) => expr_returns(expr),
        _ => false,
    }
}

fn expr_returns(expr: &Expr) -> bool {
    match &expr.kind {
        ExprKind::If {
            then,
            otherwise: Some(otherwise),
            ..
        } => definitely_returns(then) && expr_returns(otherwise),
        ExprKind::Block(block) => definitely_returns(block),
        _ => false,
    }
}
