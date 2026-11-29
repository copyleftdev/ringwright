//! Minimal ISO 10303-21 (Part 21) clear-text parser.

use crate::{Res, StepError};
use std::collections::HashMap;

#[derive(Debug, Clone, PartialEq)]
pub enum Val {
    Num(f64),
    Str(String),
    Enum(String),
    Ref(u64),
    Null,
    Star,
    List(Vec<Val>),
    Typed(String, Vec<Val>),
}

impl Val {
    pub fn as_ref_id(&self) -> Option<u64> {
        match self {
            Val::Ref(r) => Some(*r),
            _ => None,
        }
    }
    pub fn as_num(&self) -> Option<f64> {
        match self {
            Val::Num(n) => Some(*n),
            _ => None,
        }
    }
    pub fn as_list(&self) -> Option<&[Val]> {
        match self {
            Val::List(l) => Some(l),
            _ => None,
        }
    }
    pub fn as_refs(&self) -> Option<Vec<u64>> {
        self.as_list()?.iter().map(Val::as_ref_id).collect()
    }
    pub fn as_nums(&self) -> Option<Vec<f64>> {
        self.as_list()?.iter().map(Val::as_num).collect()
    }
    pub fn as_bool(&self) -> Option<bool> {
        match self {
            Val::Enum(e) if e == "T" => Some(true),
            Val::Enum(e) if e == "F" => Some(false),
            _ => None,
        }
    }
}

/// One data instance. A simple instance has a single part; a complex instance
/// (`#1 = ( A(...) B(...) );`) has several.
#[derive(Debug, Clone)]
pub struct Instance {
    pub parts: Vec<(String, Vec<Val>)>,
}

impl Instance {
    pub fn part(&self, name: &str) -> Option<&Vec<Val>> {
        self.parts.iter().find(|(n, _)| n == name).map(|(_, a)| a)
    }
}

#[derive(Debug, Clone, Default)]
pub struct StepFile {
    pub schema: Vec<String>,
    pub data: HashMap<u64, Instance>,
}

impl StepFile {
    pub fn get(&self, id: u64) -> Res<&Instance> {
        self.data.get(&id).ok_or_else(|| StepError::Missing(format!("#{id}")))
    }
    pub fn ids_with(&self, name: &str) -> Vec<u64> {
        let mut ids: Vec<u64> =
            self.data.iter().filter(|(_, i)| i.part(name).is_some()).map(|(k, _)| *k).collect();
        ids.sort_unstable();
        ids
    }
    pub fn arg_ref(&self, id: u64, part: &str, index: usize) -> Res<u64> {
        self.get(id)?.part(part).and_then(|a| a.get(index)).and_then(Val::as_ref_id).ok_or_else(
            || StepError::Parse(format!("#{id} {part} argument {index} is not a reference")),
        )
    }
}

#[derive(Debug, Clone, PartialEq)]
enum Tok {
    Hash(u64),
    Ident(String),
    Num(f64),
    Str(String),
    Enum(String),
    Dollar,
    Star,
    LParen,
    RParen,
    Comma,
    Eq,
    Semi,
}

/// Bytes of exchange file the reader accepts.
pub const INPUT_BYTES_MAX: usize = 256 << 20;
/// Parenthesised lists inside one another in a single instance.
pub const NESTING_MAX: usize = 64;

