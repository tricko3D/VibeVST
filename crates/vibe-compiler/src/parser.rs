use crate::ast::*;
use crate::diagnostics::{Diagnostic, Result};
use crate::lexer::{Keyword, Tok, Token, lex};
use crate::source::Span;

pub fn parse(file: u32, text: &str) -> (Module, Vec<Diagnostic>) {
    let tokens = match lex(file, text) {
        Ok(tokens) => tokens,
        Err(diagnostic) => {
            return (
                Module {
                    version: None,
                    items: Vec::new(),
                    file,
                },
                vec![diagnostic],
            );
        }
    };
    let mut parser = Parser {
        tokens,
        pos: 0,
        file,
        newline_significant: vec![true],
        diagnostics: Vec::new(),
    };
    let module = parser.module();
    (module, parser.diagnostics)
}

struct Parser {
    tokens: Vec<Token>,
    pos: usize,
    file: u32,
    newline_significant: Vec<bool>,
    diagnostics: Vec<Diagnostic>,
}

const ITEM_KEYWORDS: [Keyword; 7] = [
    Keyword::Fn,
    Keyword::Const,
    Keyword::Instrument,
    Keyword::Effect,
    Keyword::NoteEffect,
    Keyword::Test,
    Keyword::Use,
];

impl Parser {
    fn peek(&self) -> &Token {
        &self.tokens[self.pos]
    }

    fn peek_at(&self, offset: usize) -> &Tok {
        &self.tokens[(self.pos + offset).min(self.tokens.len() - 1)].tok
    }

    fn bump(&mut self) -> Token {
        let token = self.tokens[self.pos].clone();
        if self.pos < self.tokens.len() - 1 {
            self.pos += 1;
        }
        token
    }

    fn previous_span(&self) -> Span {
        self.tokens[self.pos.saturating_sub(1)].span
    }

    fn at(&self, tok: &Tok) -> bool {
        &self.peek().tok == tok
    }

    fn at_kw(&self, keyword: Keyword) -> bool {
        self.peek().tok == Tok::Kw(keyword)
    }

    fn at_word(&self, word: &str) -> bool {
        matches!(&self.peek().tok, Tok::Ident(name) if name == word)
    }

    fn eat(&mut self, tok: &Tok) -> bool {
        if self.at(tok) {
            self.bump();
            true
        } else {
            false
        }
    }

    fn eat_kw(&mut self, keyword: Keyword) -> bool {
        self.eat(&Tok::Kw(keyword))
    }

    fn unexpected(&self, expected: &str) -> Diagnostic {
        let token = self.peek();
        Diagnostic::error(
            "E0100",
            format!("expected {expected}, found {}", token.tok.describe()),
            token.span,
        )
        .label(format!("expected {expected}"))
    }

    fn expect(&mut self, tok: Tok, expected: &str) -> Result<Span> {
        if self.at(&tok) {
            Ok(self.bump().span)
        } else {
            Err(self.unexpected(expected))
        }
    }

    fn expect_kw(&mut self, keyword: Keyword) -> Result<Span> {
        self.expect(Tok::Kw(keyword), &format!("`{}`", keyword.text()))
    }

    fn expect_word(&mut self, word: &str) -> Result<Span> {
        if self.at_word(word) {
            Ok(self.bump().span)
        } else {
            Err(self.unexpected(&format!("`{word}`")))
        }
    }

    fn ident(&mut self, what: &str) -> Result<Ident> {
        match &self.peek().tok {
            Tok::Ident(name) => {
                let name = name.clone();
                let span = self.bump().span;
                Ok(Ident { name, span })
            }
            Tok::Kw(keyword) => Err(Diagnostic::error(
                "E0101",
                format!(
                    "`{}` is a keyword and cannot be used as {what}",
                    keyword.text()
                ),
                self.peek().span,
            )
            .label("reserved word")),
            _ => Err(self.unexpected(what)),
        }
    }

    fn line_break(&self) -> bool {
        *self.newline_significant.last().unwrap_or(&true) && self.peek().newline_before
    }

    fn with_newlines<T>(
        &mut self,
        significant: bool,
        f: impl FnOnce(&mut Self) -> Result<T>,
    ) -> Result<T> {
        self.newline_significant.push(significant);
        let result = f(self);
        self.newline_significant.pop();
        result
    }

