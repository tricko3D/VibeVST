use crate::interval::Interval;
use std::collections::HashMap;
use vibe_ir::{BinOp, Body, Input, Inst, Interpolation, Rate, UnOp, ValueId};

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Repr {
    Const(f64),
    Val(ValueId),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Key {
    Const(u64),
    Input(Input),
    Unary(UnOp, ValueId),
    Binary(BinOp, ValueId, ValueId),
    Select(ValueId, ValueId, ValueId),
    DelayRead(u32, ValueId, Interpolation),
}

pub struct Builder {
    insts: Vec<Inst>,
    rates: Vec<Rate>,
    intervals: Vec<Interval>,
    cse: HashMap<Key, ValueId>,
    input_rates: HashMap<Input, Rate>,
    input_intervals: HashMap<Input, Interval>,
    state_init: Vec<Repr>,
    state_names: Vec<String>,
    state_current: Vec<Option<Repr>>,
    noise_count: u32,
    delay_lines: Vec<f64>,
    line_writes: Vec<Option<Repr>>,
}

impl Builder {
    pub fn new(
        input_rates: HashMap<Input, Rate>,
        input_intervals: HashMap<Input, Interval>,
    ) -> Self {
        Builder {
            insts: Vec::new(),
            rates: Vec::new(),
            intervals: Vec::new(),
            cse: HashMap::new(),
            input_rates,
            input_intervals,
            state_init: Vec::new(),
            state_names: Vec::new(),
            state_current: Vec::new(),
            noise_count: 0,
            delay_lines: Vec::new(),
            line_writes: Vec::new(),
        }
    }

    fn push(&mut self, inst: Inst, rate: Rate, interval: Interval) -> ValueId {
        let id = ValueId(self.insts.len() as u32);
        self.insts.push(inst);
        self.rates.push(rate);
        self.intervals.push(interval);
        id
    }

    fn intern(&mut self, key: Key, inst: Inst, rate: Rate, interval: Interval) -> Repr {
        if let Some(existing) = self.cse.get(&key) {
            return Repr::Val(*existing);
        }
        let id = self.push(inst, rate, interval);
        self.cse.insert(key, id);
        Repr::Val(id)
    }

    pub fn value(&mut self, repr: Repr) -> ValueId {
        match repr {
            Repr::Val(id) => id,
            Repr::Const(value) => match self.intern(
                Key::Const(value.to_bits()),
                Inst::Const(value),
                Rate::Const,
                Interval::point(value),
            ) {
                Repr::Val(id) => id,
                Repr::Const(_) => unreachable!(),
            },
        }
    }

    pub fn rate(&self, repr: Repr) -> Rate {
        match repr {
            Repr::Const(_) => Rate::Const,
            Repr::Val(id) => self.rates[id.index()],
        }
    }

    pub fn interval(&self, repr: Repr) -> Interval {
        match repr {
            Repr::Const(value) => Interval::point(value),
            Repr::Val(id) => self.intervals[id.index()],
        }
    }

    pub fn refine(&mut self, repr: Repr, interval: Interval) {
        if let Repr::Val(id) = repr {
            let current = self.intervals[id.index()];
            self.intervals[id.index()] = current.intersect(interval);
        }
    }

    pub fn input(&mut self, input: Input) -> Repr {
        let rate = self
            .input_rates
            .get(&input)
            .copied()
            .unwrap_or(input.rate());
        let interval = self
            .input_intervals
            .get(&input)
            .copied()
            .unwrap_or(Interval::FULL);
        self.intern(Key::Input(input), Inst::Input(input), rate, interval)
    }

    fn defining(&self, repr: Repr) -> Option<Inst> {
        match repr {
            Repr::Val(id) => Some(self.insts[id.index()]),
            Repr::Const(_) => None,
        }
    }

    pub fn unary(&mut self, op: UnOp, a: Repr) -> Repr {
        if let Repr::Const(value) = a {
            return Repr::Const(op.apply(value));
        }
        if op == UnOp::Not
            && let Some(Inst::Unary(UnOp::Not, inner)) = self.defining(a)
        {
            return Repr::Val(inner);
        }
        if op == UnOp::Neg
            && let Some(Inst::Unary(UnOp::Neg, inner)) = self.defining(a)
        {
            return Repr::Val(inner);
        }
        let id = self.value(a);
        let interval = Interval::unary(op, self.interval(a));
        self.intern(
            Key::Unary(op, id),
            Inst::Unary(op, id),
            self.rate(a),
            interval,
        )
    }

    pub fn binary(&mut self, op: BinOp, a: Repr, b: Repr) -> Repr {
        if let (Repr::Const(x), Repr::Const(y)) = (a, b) {
            return Repr::Const(op.apply(x, y));
        }
        if let Some(simplified) = simplify(op, a, b) {
            return simplified;
        }
        let (a, b) = if commutes(op) && order(a) > order(b) {
            (b, a)
        } else {
            (a, b)
        };
        let interval = Interval::binary(op, self.interval(a), self.interval(b));
        let rate = self.rate(a).max(self.rate(b));
        let (x, y) = (self.value(a), self.value(b));
        self.intern(
            Key::Binary(op, x, y),
            Inst::Binary(op, x, y),
            rate,
            interval,
        )
    }

    pub fn select(&mut self, cond: Repr, a: Repr, b: Repr) -> Repr {
        if let Repr::Const(c) = cond {
            return if c != 0.0 { a } else { b };
        }
        if a == b {
            return a;
        }
        if a == Repr::Const(1.0) && b == Repr::Const(0.0) {
            return cond;
        }
        let interval = Interval::select(self.interval(cond), self.interval(a), self.interval(b));
        let rate = self.rate(cond).max(self.rate(a)).max(self.rate(b));
        let (c, x, y) = (self.value(cond), self.value(a), self.value(b));
        self.intern(Key::Select(c, x, y), Inst::Select(c, x, y), rate, interval)
    }

    pub fn noise(&mut self) -> Repr {
        let slot = self.noise_count;
        self.noise_count += 1;
        Repr::Val(self.push(Inst::Noise(slot), Rate::Audio, Interval::UNIT))
    }

    pub fn new_line(&mut self, seconds: f64) -> u32 {
        self.delay_lines.push(seconds);
        self.line_writes.push(None);
        (self.delay_lines.len() - 1) as u32
    }

    pub fn line_seconds(&self, line: u32) -> f64 {
        self.delay_lines[line as usize]
    }

    pub fn read_line(&mut self, line: u32, delay: Repr, interpolation: Interpolation) -> Repr {
        let delay = self.value(delay);
        self.intern(
            Key::DelayRead(line, delay, interpolation),
            Inst::DelayRead(line, delay, interpolation),
            Rate::Audio,
            Interval::FULL,
        )
    }

    pub fn written(&self, line: u32) -> Repr {
        self.line_writes[line as usize].unwrap_or(Repr::Const(0.0))
    }

    pub fn write_line(&mut self, line: u32, value: Repr) {
        self.line_writes[line as usize] = Some(value);
    }

    pub fn assert(&mut self, cond: Repr, site: u32) {
        let id = self.value(cond);
        let rate = self.rate(cond);
        self.push(Inst::Assert(id, site), rate, Interval::BOOL);
    }

    pub fn new_state(&mut self, name: String, init: Repr) -> u32 {
        self.state_init.push(init);
        self.state_names.push(name);
        self.state_current.push(None);
        (self.state_init.len() - 1) as u32
    }

    pub fn read_state(&mut self, slot: u32) -> Repr {
        if let Some(current) = self.state_current[slot as usize] {
            return current;
        }
        let loaded = Repr::Val(self.push(Inst::LoadState(slot), Rate::Audio, Interval::FULL));
        self.state_current[slot as usize] = Some(loaded);
        loaded
    }

    pub fn write_state(&mut self, slot: u32, value: Repr) {
        self.state_current[slot as usize] = Some(value);
    }

    pub fn finish(mut self, outputs: [Repr; 2], done_when: Option<Repr>) -> Body {
        for slot in 0..self.state_current.len() {
            if let Some(current) = self.state_current[slot] {
                let loaded = matches!(self.defining(current), Some(Inst::LoadState(s)) if s as usize == slot);
                if !loaded {
                    let id = self.value(current);
                    self.push(
                        Inst::StoreState(slot as u32, id),
                        Rate::Audio,
                        Interval::FULL,
                    );
                }
            }
        }
        for line in 0..self.line_writes.len() {
            if let Some(value) = self.line_writes[line] {
                let id = self.value(value);
                self.push(
                    Inst::DelayWrite(line as u32, id),
                    Rate::Audio,
                    Interval::FULL,
                );
            }
        }
        let outputs = outputs.map(|output| self.value(output));
        let done_when = done_when.map(|done| self.value(done));
        let state_init: Vec<ValueId> = self
            .state_init
            .clone()
            .into_iter()
            .map(|init| self.value(init))
            .collect();
        compact(Body {
            insts: self.insts,
            rates: self.rates,
            state_init,
            state_names: self.state_names,
            noise_count: self.noise_count,
            delay_lines: self.delay_lines,
            outputs,
            done_when,
        })
    }
}

fn commutes(op: BinOp) -> bool {
    matches!(
        op,
        BinOp::Add
            | BinOp::Mul
            | BinOp::Min
            | BinOp::Max
            | BinOp::Eq
            | BinOp::Ne
            | BinOp::And
            | BinOp::Or
    )
}

fn order(repr: Repr) -> (u8, u32) {
    match repr {
        Repr::Const(_) => (0, 0),
        Repr::Val(id) => (1, id.0),
    }
}

fn simplify(op: BinOp, a: Repr, b: Repr) -> Option<Repr> {
    let is = |repr: Repr, value: f64| repr == Repr::Const(value);
    match op {
        BinOp::Add if is(b, 0.0) => Some(a),
        BinOp::Add if is(a, 0.0) => Some(b),
        BinOp::Sub if is(b, 0.0) => Some(a),
        BinOp::Mul if is(b, 1.0) => Some(a),
        BinOp::Mul if is(a, 1.0) => Some(b),
        BinOp::Div if is(b, 1.0) => Some(a),
        BinOp::And if is(a, 1.0) => Some(b),
        BinOp::And if is(b, 1.0) => Some(a),
        BinOp::And if is(a, 0.0) || is(b, 0.0) => Some(Repr::Const(0.0)),
        BinOp::Or if is(a, 0.0) => Some(b),
        BinOp::Or if is(b, 0.0) => Some(a),
        BinOp::Or if is(a, 1.0) || is(b, 1.0) => Some(Repr::Const(1.0)),
        BinOp::Min | BinOp::Max | BinOp::And | BinOp::Or if a == b => Some(a),
        _ => None,
    }
}

fn compact(body: Body) -> Body {
    let Body {
        insts,
        rates,
        state_init,
        state_names,
        noise_count,
        delay_lines,
        outputs,
        done_when,
    } = body;
    let mut live = vec![false; insts.len()];
    let mut stack: Vec<ValueId> = outputs
        .iter()
        .chain(done_when.iter())
        .chain(state_init.iter())
        .copied()
        .collect();
    for (index, inst) in insts.iter().enumerate() {
        if matches!(
            inst,
            Inst::StoreState(..) | Inst::Assert(..) | Inst::DelayWrite(..)
        ) {
            stack.push(ValueId(index as u32));
        }
    }
    while let Some(id) = stack.pop() {
        if !live[id.index()] {
            live[id.index()] = true;
            stack.extend(insts[id.index()].operands());
        }
    }
    let mut remap = vec![ValueId(u32::MAX); insts.len()];
    let mut kept = Vec::new();
    let mut kept_rates = Vec::new();
    for (index, inst) in insts.into_iter().enumerate() {
        if !live[index] {
            continue;
        }
        let map = |id: ValueId| remap[id.index()];
        let mapped = match inst {
            Inst::StoreState(slot, a) => Inst::StoreState(slot, map(a)),
            Inst::Unary(op, a) => Inst::Unary(op, map(a)),
            Inst::Binary(op, a, b) => Inst::Binary(op, map(a), map(b)),
            Inst::Select(c, a, b) => Inst::Select(map(c), map(a), map(b)),
            Inst::Assert(a, site) => Inst::Assert(map(a), site),
            Inst::DelayRead(line, a, interpolation) => Inst::DelayRead(line, map(a), interpolation),
            Inst::DelayWrite(line, a) => Inst::DelayWrite(line, map(a)),
            other => other,
        };
        remap[index] = ValueId(kept.len() as u32);
        kept.push(mapped);
        kept_rates.push(rates[index]);
    }
    let map = |id: ValueId| remap[id.index()];
    Body {
        insts: kept,
        rates: kept_rates,
        state_init: state_init.into_iter().map(map).collect(),
        state_names,
        noise_count,
        delay_lines,
        outputs: outputs.map(map),
        done_when: done_when.map(map),
    }
}