struct Lexer<'a> {
    src: &'a str,
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> Lexer<'a> {
    fn peek(&self, ahead: usize) -> Option<u8> {
        self.bytes.get(self.pos + ahead).copied()
    }

    /// The text from `start` to the current position.
    fn text(&self, start: usize) -> Res<&'a str> {
        self.src
            .get(start..self.pos)
            .ok_or_else(|| StepError::Parse("token splits a character".into()))
    }

    /// Advances while `keep` holds and returns the text consumed.
    fn run(&mut self, keep: impl Fn(u8) -> bool) -> Res<&'a str> {
        let start = self.pos;
        while self.peek(0).is_some_and(&keep) {
            self.pos += 1;
        }
        self.text(start)
    }

    fn comment(&mut self) -> Res<()> {
        let rest = self.src.get(self.pos + 2..).unwrap_or("");
        let end = rest.find("*/").ok_or_else(|| StepError::Parse("unterminated comment".into()))?;
        self.pos += end + 4;
        Ok(())
    }

    /// A quoted string; a doubled quote stands for one quote.
    fn string(&mut self) -> Res<Tok> {
        let unterminated = || StepError::Parse("unterminated string".into());
        let mut out = String::new();
        self.pos += 1;
        // Each pass consumes at least the quote it stops on.
        loop {
            let rest = self.src.get(self.pos..).ok_or_else(unterminated)?;
            let end = rest.find('\'').ok_or_else(unterminated)?;
            out.push_str(rest.get(..end).ok_or_else(unterminated)?);
            self.pos += end + 1;
            if self.peek(0) != Some(b'\'') {
                return Ok(Tok::Str(out));
            }
            out.push('\'');
            self.pos += 1;
        }
    }

    fn enumeration(&mut self) -> Res<Tok> {
        self.pos += 1;
        let name = self.run(|c| c != b'.')?.to_string();
        if self.peek(0) != Some(b'.') {
            return Err(StepError::Parse("unterminated enumeration".into()));
        }
        self.pos += 1;
        Ok(Tok::Enum(name))
    }

    fn number(&mut self) -> Res<Tok> {
        let start = self.pos;
        self.pos += 1;
        while let Some(d) = self.peek(0) {
            let after_exponent = matches!(self.bytes.get(self.pos - 1), Some(b'E' | b'e'));
            let sign = (d == b'+' || d == b'-') && after_exponent;
            if !(d.is_ascii_digit() || d == b'.' || d == b'E' || d == b'e' || sign) {
                break;
            }
            self.pos += 1;
        }
        let text = self.text(start)?;
        let value: f64 =
            text.parse().map_err(|_| StepError::Parse(format!("bad number {text:?}")))?;
        if !value.is_finite() {
            return Err(StepError::Parse(format!("number {text:?} is out of range")));
        }
        Ok(Tok::Num(value))
    }

    fn instance_id(&mut self) -> Res<Tok> {
        self.pos += 1;
        let digits = self.run(|c| c.is_ascii_digit())?;
        digits
            .parse()
            .map(Tok::Hash)
            .map_err(|_| StepError::Parse(format!("bad instance id #{digits}")))
    }

    fn punctuation(&mut self, tok: Tok) -> Res<Tok> {
        self.pos += 1;
        Ok(tok)
    }

    /// The next token, or `None` at the end of input.
    fn next(&mut self) -> Res<Option<Tok>> {
        while let Some(c) = self.peek(0) {
            match c {
                b' ' | b'\t' | b'\r' | b'\n' => self.pos += 1,
                b'/' if self.peek(1) == Some(b'*') => self.comment()?,
                _ => break,
            }
        }
        let Some(c) = self.peek(0) else { return Ok(None) };
        let tok = match c {
            b'(' => self.punctuation(Tok::LParen),
            b')' => self.punctuation(Tok::RParen),
            b',' => self.punctuation(Tok::Comma),
            b'=' => self.punctuation(Tok::Eq),
            b';' => self.punctuation(Tok::Semi),
            b'$' => self.punctuation(Tok::Dollar),
            b'*' => self.punctuation(Tok::Star),
            b'#' => self.instance_id(),
            b'\'' => self.string(),
            b'.' if self.peek(1).is_some_and(|d| d.is_ascii_alphabetic()) => self.enumeration(),
            b'+' | b'-' | b'.' | b'0'..=b'9' => self.number(),
            c if c.is_ascii_alphabetic() || c == b'_' => self
                .run(|d| d.is_ascii_alphanumeric() || d == b'_' || d == b'-')
                .map(|name| Tok::Ident(name.to_string())),
            other => Err(StepError::Parse(format!("unexpected character {:?}", other as char))),
        }?;
        Ok(Some(tok))
    }
}

fn tokenize(src: &str) -> Res<Vec<Tok>> {
    let mut lexer = Lexer { src, bytes: src.as_bytes(), pos: 0 };
    let mut out = Vec::new();
    let mut before = 0;
    while let Some(tok) = lexer.next()? {
        assert!(lexer.pos > before, "the lexer always advances");
        before = lexer.pos;
        out.push(tok);
    }
    Ok(out)
}

/// A list under construction: a plain `(…)` or a typed `NAME(…)`.
struct Frame {
    name: Option<String>,
    items: Vec<Val>,
}

/// Where the parser is inside an argument list.
#[derive(PartialEq)]
enum Expecting {
    /// Just after `(`: a value, or `)` for an empty list.
    ValueOrClose,
    /// Just after `,`: a value.
    Value,
    /// Just after a value: `,` or `)`.
    CommaOrClose,
}

struct Cursor {
    toks: Vec<Tok>,
    pos: usize,
}

impl Cursor {
    fn peek(&self) -> Option<&Tok> {
        self.toks.get(self.pos)
    }
    fn next(&mut self) -> Res<Tok> {
        let t = self
            .toks
            .get(self.pos)
            .cloned()
            .ok_or_else(|| StepError::Parse("unexpected end of section".into()))?;
        self.pos += 1;
        Ok(t)
    }
    fn expect(&mut self, t: Tok) -> Res<()> {
        let got = self.next()?;
        if got == t {
            Ok(())
        } else {
            Err(StepError::Parse(format!("expected {t:?}, found {got:?}")))
        }
    }