    fn module(&mut self) -> Module {
        let mut version = None;
        if self.at_word("vibe")
            && let Tok::Number { value, .. } = self.peek_at(1).clone()
        {
            let start = self.bump().span;
            let end = self.bump().span;
            version = Some((format!("{value}"), start.to(end)));
        }
        let mut items = Vec::new();
        while !self.at(&Tok::Eof) {
            match self.item() {
                Ok(item) => items.push(item),
                Err(diagnostic) => {
                    self.diagnostics.push(diagnostic);
                    self.recover();
                }
            }
        }
        Module {
            version,
            items,
            file: self.file,
        }
    }

    fn recover(&mut self) {
        self.bump();
        while !self.at(&Tok::Eof) {
            let token = self.peek();
            if token.newline_before && ITEM_KEYWORDS.iter().any(|k| token.tok == Tok::Kw(*k)) {
                break;
            }
            self.bump();
        }
        self.newline_significant.truncate(1);
    }

    fn item(&mut self) -> Result<Item> {
        let start = self.peek().span;
        match self.peek().tok {
            Tok::Kw(Keyword::Use) => {
                self.bump();
                let mut path = vec![self.ident("a module name")?];
                while self.eat(&Tok::Dot) {
                    path.push(self.ident("a module name")?);
                }
                Ok(Item::Use(path, start.to(self.previous_span())))
            }
            Tok::Kw(Keyword::Const) => {
                self.bump();
                let name = self.ident("a constant name")?;
                let ty = if self.eat(&Tok::Colon) {
                    Some(self.type_expr()?)
                } else {
                    None
                };
                self.expect(Tok::Assign, "`=`")?;
                let value = self.expr()?;
                Ok(Item::Const(ConstDecl {
                    name,
                    ty,
                    value,
                    span: start.to(self.previous_span()),
                }))
            }
            Tok::Kw(Keyword::Fn) => Ok(Item::Fn(self.fn_decl()?)),
            Tok::Kw(Keyword::Instrument)
            | Tok::Kw(Keyword::Effect)
            | Tok::Kw(Keyword::NoteEffect) => Ok(Item::Plugin(self.plugin()?)),
            Tok::Kw(Keyword::Test) => {
                self.bump();
                let name = match self.bump().tok {
                    Tok::Str(name) => name,
                    _ => {
                        return Err(Diagnostic::error(
                            "E0102",
                            "a test needs a name in quotes",
                            self.previous_span(),
                        )
                        .help("write `test \"what it checks\" { ... }`"));
                    }
                };
                let body = self.block()?;
                Ok(Item::Test(TestDecl {
                    name,
                    span: start.to(body.span),
                    body,
                }))
            }
            _ => {
                Err(self
                    .unexpected("an item: `fn`, `const`, `instrument`, `effect`, `test` or `use`"))
            }
        }
    }

    fn fn_decl(&mut self) -> Result<FnDecl> {
        let start = self.expect_kw(Keyword::Fn)?;
        let name = self.ident("a function name")?;
        self.expect(Tok::LParen, "`(`")?;
        let params = self.with_newlines(false, |p| p.fn_params())?;
        self.expect(Tok::RParen, "`)`")?;
        let ret = if self.eat(&Tok::Arrow) {
            Some(self.type_expr()?)
        } else {
            None
        };
        let mut contracts = Vec::new();
        while self.at_kw(Keyword::Requires) || self.at_kw(Keyword::Ensures) {
            contracts.push(self.contract()?);
        }
        let body = self.block()?;
        Ok(FnDecl {
            name,
            params,
            ret,
            contracts,
            span: start.to(body.span),
            body,
        })
    }

    fn fn_params(&mut self) -> Result<Vec<FnParam>> {
        let mut params = Vec::new();
        while !self.at(&Tok::RParen) {
            let name = self.ident("a parameter name")?;
            let mut rate = None;
            let mut ty = None;
            if self.eat(&Tok::Colon) {
                if self.eat_kw(Keyword::Const) {
                    rate = Some(RateQualifier::Const);
                } else if self.at_word("control") && matches!(self.peek_at(1), Tok::Ident(_)) {
                    self.bump();
                    rate = Some(RateQualifier::Control);
                }
                ty = Some(self.type_expr()?);
            }
            let default = if self.eat(&Tok::Assign) {
                Some(self.expr()?)
            } else {
                None
            };
            params.push(FnParam {
                name,
                rate,
                ty,
                default,
            });
            if !self.eat(&Tok::Comma) {
                break;
            }
        }
        Ok(params)
    }

