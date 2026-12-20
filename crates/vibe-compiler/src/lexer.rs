use crate::diagnostics::{Diagnostic, Result};
use crate::source::Span;
use crate::units::UnitSuffix;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Keyword {
    Fn,
    Let,
    Var,
    State,
    Const,
    If,
    Else,
    Return,
    For,
    In,
    Instrument,
    Effect,
    NoteEffect,
    Param,
    Use,
    Test,
    Assert,
    Requires,
    Ensures,
    True,
    False,
    Emit,
    Oversample,
}

impl Keyword {
    fn from_word(word: &str) -> Option<Keyword> {
        Some(match word {
            "fn" => Keyword::Fn,
            "let" => Keyword::Let,
            "var" => Keyword::Var,
            "state" => Keyword::State,
            "const" => Keyword::Const,
            "if" => Keyword::If,
            "else" => Keyword::Else,
            "return" => Keyword::Return,
            "for" => Keyword::For,
            "in" => Keyword::In,
            "instrument" => Keyword::Instrument,
            "effect" => Keyword::Effect,
            "note_effect" => Keyword::NoteEffect,
            "param" => Keyword::Param,
            "use" => Keyword::Use,
            "test" => Keyword::Test,
            "assert" => Keyword::Assert,
            "requires" => Keyword::Requires,
            "ensures" => Keyword::Ensures,
            "true" => Keyword::True,
            "false" => Keyword::False,
            "emit" => Keyword::Emit,
            "oversample" => Keyword::Oversample,
            _ => return None,
        })
    }