    fn open(&mut self, stack: &mut Vec<Frame>, name: Option<String>) -> Res<()> {
        if name.is_some() {
            self.expect(Tok::LParen)?;
        }
        if stack.len() >= NESTING_MAX {
            return Err(StepError::Unsupported(format!("lists nested deeper than {NESTING_MAX}")));
        }
        stack.push(Frame { name, items: Vec::new() });
        Ok(())
    }

    /// One parenthesised argument list, with any lists nested inside it. The
    /// nesting is held on an explicit stack, so depth costs heap, not call
    /// stack, and is bounded by `NESTING_MAX`.
    fn args(&mut self) -> Res<Vec<Val>> {
        self.expect(Tok::LParen)?;
        let mut stack = vec![Frame { name: None, items: Vec::new() }];
        let mut state = Expecting::ValueOrClose;
        loop {
            let tok = self.next()?;
            let value = match (tok, &state) {
                (Tok::Comma, Expecting::CommaOrClose) => {
                    state = Expecting::Value;
                    continue;
                }
                (Tok::RParen, Expecting::ValueOrClose | Expecting::CommaOrClose) => {
                    let Some(done) = stack.pop() else {
                        return Err(StepError::Parse("unbalanced )".into()));
                    };
                    if stack.is_empty() {
                        return Ok(done.items);
                    }
                    match done.name {
                        Some(name) => Val::Typed(name, done.items),
                        None => Val::List(done.items),
                    }
                }
                (tok, Expecting::CommaOrClose) => {
                    return Err(StepError::Parse(format!(
                        "expected , or ) in argument list, found {tok:?}"
                    )))
                }
                (Tok::LParen, _) => {
                    self.open(&mut stack, None)?;
                    state = Expecting::ValueOrClose;
                    continue;
                }
                (Tok::Ident(name), _) => {
                    self.open(&mut stack, Some(name))?;
                    state = Expecting::ValueOrClose;
                    continue;
                }
                (Tok::Num(n), _) => Val::Num(n),
                (Tok::Str(s), _) => Val::Str(s),
                (Tok::Enum(e), _) => Val::Enum(e),
                (Tok::Hash(r), _) => Val::Ref(r),
                (Tok::Dollar, _) => Val::Null,
                (Tok::Star, _) => Val::Star,
                (other, _) => {
                    return Err(StepError::Parse(format!("unexpected token {other:?} in value")))
                }
            };
            match stack.last_mut() {
                Some(frame) => frame.items.push(value),
                None => return Err(StepError::Parse("value outside a list".into())),
            }
            state = Expecting::CommaOrClose;
        }
    }

    fn part(&mut self) -> Res<(String, Vec<Val>)> {
        match self.next()? {
            Tok::Ident(name) => Ok((name, self.args()?)),
            other => Err(StepError::Parse(format!("expected entity name, found {other:?}"))),
        }
    }

    /// `NAME(…)`, or the complex form `( A(…) B(…) )`.
    fn instance(&mut self) -> Res<Instance> {
        if self.peek() != Some(&Tok::LParen) {
            return Ok(Instance { parts: vec![self.part()?] });
        }
        self.pos += 1;
        let mut parts = Vec::new();
        while self.peek() != Some(&Tok::RParen) {
            parts.push(self.part()?);
        }
        self.pos += 1;
        Ok(Instance { parts })
    }
}

fn section<'a>(text: &'a str, start: &str) -> Res<&'a str> {
    let missing = || StepError::Parse(format!("no {start} section"));
    let from = text.find(start).ok_or_else(missing)? + start.len();
    let rest = text.get(from..).ok_or_else(missing)?;
    let end = rest
        .find("ENDSEC;")
        .ok_or_else(|| StepError::Parse(format!("{start} section not terminated")))?;
    rest.get(..end).ok_or_else(missing)
}

fn header(text: &str) -> Res<Vec<String>> {
    let mut schema = Vec::new();
    let mut cur = Cursor { toks: tokenize(section(text, "HEADER;")?)?, pos: 0 };
    while cur.peek().is_some() {
        let inst = cur.instance()?;
        cur.expect(Tok::Semi)?;
        if let Some(list) = inst.part("FILE_SCHEMA").and_then(|a| a.first()).and_then(Val::as_list)
        {
            schema = list
                .iter()
                .filter_map(|v| match v {
                    Val::Str(s) => Some(s.clone()),
                    _ => None,
                })
                .collect();
        }
    }
    Ok(schema)
}