    fn contract(&mut self) -> Result<Contract> {
        let start = self.peek().span;
        let kind = if self.eat_kw(Keyword::Requires) {
            ContractKind::Requires
        } else {
            self.expect_kw(Keyword::Ensures)?;
            ContractKind::Ensures
        };
        self.expect(Tok::LBrace, "`{`")?;
        let cond = self.with_newlines(false, |p| p.condition())?;
        let end = self.expect(Tok::RBrace, "`}`")?;
        Ok(Contract {
            kind,
            cond,
            span: start.to(end),
        })
    }

    fn condition(&mut self) -> Result<Condition> {
        let expr = self.expr()?;
        let mut span = expr.span;
        let range = if self.eat_kw(Keyword::In) {
            let low = self.expr()?;
            self.expect_word("to")?;
            let high = self.expr()?;
            span = span.to(high.span);
            Some((low, high))
        } else {
            None
        };
        Ok(Condition { expr, range, span })
    }

    fn type_expr(&mut self) -> Result<TypeExpr> {
        let start = self.peek().span;
        if self.eat(&Tok::LBracket) {
            let element = self.type_expr()?;
            self.expect(Tok::Semi, "`;`")?;
            let length = match self.bump().tok {
                Tok::Number {
                    value,
                    is_int: true,
                    ..
                } => value as u32,
                _ => {
                    return Err(Diagnostic::error(
                        "E0103",
                        "array length must be a whole number",
                        self.previous_span(),
                    ));
                }
            };
            let end = self.expect(Tok::RBracket, "`]`")?;
            return Ok(TypeExpr::Array(Box::new(element), length, start.to(end)));
        }
        if self.eat(&Tok::LParen) {
            let mut fields = Vec::new();
            while !self.at(&Tok::RParen) {
                let name = self.ident("a field name")?;
                self.expect(Tok::Colon, "`:`")?;
                fields.push((name, self.type_expr()?));
                if !self.eat(&Tok::Comma) {
                    break;
                }
            }
            let end = self.expect(Tok::RParen, "`)`")?;
            return Ok(TypeExpr::Tuple(fields, start.to(end)));
        }
        Ok(TypeExpr::Named(self.ident("a type")?))
    }

    fn plugin(&mut self) -> Result<PluginDecl> {
        let start = self.peek().span;
        let kind = match self.bump().tok {
            Tok::Kw(Keyword::Instrument) => PluginKindAst::Instrument,
            Tok::Kw(Keyword::Effect) => PluginKindAst::Effect,
            _ => PluginKindAst::NoteEffect,
        };
        let name = self.ident("a plugin name")?;
        self.expect(Tok::LBrace, "`{`")?;
        let members = self.with_newlines(true, |p| {
            let mut members = Vec::new();
            while !p.at(&Tok::RBrace) && !p.at(&Tok::Eof) {
                members.push(p.member()?);
            }
            Ok(members)
        })?;
        let end = self.expect(Tok::RBrace, "`}`")?;
        Ok(PluginDecl {
            kind,
            name,
            members,
            span: start.to(end),
        })
    }