    pub fn text(self) -> &'static str {
        match self {
            Keyword::Fn => "fn",
            Keyword::Let => "let",
            Keyword::Var => "var",
            Keyword::State => "state",
            Keyword::Const => "const",
            Keyword::If => "if",
            Keyword::Else => "else",
            Keyword::Return => "return",
            Keyword::For => "for",
            Keyword::In => "in",
            Keyword::Instrument => "instrument",
            Keyword::Effect => "effect",
            Keyword::NoteEffect => "note_effect",
            Keyword::Param => "param",
            Keyword::Use => "use",
            Keyword::Test => "test",
            Keyword::Assert => "assert",
            Keyword::Requires => "requires",
            Keyword::Ensures => "ensures",
            Keyword::True => "true",
            Keyword::False => "false",
            Keyword::Emit => "emit",
            Keyword::Oversample => "oversample",
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Tok {
    Ident(String),
    Number {
        value: f64,
        is_int: bool,
        unit: Option<UnitSuffix>,
    },
    Str(String),
    Kw(Keyword),
    LParen,
    RParen,
    LBrace,
    RBrace,
    LBracket,
    RBracket,
    Comma,
    Colon,
    Semi,
    Dot,
    DotDot,
    Arrow,
    FatArrow,
    Plus,
    Minus,
    Star,
    Slash,
    Percent,
    EqEq,
    NotEq,
    Lt,
    Le,
    Gt,
    Ge,
    AndAnd,
    OrOr,
    Bang,
    Assign,
    PlusAssign,
    MinusAssign,
    StarAssign,
    SlashAssign,
    Eof,
}

impl Tok {
    pub fn describe(&self) -> String {
        match self {
            Tok::Ident(name) => format!("`{name}`"),
            Tok::Number { .. } => "a number".into(),
            Tok::Str(_) => "a string".into(),
            Tok::Kw(keyword) => format!("`{}`", keyword.text()),
            Tok::Eof => "the end of the file".into(),
            other => format!("`{}`", other.symbol()),
        }
    }

    fn symbol(&self) -> &'static str {
        match self {
            Tok::LParen => "(",
            Tok::RParen => ")",
            Tok::LBrace => "{",
            Tok::RBrace => "}",
            Tok::LBracket => "[",
            Tok::RBracket => "]",
            Tok::Comma => ",",
            Tok::Colon => ":",
            Tok::Semi => ";",
            Tok::Dot => ".",
            Tok::DotDot => "..",
            Tok::Arrow => "->",
            Tok::FatArrow => "=>",
            Tok::Plus => "+",
            Tok::Minus => "-",
            Tok::Star => "*",
            Tok::Slash => "/",
            Tok::Percent => "%",
            Tok::EqEq => "==",
            Tok::NotEq => "!=",
            Tok::Lt => "<",
            Tok::Le => "<=",
            Tok::Gt => ">",
            Tok::Ge => ">=",
            Tok::AndAnd => "&&",
            Tok::OrOr => "||",
            Tok::Bang => "!",
            Tok::Assign => "=",
            Tok::PlusAssign => "+=",
            Tok::MinusAssign => "-=",
            Tok::StarAssign => "*=",
            Tok::SlashAssign => "/=",
            _ => "?",
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Token {
    pub tok: Tok,
    pub span: Span,
    pub newline_before: bool,
}

pub fn lex(file: u32, text: &str) -> Result<Vec<Token>> {
    let bytes = text.as_bytes();
    let mut tokens = Vec::new();
    let mut i = 0;
    let mut newline_before = true;
    while i < bytes.len() {
        let c = bytes[i];
        if c == b'\n' {
            newline_before = true;
            i += 1;
            continue;
        }
        if c.is_ascii_whitespace() {
            i += 1;
            continue;
        }
        if c == b'/' && bytes.get(i + 1) == Some(&b'/') {
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        let start = i;
        let tok = if c.is_ascii_alphabetic() || c == b'_' {
            while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                i += 1;
            }
            let word = &text[start..i];
            Keyword::from_word(word)
                .map(Tok::Kw)
                .unwrap_or_else(|| Tok::Ident(word.to_string()))
        } else if c.is_ascii_digit() {
            let (tok, end) = lex_number(file, text, start)?;
            i = end;
            tok
        } else if c == b'"' {
            let (value, end) = lex_string(file, text, start)?;
            i = end;
            Tok::Str(value)
        } else {
            let two = if i + 1 < bytes.len() {
                &text[i..i + 2]
            } else {
                ""
            };
            let (tok, len) = match two {
                ".." => (Tok::DotDot, 2),
                "->" => (Tok::Arrow, 2),
                "=>" => (Tok::FatArrow, 2),
                "==" => (Tok::EqEq, 2),
                "!=" => (Tok::NotEq, 2),
                "<=" => (Tok::Le, 2),
                ">=" => (Tok::Ge, 2),
                "&&" => (Tok::AndAnd, 2),
                "||" => (Tok::OrOr, 2),
                "+=" => (Tok::PlusAssign, 2),
                "-=" => (Tok::MinusAssign, 2),
                "*=" => (Tok::StarAssign, 2),
                "/=" => (Tok::SlashAssign, 2),
                _ => {
                    let single = match c {
                        b'(' => Tok::LParen,
                        b')' => Tok::RParen,
                        b'{' => Tok::LBrace,
                        b'}' => Tok::RBrace,
                        b'[' => Tok::LBracket,
                        b']' => Tok::RBracket,
                        b',' => Tok::Comma,
                        b':' => Tok::Colon,
                        b';' => Tok::Semi,
                        b'.' => Tok::Dot,
                        b'+' => Tok::Plus,
                        b'-' => Tok::Minus,
                        b'*' => Tok::Star,
                        b'/' => Tok::Slash,
                        b'%' => Tok::Percent,
                        b'<' => Tok::Lt,
                        b'>' => Tok::Gt,
                        b'!' => Tok::Bang,
                        b'=' => Tok::Assign,
                        _ => {
                            let ch = text[i..].chars().next().unwrap_or('?');
                            return Err(Diagnostic::error(
                                "E0001",
                                format!("unexpected character `{ch}`"),
                                Span::new(file, i, i + ch.len_utf8()),
                            )
                            .label("not part of the language"));
                        }
                    };
                    (single, 1)
                }
            };
            i += len;
            tok
        };
        tokens.push(Token {
            tok,
            span: Span::new(file, start, i),
            newline_before,
        });
        newline_before = false;
    }
    tokens.push(Token {
        tok: Tok::Eof,
        span: Span::new(file, text.len(), text.len()),
        newline_before: true,
    });
    Ok(tokens)
}

fn lex_number(file: u32, text: &str, start: usize) -> Result<(Tok, usize)> {
    let bytes = text.as_bytes();
    let mut i = start;
    let mut is_int = true;
    while i < bytes.len() && bytes[i].is_ascii_digit() {
        i += 1;
    }
    if i + 1 < bytes.len() && bytes[i] == b'.' && bytes[i + 1].is_ascii_digit() {
        is_int = false;
        i += 1;
        while i < bytes.len() && bytes[i].is_ascii_digit() {
            i += 1;
        }
    }
    if i < bytes.len() && (bytes[i] == b'e' || bytes[i] == b'E') {
        let mut j = i + 1;
        if j < bytes.len() && (bytes[j] == b'+' || bytes[j] == b'-') {
            j += 1;
        }
        if j < bytes.len() && bytes[j].is_ascii_digit() {
            is_int = false;
            i = j;
            while i < bytes.len() && bytes[i].is_ascii_digit() {
                i += 1;
            }
        }
    }
    let number_end = i;
    let value: f64 = text[start..number_end].parse().map_err(|_| {
        Diagnostic::error(
            "E0002",
            "malformed number",
            Span::new(file, start, number_end),
        )
    })?;
    while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
        i += 1;
    }
    let suffix = &text[number_end..i];
    if suffix.is_empty() {
        return Ok((
            Tok::Number {
                value,
                is_int,
                unit: None,
            },
            i,
        ));
    }
    match UnitSuffix::from_suffix(suffix) {
        Some(unit) => Ok((
            Tok::Number {
                value,
                is_int: false,
                unit: Some(unit),
            },
            i,
        )),
        None => {
            let mut diagnostic = Diagnostic::error(
                "E0003",
                format!("unknown unit `{suffix}`"),
                Span::new(file, number_end, i),
            )
            .label("not a unit");
            if let Some(near) =
                crate::diagnostics::closest(suffix, UnitSuffix::ALL.iter().map(|u| u.suffix()))
            {
                diagnostic = diagnostic.help(format!(
                    "did you mean `{}{near}`?",
                    &text[start..number_end]
                ));
            } else {
                diagnostic = diagnostic.help("units are Hz, kHz, ms, s, dB, st, ct, beat and bar");
            }
            Err(diagnostic)
        }
    }
}

fn lex_string(file: u32, text: &str, start: usize) -> Result<(String, usize)> {
    let mut value = String::new();
    let mut chars = text[start + 1..].char_indices();
    while let Some((offset, ch)) = chars.next() {
        match ch {
            '"' => return Ok((value, start + 1 + offset + 1)),
            '\\' => match chars.next() {
                Some((_, 'n')) => value.push('\n'),
                Some((_, '"')) => value.push('"'),
                Some((_, '\\')) => value.push('\\'),
                _ => {
                    return Err(Diagnostic::error(
                        "E0004",
                        "unknown escape in string",
                        Span::new(file, start + 1 + offset, start + 2 + offset),
                    ));
                }
            },
            '\n' => break,
            other => value.push(other),
        }
    }
    Err(Diagnostic::error(
        "E0005",
        "string is not closed",
        Span::new(file, start, start + 1),
    )
    .label("this string needs a closing `\"` on the same line"))
}
