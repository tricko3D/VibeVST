use vibe_ir::{BinOp, UnOp};

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Interval {
    pub lo: f64,
    pub hi: f64,
}

impl Interval {
    pub const FULL: Interval = Interval {
        lo: f64::NEG_INFINITY,
        hi: f64::INFINITY,
    };
    pub const BOOL: Interval = Interval { lo: 0.0, hi: 1.0 };
    pub const TRUE: Interval = Interval { lo: 1.0, hi: 1.0 };
    pub const FALSE: Interval = Interval { lo: 0.0, hi: 0.0 };
    pub const UNIT: Interval = Interval { lo: -1.0, hi: 1.0 };

    pub fn new(lo: f64, hi: f64) -> Interval {
        if lo.is_nan() || hi.is_nan() || lo > hi {
            Interval::FULL
        } else {
            Interval { lo, hi }
        }
    }

    pub fn point(value: f64) -> Interval {
        Interval::new(value, value)
    }

    pub fn is_true(self) -> bool {
        self == Interval::TRUE
    }

    pub fn is_false(self) -> bool {
        self == Interval::FALSE
    }

    pub fn union(self, other: Interval) -> Interval {
        Interval::new(self.lo.min(other.lo), self.hi.max(other.hi))
    }

    pub fn intersect(self, other: Interval) -> Interval {
        let lo = self.lo.max(other.lo);
        let hi = self.hi.min(other.hi);
        if lo > hi { self } else { Interval { lo, hi } }
    }

    fn corners(values: [f64; 4]) -> Interval {
        if values.iter().any(|v| v.is_nan()) {
            return Interval::FULL;
        }
        let lo = values.iter().copied().fold(f64::INFINITY, f64::min);
        let hi = values.iter().copied().fold(f64::NEG_INFINITY, f64::max);
        Interval::new(lo, hi)
    }

    fn monotonic(self, f: impl Fn(f64) -> f64) -> Interval {
        Interval::new(f(self.lo), f(self.hi))
    }

    fn compare(holds: bool, fails: bool) -> Interval {
        if holds {
            Interval::TRUE
        } else if fails {
            Interval::FALSE
        } else {
            Interval::BOOL
        }
    }

    pub fn unary(op: UnOp, a: Interval) -> Interval {
        match op {
            UnOp::Neg => Interval::new(-a.hi, -a.lo),
            UnOp::Not => Interval::compare(a.is_false(), a.lo > 0.0 || a.hi < 0.0),
            UnOp::Abs => {
                if a.lo >= 0.0 {
                    a
                } else if a.hi <= 0.0 {
                    Interval::new(-a.hi, -a.lo)
                } else {
                    Interval::new(0.0, (-a.lo).max(a.hi))
                }
            }
            UnOp::Sqrt if a.lo >= 0.0 => a.monotonic(f64::sqrt),
            UnOp::Exp => a.monotonic(f64::exp),
            UnOp::Ln if a.lo >= 0.0 => a.monotonic(f64::ln),
            UnOp::Log2 if a.lo >= 0.0 => a.monotonic(f64::log2),
            UnOp::Log10 if a.lo >= 0.0 => a.monotonic(f64::log10),
            UnOp::Sin | UnOp::Cos => Interval::UNIT,
            UnOp::Tanh => a.monotonic(f64::tanh),
            UnOp::Floor => a.monotonic(f64::floor),
            UnOp::Trunc => a.monotonic(f64::trunc),
            UnOp::IsFinite => Interval::BOOL,
            UnOp::Sqrt | UnOp::Ln | UnOp::Log2 | UnOp::Log10 | UnOp::Tan => Interval::FULL,
        }
    }

    pub fn binary(op: BinOp, a: Interval, b: Interval) -> Interval {
        match op {
            BinOp::Add => Interval::new(a.lo + b.lo, a.hi + b.hi),
            BinOp::Sub => Interval::new(a.lo - b.hi, a.hi - b.lo),
            BinOp::Mul => Interval::corners([a.lo * b.lo, a.lo * b.hi, a.hi * b.lo, a.hi * b.hi]),
            BinOp::Div => {
                if b.lo > 0.0 || b.hi < 0.0 {
                    Interval::corners([a.lo / b.lo, a.lo / b.hi, a.hi / b.lo, a.hi / b.hi])
                } else {
                    Interval::FULL
                }
            }
            BinOp::FloorDiv => Interval::binary(BinOp::Div, a, b).monotonic(f64::floor),
            BinOp::FloorMod if b.lo > 0.0 => Interval::new(0.0, b.hi),
            BinOp::FloorMod => Interval::FULL,
            BinOp::Pow if a.lo > 0.0 || (a.lo == 0.0 && b.lo > 0.0) => Interval::corners([
                a.lo.powf(b.lo),
                a.lo.powf(b.hi),
                a.hi.powf(b.lo),
                a.hi.powf(b.hi),
            ]),
            BinOp::Pow => Interval::FULL,
            BinOp::Min => Interval::new(a.lo.min(b.lo), a.hi.min(b.hi)),
            BinOp::Max => Interval::new(a.lo.max(b.lo), a.hi.max(b.hi)),
            BinOp::Lt => Interval::compare(a.hi < b.lo, a.lo >= b.hi),
            BinOp::Le => Interval::compare(a.hi <= b.lo, a.lo > b.hi),
            BinOp::Gt => Interval::compare(a.lo > b.hi, a.hi <= b.lo),
            BinOp::Ge => Interval::compare(a.lo >= b.hi, a.hi < b.lo),
            BinOp::Eq => Interval::compare(
                a.lo == a.hi && b.lo == b.hi && a.lo == b.lo,
                a.hi < b.lo || b.hi < a.lo,
            ),
            BinOp::Ne => Interval::compare(
                a.hi < b.lo || b.hi < a.lo,
                a.lo == a.hi && b.lo == b.hi && a.lo == b.lo,
            ),
            BinOp::And => {
                Interval::compare(a.is_true() && b.is_true(), a.is_false() || b.is_false())
            }
            BinOp::Or => {
                Interval::compare(a.is_true() || b.is_true(), a.is_false() && b.is_false())
            }
        }
    }

    pub fn select(cond: Interval, a: Interval, b: Interval) -> Interval {
        if cond.is_true() {
            a
        } else if cond.is_false() {
            b
        } else {
            a.union(b)
        }
    }
}