    fn member(&mut self) -> Result<Member> {
        let start = self.peek().span;
        match &self.peek().tok {
            Tok::Kw(Keyword::Param) => Ok(Member::Param(self.param_decl()?)),
            Tok::Kw(Keyword::State) => {
                self.bump();
                let name = self.ident("a state name")?;
                let ty = if self.eat(&Tok::Colon) {
                    Some(self.type_expr()?)
                } else {
                    None
                };
                self.expect(Tok::Assign, "`=`")?;
                let value = self.expr()?;
                Ok(Member::State {
                    name,
                    ty,
                    value,
                    span: start.to(self.previous_span()),
                })
            }
            Tok::Kw(Keyword::Requires) | Tok::Kw(Keyword::Ensures) => {
                Ok(Member::Contract(self.contract()?))
            }
            Tok::Ident(word) => match word.as_str() {
                "voices" => {
                    self.bump();
                    match self.bump().tok {
                        Tok::Number {
                            value,
                            is_int: true,
                            ..
                        } => Ok(Member::Voices(value as u32, start.to(self.previous_span()))),
                        _ => Err(Diagnostic::error(
                            "E0104",
                            "`voices` needs a whole number",
                            self.previous_span(),
                        )
                        .help("write `voices 16`")),
                    }
                }
                "steal" => {
                    self.bump();
                    Ok(Member::Steal(self.ident("a steal policy")?))
                }
                "voice" => {
                    self.bump();
                    self.expect(Tok::LParen, "`(`")?;
                    let note = self.ident("the note's name")?;
                    self.expect(Tok::Colon, "`:`")?;
                    let note_ty = self.type_expr()?;
                    self.expect(Tok::RParen, "`)`")?;
                    self.expect(Tok::Arrow, "`->`")?;
                    let ret = self.type_expr()?;
                    let body = self.block()?;
                    Ok(Member::Voice {
                        note,
                        note_ty,
                        ret,
                        span: start.to(body.span),
                        body,
                    })
                }
                "process" => {
                    self.bump();
                    self.expect(Tok::LParen, "`(`")?;
                    let params = self.with_newlines(false, |p| p.fn_params())?;
                    self.expect(Tok::RParen, "`)`")?;
                    self.expect(Tok::Arrow, "`->`")?;
                    let ret = self.type_expr()?;
                    let body = self.block()?;
                    Ok(Member::Process {
                        params,
                        ret,
                        span: start.to(body.span),
                        body,
                    })
                }
                "on" => {
                    self.bump();
                    let event = self.ident("an event name")?;
                    self.expect(Tok::LParen, "`(`")?;
                    let mut params = Vec::new();
                    while !self.at(&Tok::RParen) {
                        params.push(self.ident("a name")?);
                        if !self.eat(&Tok::Comma) {
                            break;
                        }
                    }
                    self.expect(Tok::RParen, "`)`")?;
                    let body = self.block()?;
                    Ok(Member::On {
                        event,
                        params,
                        span: start.to(body.span),
                        body,
                    })
                }
                "every" => {
                    self.bump();
                    let period = self.expr()?;
                    let body = self.block()?;
                    Ok(Member::Every {
                        period,
                        span: start.to(body.span),
                        body,
                    })
                }
                _ => Err(self.member_error()),
            },
            _ => Err(self.member_error()),
        }
    }

    fn member_error(&self) -> Diagnostic {
        self.unexpected("a plugin member: `param`, `state`, `voices`, `steal`, `voice`, `process`, `on`, `every` or a contract")
    }

    fn param_decl(&mut self) -> Result<ParamDecl> {
        let start = self.expect_kw(Keyword::Param)?;
        let name = self.ident("a parameter name")?;
        self.expect(Tok::Assign, "`=`")?;
        let default = self.expr()?;
        let mut range = None;
        if !self.line_break() && self.eat_kw(Keyword::In) {
            if self.at(&Tok::LBracket) {
                let open = self.bump().span;
                let choices = self.with_newlines(false, |p| {
                    let mut choices = Vec::new();
                    while !p.at(&Tok::RBracket) {
                        choices.push(p.expr()?);
                        if !p.eat(&Tok::Comma) {
                            break;
                        }
                    }
                    Ok(choices)
                })?;
                let close = self.expect(Tok::RBracket, "`]`")?;
                range = Some(ParamRangeExpr::Choices(choices, open.to(close)));
            } else {
                let low = self.expr()?;
                self.expect_word("to")
                    .map_err(|d| d.help("a range is written `in 20Hz to 20kHz`"))?;
                let high = self.expr()?;
                range = Some(ParamRangeExpr::Between(low, high));
            }
        }
        let mut attrs = Vec::new();
        while !self.line_break() {
            let span = self.peek().span;
            let attr = match &self.peek().tok {
                Tok::Ident(word) if word == "log" => {
                    self.bump();
                    ParamAttr::Log(span)
                }
                Tok::Ident(word) if word == "smooth" => {
                    self.bump();
                    ParamAttr::Smooth(self.unary()?)
                }
                Tok::Ident(word) if word == "unit" || word == "label" || word == "was" => {
                    let word = word.clone();
                    self.bump();
                    let text = match self.bump().tok {
                        Tok::Str(text) => text,
                        _ => {
                            return Err(Diagnostic::error(
                                "E0105",
                                format!("`{word}` needs text in quotes"),
                                self.previous_span(),
                            ));
                        }
                    };
                    let full = span.to(self.previous_span());
                    match word.as_str() {
                        "unit" => ParamAttr::Unit(text, full),
                        "label" => ParamAttr::Label(text, full),
                        _ => ParamAttr::Was(text, full),
                    }
                }
                _ => break,
            };
            attrs.push(attr);
        }
        Ok(ParamDecl {
            name,
            default,
            range,
            attrs,
            span: start.to(self.previous_span()),
        })
    }