pub fn parse(text: &str) -> Res<StepFile> {
    if text.len() > INPUT_BYTES_MAX {
        return Err(StepError::Unsupported(format!(
            "file is {} bytes, above the limit of {INPUT_BYTES_MAX}",
            text.len()
        )));
    }
    if !text.trim_start().starts_with("ISO-10303-21;") {
        return Err(StepError::Parse("not an ISO-10303-21 exchange file".into()));
    }
    let mut file = StepFile { schema: header(text)?, data: HashMap::new() };

    let mut cur = Cursor { toks: tokenize(section(text, "DATA;")?)?, pos: 0 };
    while cur.peek().is_some() {
        let id = match cur.next()? {
            Tok::Hash(id) => id,
            other => {
                return Err(StepError::Parse(format!("expected instance id, found {other:?}")))
            }
        };
        cur.expect(Tok::Eq)?;
        let inst = cur.instance()?;
        cur.expect(Tok::Semi)?;
        if file.data.insert(id, inst).is_some() {
            return Err(StepError::Parse(format!("duplicate instance #{id}")));
        }
    }
    Ok(file)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_simple_and_complex_instances() {
        let text = "ISO-10303-21;\nHEADER;\nFILE_SCHEMA(('AUTOMOTIVE_DESIGN'));\nENDSEC;\nDATA;\n\
            #1 = CARTESIAN_POINT('it''s', (1., -2.5E-1, 3));\n\
            #2 = ( LENGTH_UNIT() NAMED_UNIT(*) SI_UNIT(.MILLI.,.METRE.) ); /* c */\n\
            #3 = ORIENTED_EDGE('', *, *, #1, .T.);\nENDSEC;\nEND-ISO-10303-21;\n";
        let f = parse(text).unwrap();
        assert_eq!(f.schema, vec!["AUTOMOTIVE_DESIGN"]);
        let p = f.get(1).unwrap().part("CARTESIAN_POINT").unwrap();
        assert_eq!(p[0], Val::Str("it's".into()));
        assert_eq!(p[1].as_nums().unwrap(), vec![1.0, -0.25, 3.0]);
        assert_eq!(f.get(2).unwrap().parts.len(), 3);
        assert_eq!(f.get(3).unwrap().part("ORIENTED_EDGE").unwrap()[4].as_bool(), Some(true));
    }

    fn wrap(data: &str) -> String {
        let header = "ISO-10303-21;\nHEADER;\nFILE_SCHEMA(('X'));\nENDSEC;";
        format!("{header}\nDATA;\n{data}\nENDSEC;\nEND-ISO-10303-21;\n")
    }

    #[test]
    fn nested_lists_and_typed_values_parse_without_recursion() {
        let f = parse(&wrap("#1 = A((1.,(2.,3.)),LENGTH_MEASURE(4.),(),$);")).unwrap();
        let a = f.get(1).unwrap().part("A").unwrap();
        assert_eq!(
            a[0],
            Val::List(vec![Val::Num(1.0), Val::List(vec![Val::Num(2.0), Val::Num(3.0)])])
        );
        assert_eq!(a[1], Val::Typed("LENGTH_MEASURE".into(), vec![Val::Num(4.0)]));
        assert_eq!((&a[2], &a[3]), (&Val::List(vec![]), &Val::Null));
    }

    #[test]
    fn nesting_is_bounded() {
        let nest = |n: usize| wrap(&format!("#1 = A({}1.{});", "(".repeat(n), ")".repeat(n)));
        assert!(parse(&nest(NESTING_MAX - 1)).is_ok());
        assert!(matches!(parse(&nest(NESTING_MAX)), Err(StepError::Unsupported(_))));
        // Far beyond what a recursive parser's stack would survive.
        assert!(matches!(parse(&nest(1_000_000)), Err(StepError::Unsupported(_))));
    }

    #[test]
    fn malformed_input_is_an_error_never_a_panic() {
        for bad in [
            "#1 = A(;",
            "#1 = A(1.,);",
            "#1 = A(1. 2.);",
            "#1 = A);",
            "#1 = A(1.));",
            "#1 = (A(1.);",
            "#1 = A('open);",
            "#1 = A(.T);",
            "#1 = A(1e999);",
            "#1 A();",
            "#x = A();",
            "#1 = A(#);",
            "#1 = A(B);",
            "#1 = A(/* open);",
            "#1 = A('caf\u{e9}'), #2;",
            "#1 = A(); #1 = A();",
        ] {
            assert!(parse(&wrap(bad)).is_err(), "{bad:?} should be rejected");
        }
        assert!(parse("").is_err());
        assert!(parse("ISO-10303-21;").is_err());
        assert!(parse("ISO-10303-21;HEADER;ENDSEC;").is_err());
    }

    #[test]
    fn strings_keep_non_ascii_text_and_doubled_quotes() {
        let f = parse(&wrap("#1 = A('caf\u{e9} ''x''');")).unwrap();
        assert_eq!(f.get(1).unwrap().part("A").unwrap()[0], Val::Str("caf\u{e9} 'x'".into()));
    }
}