    fn block(&mut self) -> Result<Block> {
        let start = self.expect(Tok::LBrace, "`{`")?;
        let (stmts, tail) = self.with_newlines(true, |p| {
            let mut stmts = Vec::new();
            let mut tail = None;
            while !p.at(&Tok::RBrace) && !p.at(&Tok::Eof) {
                let stmt = p.stmt()?;
                if p.at(&Tok::RBrace)
                    && let StmtKind::Expr(expr) = &stmt.kind
                {
                    tail = Some(Box::new(expr.clone()));
                    break;
                }
                stmts.push(stmt);
            }
            Ok((stmts, tail))
        })?;
        let end = self.expect(Tok::RBrace, "`}`")?;
        Ok(Block {
            stmts,
            tail,
            span: start.to(end),
        })
    }

    fn stmt(&mut self) -> Result<Stmt> {
        let start = self.peek().span;
        let kind = match self.peek().tok.clone() {
            Tok::Kw(Keyword::Let) => {
                self.bump();
                let pattern = if self.eat(&Tok::LParen) {
                    let mut names = Vec::new();
                    while !self.at(&Tok::RParen) {
                        names.push(self.ident("a name")?);
                        if !self.eat(&Tok::Comma) {
                            break;
                        }
                    }
                    self.expect(Tok::RParen, "`)`")?;
                    Pattern::Tuple(names)
                } else {
                    Pattern::Name(self.ident("a name")?)
                };
                let ty = if self.eat(&Tok::Colon) {
                    Some(self.type_expr()?)
                } else {
                    None
                };
                self.expect(Tok::Assign, "`=`")?;
                StmtKind::Let {
                    pattern,
                    ty,
                    value: self.expr()?,
                }
            }
            Tok::Kw(Keyword::Var) | Tok::Kw(Keyword::State) => {
                let is_state = self.bump().tok == Tok::Kw(Keyword::State);
                let name = self.ident("a name")?;
                let ty = if self.eat(&Tok::Colon) {
                    Some(self.type_expr()?)
                } else {
                    None
                };
                self.expect(Tok::Assign, "`=`")?;
                let value = self.expr()?;
                if is_state {
                    StmtKind::State { name, ty, value }
                } else {
                    StmtKind::Var { name, ty, value }
                }
            }
            Tok::Kw(Keyword::Return) => {
                self.bump();
                if self.at(&Tok::RBrace) || self.line_break() {
                    StmtKind::Return(None)
                } else {
                    StmtKind::Return(Some(self.expr()?))
                }
            }
            Tok::Kw(Keyword::For) => {
                self.bump();
                let var = self.ident("a loop variable")?;
                self.expect_kw(Keyword::In)?;
                let start_expr = self.expr()?;
                self.expect(Tok::DotDot, "`..`")?;
                let end_expr = self.expr()?;
                let body = self.block()?;
                StmtKind::For {
                    var,
                    start: start_expr,
                    end: end_expr,
                    body,
                }
            }
            Tok::Kw(Keyword::Emit) => {
                self.bump();
                StmtKind::Emit(self.expr()?)
            }
            Tok::Kw(Keyword::Assert) => {
                self.bump();
                StmtKind::Assert(self.condition()?)
            }
            Tok::Ident(word)
                if word == "done" && matches!(self.peek_at(1), Tok::Ident(w) if w == "when") =>
            {
                self.bump();
                self.bump();
                StmtKind::DoneWhen(self.expr()?)
            }
            _ => {
                let expr = self.expr()?;
                let op = match self.peek().tok {
                    Tok::Assign => Some(AssignOp::Set),
                    Tok::PlusAssign => Some(AssignOp::Add),
                    Tok::MinusAssign => Some(AssignOp::Sub),
                    Tok::StarAssign => Some(AssignOp::Mul),
                    Tok::SlashAssign => Some(AssignOp::Div),
                    _ => None,
                };
                match op {
                    Some(op) if !self.line_break() => {
                        self.bump();
                        StmtKind::Assign {
                            target: expr,
                            op,
                            value: self.expr()?,
                        }
                    }
                    _ => StmtKind::Expr(expr),
                }
            }
        };
        Ok(Stmt {
            kind,
            span: start.to(self.previous_span()),
        })
    }

    pub fn expr(&mut self) -> Result<Expr> {
        self.binary_level(0)
    }

    fn binary_level(&mut self, level: usize) -> Result<Expr> {
        const LEVELS: [&[(Tok, BinaryOp)]; 5] = [
            &[(Tok::OrOr, BinaryOp::Or)],
            &[(Tok::AndAnd, BinaryOp::And)],
            &[
                (Tok::EqEq, BinaryOp::Eq),
                (Tok::NotEq, BinaryOp::Ne),
                (Tok::Lt, BinaryOp::Lt),
                (Tok::Le, BinaryOp::Le),
                (Tok::Gt, BinaryOp::Gt),
                (Tok::Ge, BinaryOp::Ge),
            ],
            &[(Tok::Plus, BinaryOp::Add), (Tok::Minus, BinaryOp::Sub)],
            &[
                (Tok::Star, BinaryOp::Mul),
                (Tok::Slash, BinaryOp::Div),
                (Tok::Percent, BinaryOp::Rem),
            ],
        ];
        if level == LEVELS.len() {
            return self.unary();
        }
        let mut left = self.binary_level(level + 1)?;
        loop {
            if self.line_break() {
                break;
            }
            let Some((_, op)) = LEVELS[level].iter().find(|(tok, _)| self.at(tok)) else {
                break;
            };
            let op = *op;
            self.bump();
            let right = self.binary_level(level + 1)?;
            let span = left.span.to(right.span);
            left = Expr {
                kind: ExprKind::Binary(op, Box::new(left), Box::new(right)),
                span,
            };
            if level == 2 {
                break;
            }
        }
        Ok(left)
    }

    fn unary(&mut self) -> Result<Expr> {
        let start = self.peek().span;
        let op = match self.peek().tok {
            Tok::Minus => UnaryOp::Neg,
            Tok::Plus => UnaryOp::Plus,
            Tok::Bang => UnaryOp::Not,
            _ => return self.postfix(),
        };
        self.bump();
        let operand = self.unary()?;
        let span = start.to(operand.span);
        if let ExprKind::Number {
            value,
            is_int,
            unit: Some(unit),
        } = operand.kind
            && unit.is_logarithmic()
            && op != UnaryOp::Not
        {
            let signed = if op == UnaryOp::Neg { -value } else { value };
            return Ok(Expr {
                kind: ExprKind::Number {
                    value: signed,
                    is_int,
                    unit: Some(unit),
                },
                span,
            });
        }
        Ok(Expr {
            kind: ExprKind::Unary(op, Box::new(operand)),
            span,
        })
    }

    fn postfix(&mut self) -> Result<Expr> {
        let mut expr = self.primary()?;
        loop {
            if self.line_break() {
                break;
            }
            match self.peek().tok {
                Tok::Dot => {
                    self.bump();
                    let field = self.ident("a field name")?;
                    let span = expr.span.to(field.span);
                    expr = Expr {
                        kind: ExprKind::Field(Box::new(expr), field),
                        span,
                    };
                }
                Tok::LBracket => {
                    self.bump();
                    let index = self.with_newlines(false, |p| p.expr())?;
                    let end = self.expect(Tok::RBracket, "`]`")?;
                    let span = expr.span.to(end);
                    expr = Expr {
                        kind: ExprKind::Index(Box::new(expr), Box::new(index)),
                        span,
                    };
                }
                Tok::LParen => {
                    self.bump();
                    let args = self.with_newlines(false, |p| p.args())?;
                    let end = self.expect(Tok::RParen, "`)`")?;
                    let span = expr.span.to(end);
                    expr = Expr {
                        kind: ExprKind::Call {
                            callee: Box::new(expr),
                            args,
                        },
                        span,
                    };
                }
                _ => break,
            }
        }
        Ok(expr)
    }

    fn args(&mut self) -> Result<Vec<Arg>> {
        let mut args = Vec::new();
        while !self.at(&Tok::RParen) {
            let name = if matches!(self.peek().tok, Tok::Ident(_)) && *self.peek_at(1) == Tok::Colon
            {
                let name = self.ident("an argument name")?;
                self.bump();
                Some(name)
            } else {
                None
            };
            args.push(Arg {
                name,
                value: self.expr()?,
            });
            if !self.eat(&Tok::Comma) {
                break;
            }
        }
        Ok(args)
    }

    fn primary(&mut self) -> Result<Expr> {
        let token = self.peek().clone();
        let span = token.span;
        let kind = match token.tok {
            Tok::Number {
                value,
                is_int,
                unit,
            } => {
                self.bump();
                ExprKind::Number {
                    value,
                    is_int,
                    unit,
                }
            }
            Tok::Str(text) => {
                self.bump();
                ExprKind::Str(text)
            }
            Tok::Kw(Keyword::True) => {
                self.bump();
                ExprKind::Bool(true)
            }
            Tok::Kw(Keyword::False) => {
                self.bump();
                ExprKind::Bool(false)
            }
            Tok::Ident(name) => {
                if *self.peek_at(1) == Tok::FatArrow {
                    let param = self.ident("a name")?;
                    self.bump();
                    let body = self.expr()?;
                    let full = span.to(body.span);
                    return Ok(Expr {
                        kind: ExprKind::Lambda(param, Box::new(body)),
                        span: full,
                    });
                }
                self.bump();
                ExprKind::Name(name)
            }
            Tok::LParen => {
                self.bump();
                let is_tuple =
                    matches!(self.peek().tok, Tok::Ident(_)) && *self.peek_at(1) == Tok::Colon;
                let kind = self.with_newlines(false, |p| {
                    if is_tuple {
                        let mut fields = Vec::new();
                        while !p.at(&Tok::RParen) {
                            let name = p.ident("a field name")?;
                            p.expect(Tok::Colon, "`:`")?;
                            fields.push((name, p.expr()?));
                            if !p.eat(&Tok::Comma) {
                                break;
                            }
                        }
                        Ok(ExprKind::Tuple(fields))
                    } else {
                        Ok(p.expr()?.kind)
                    }
                })?;
                let end = self.expect(Tok::RParen, "`)`")?;
                return Ok(Expr {
                    kind,
                    span: span.to(end),
                });
            }
            Tok::LBracket => {
                self.bump();
                let kind = self.with_newlines(false, |p| {
                    if p.at(&Tok::RBracket) {
                        return Ok(ExprKind::List(Vec::new()));
                    }
                    let first = p.expr()?;
                    if p.eat(&Tok::Semi) {
                        let count = p.expr()?;
                        return Ok(ExprKind::Repeat(Box::new(first), Box::new(count)));
                    }
                    let mut items = vec![first];
                    while p.eat(&Tok::Comma) {
                        if p.at(&Tok::RBracket) {
                            break;
                        }
                        items.push(p.expr()?);
                    }
                    Ok(ExprKind::List(items))
                })?;
                let end = self.expect(Tok::RBracket, "`]`")?;
                return Ok(Expr {
                    kind,
                    span: span.to(end),
                });
            }
            Tok::Kw(Keyword::If) => return self.if_expr(),
            Tok::Kw(Keyword::Oversample) => {
                self.bump();
                let factor = self.primary()?;
                let body = self.block()?;
                let full = span.to(body.span);
                return Ok(Expr {
                    kind: ExprKind::Oversample(Box::new(factor), body),
                    span: full,
                });
            }
            _ => return Err(self.unexpected("an expression")),
        };
        Ok(Expr { kind, span })
    }

    fn if_expr(&mut self) -> Result<Expr> {
        let start = self.expect_kw(Keyword::If)?;
        let cond = self.expr()?;
        let then = self.block()?;
        let mut end = then.span;
        let otherwise = if self.eat_kw(Keyword::Else) {
            let branch = if self.at_kw(Keyword::If) {
                self.if_expr()?
            } else {
                let block = self.block()?;
                Expr {
                    span: block.span,
                    kind: ExprKind::Block(block),
                }
            };
            end = branch.span;
            Some(Box::new(branch))
        } else {
            None
        };
        Ok(Expr {
            kind: ExprKind::If {
                cond: Box::new(cond),
                then,
                otherwise,
            },
            span: start.to(end),
        })
    }
}
