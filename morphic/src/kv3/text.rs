//! KV3 text, the editable source form of a KV3 resource.
//!
//! [`write`] prints a lossless [`Node`] tree the way Valve's sources (and VRF's
//! decompiler) lay it out, value flags included (`resource:"..."`), and
//! [`parse`] reads such text back. Text carries no wire widths or typed-array
//! framing, so parsed numbers come back as `INT64` / `UINT64` / `DOUBLE` and
//! arrays as generic `ARRAY`: what resourcecompiler takes as input, and exactly
//! what [`canonical`] turns a binary tree into, so
//! `parse(&write(n, ..))?.root == canonical(n)` for any NaN-free tree.

use super::node;
use super::wire::{Node, Val};
use super::Format;
use std::fmt::Write as _;

/// The KV3 text encoding GUID every header names.
pub const ENCODING: &str = "e21c7f3c-8a33-41c5-9977-a76d3a32aa0d";

const FLAGS: [(u8, &str); 5] = [
    (1, "resource"),
    (2, "resource_name"),
    (3, "panorama"),
    (4, "soundevent"),
    (5, "subclass"),
];

const BLOB_ROW: usize = 32;

/// A parsed KV3 text file.
#[derive(Debug, Clone, PartialEq)]
pub struct Parsed {
    /// The header's format name (`vpcf66`, `generic`, ...).
    pub format_name: String,
    pub format: Format,
    pub root: Node,
}

#[derive(Debug, thiserror::Error)]
#[error("KV3 text line {line}, column {column}: {message}")]
pub struct ParseError {
    pub line: usize,
    pub column: usize,
    pub message: String,
}

/// Print `root` as KV3 text under a header naming `format`.
#[must_use]
pub fn write(root: &Node, format: Format, format_name: &str) -> String {
    let mut out = format!(
        "<!-- kv3 encoding:text:version{{{ENCODING}}} format:{format_name}:version{{{}}} -->\n",
        format.guid()
    );
    write_value(&mut out, root.tag, root.flag, &root.val, 0);
    out.push('\n');
    out
}

/// Parse KV3 text (header line included) back into a node tree.
///
/// # Errors
/// Fails on a missing or malformed header, a syntax error, or an unknown value
/// flag, with the line and column of the problem.
pub fn parse(text: &str) -> Result<Parsed, ParseError> {
    let mut p = Parser { src: text, pos: 0 };
    let (format_name, format) = p.header()?;
    let root = p.value()?;
    p.skip_ws()?;
    if p.pos < p.src.len() {
        return Err(p.err("trailing content after the root value"));
    }
    Ok(Parsed {
        format_name,
        format,
        root,
    })
}

/// The tree [`parse`] would return for [`write`]'s text of `n`: implied and
/// narrow tags widened, typed arrays made generic, empty flags dropped.
#[must_use]
pub fn canonical(n: &Node) -> Node {
    canonical_val(n.tag, n.flag, &n.val)
}

#[allow(clippy::wildcard_imports)]
fn canonical_val(tag: u8, flag: Option<u8>, val: &Val) -> Node {
    use node::*;
    let flag = flag.filter(|f| *f != 0);
    let (tag, val) = match val {
        Val::Implied => match tag {
            BOOLEAN_TRUE => (BOOLEAN_TRUE, Val::Implied),
            BOOLEAN_FALSE => (BOOLEAN_FALSE, Val::Implied),
            INT64_ZERO | UINT32_ZERO => (INT64, Val::Int(0)),
            INT64_ONE | UINT32_ONE => (INT64, Val::Int(1)),
            DOUBLE_ZERO => (DOUBLE, Val::F64(0.0)),
            DOUBLE_ONE => (DOUBLE, Val::F64(1.0)),
            _ => (NULL, Val::Implied),
        },
        Val::Bool(b) if *b == 1 => (BOOLEAN_TRUE, Val::Implied),
        Val::Bool(_) => (BOOLEAN_FALSE, Val::Implied),
        Val::Int(i) => (INT64, Val::Int(*i)),
        Val::UInt(u) => match i64::try_from(*u) {
            Ok(i) => (INT64, Val::Int(i)),
            Err(_) => (UINT64, Val::UInt(*u)),
        },
        Val::F32(f) => (DOUBLE, Val::F64(f64::from(*f))),
        Val::F64(d) => (DOUBLE, Val::F64(*d)),
        Val::String(s) => (STRING, Val::String(s.clone())),
        Val::Blob(b) => (BINARY_BLOB, Val::Blob(b.clone())),
        Val::Array(items) => (ARRAY, Val::Array(items.iter().map(canonical).collect())),
        Val::Typed {
            sub,
            sub_flag,
            items,
        } => (
            ARRAY,
            Val::Array(
                items
                    .iter()
                    .map(|v| canonical_val(*sub, *sub_flag, v))
                    .collect(),
            ),
        ),
        Val::Object(m) => (
            OBJECT,
            Val::Object(m.iter().map(|(k, n)| (k.clone(), canonical(n))).collect()),
        ),
    };
    Node { tag, flag, val }
}

// --- writer -----------------------------------------------------------------

fn indent(out: &mut String, level: usize) {
    for _ in 0..level {
        out.push('\t');
    }
}

fn elements(val: &Val) -> Option<Vec<(u8, Option<u8>, &Val)>> {
    match val {
        Val::Array(items) => Some(items.iter().map(|n| (n.tag, n.flag, &n.val)).collect()),
        Val::Typed {
            sub,
            sub_flag,
            items,
        } => Some(items.iter().map(|v| (*sub, *sub_flag, v)).collect()),
        _ => None,
    }
}

/// Objects, and arrays holding anything but inline scalars, span lines.
fn is_block(val: &Val) -> bool {
    match val {
        Val::Object(_) => true,
        Val::Blob(b) => b.len() > BLOB_ROW,
        _ => elements(val).is_some_and(|els| {
            els.iter()
                .any(|(_, _, v)| is_block(v) || elements(v).is_some())
        }),
    }
}

fn write_value(out: &mut String, tag: u8, flag: Option<u8>, val: &Val, level: usize) {
    if let Some((_, name)) = flag.and_then(|f| FLAGS.iter().find(|(c, _)| *c == f)) {
        out.push_str(name);
        out.push(':');
    }
    match val {
        Val::Object(members) => {
            out.push_str("{\n");
            for (key, n) in members {
                indent(out, level + 1);
                write_key(out, key);
                out.push_str(" = ");
                if is_block(&n.val) {
                    out.push('\n');
                    indent(out, level + 1);
                }
                write_value(out, n.tag, n.flag, &n.val, level + 1);
                out.push('\n');
            }
            indent(out, level);
            out.push('}');
        }
        Val::Blob(bytes) => write_blob(out, bytes, level),
        _ => {
            if let Some(els) = elements(val) {
                write_array(out, val, &els, level);
            } else {
                write_scalar(out, tag, val);
            }
        }
    }
}

fn write_array(out: &mut String, val: &Val, els: &[(u8, Option<u8>, &Val)], level: usize) {
    if els.is_empty() {
        out.push_str("[  ]");
    } else if is_block(val) {
        out.push_str("[\n");
        for (t, f, v) in els {
            indent(out, level + 1);
            write_value(out, *t, *f, v, level + 1);
            out.push_str(",\n");
        }
        indent(out, level);
        out.push(']');
    } else {
        out.push_str("[ ");
        for (i, (t, f, v)) in els.iter().enumerate() {
            if i > 0 {
                out.push_str(", ");
            }
            write_value(out, *t, *f, v, level);
        }
        out.push_str(" ]");
    }
}

fn write_blob(out: &mut String, bytes: &[u8], level: usize) {
    if bytes.len() <= BLOB_ROW {
        out.push_str("#[ ");
        for b in bytes {
            let _ = write!(out, "{b:02x} ");
        }
        out.push(']');
        return;
    }
    out.push_str("#[\n");
    for row in bytes.chunks(BLOB_ROW) {
        indent(out, level + 1);
        for (i, b) in row.iter().enumerate() {
            if i > 0 {
                out.push(' ');
            }
            let _ = write!(out, "{b:02x}");
        }
        out.push('\n');
    }
    indent(out, level);
    out.push(']');
}

fn write_key(out: &mut String, key: &str) {
    if is_ident(key) {
        out.push_str(key);
    } else {
        write_quoted(out, key);
    }
}

fn is_ident(s: &str) -> bool {
    let mut chars = s.chars();
    chars
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
        && !matches!(s, "true" | "false" | "null" | "nan" | "inf")
}

#[allow(clippy::wildcard_imports)]
fn write_scalar(out: &mut String, tag: u8, val: &Val) {
    use node::*;
    match val {
        Val::Implied => out.push_str(match tag {
            BOOLEAN_TRUE => "true",
            BOOLEAN_FALSE => "false",
            INT64_ZERO | UINT32_ZERO => "0",
            INT64_ONE | UINT32_ONE => "1",
            DOUBLE_ZERO => "0.0",
            DOUBLE_ONE => "1.0",
            _ => "null",
        }),
        Val::Bool(b) => out.push_str(if *b == 1 { "true" } else { "false" }),
        Val::Int(i) => {
            let _ = write!(out, "{i}");
        }
        Val::UInt(u) => {
            let _ = write!(out, "{u}");
        }
        Val::F32(f) => write_double(out, f64::from(*f)),
        Val::F64(d) => write_double(out, *d),
        Val::String(s) => write_string(out, s),
        Val::Blob(_) | Val::Array(_) | Val::Typed { .. } | Val::Object(_) => {
            unreachable!("containers are written by write_value")
        }
    }
}

/// Shortest text that reads back to the same bits; never an exponent, always a
/// decimal point, so it parses as a double.
fn write_double(out: &mut String, d: f64) {
    if d.is_nan() {
        out.push_str("nan");
    } else if d.is_infinite() {
        out.push_str(if d > 0.0 { "inf" } else { "-inf" });
    } else {
        let start = out.len();
        let _ = write!(out, "{d}");
        if !out[start..].contains('.') {
            out.push_str(".0");
        }
    }
}

fn write_string(out: &mut String, s: &str) {
    if s.contains('\n') && !s.contains("\"\"\"") && !s.ends_with('\r') {
        out.push_str("\"\"\"\n");
        out.push_str(s);
        out.push_str("\n\"\"\"");
    } else {
        write_quoted(out, s);
    }
}

fn write_quoted(out: &mut String, s: &str) {
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            c => out.push(c),
        }
    }
    out.push('"');
}

// --- parser -----------------------------------------------------------------

struct Parser<'a> {
    src: &'a str,
    pos: usize,
}

impl<'a> Parser<'a> {
    fn err(&self, message: impl Into<String>) -> ParseError {
        let before = &self.src[..self.pos];
        let line = before.matches('\n').count() + 1;
        let column = before.len() - before.rfind('\n').map_or(0, |i| i + 1) + 1;
        ParseError {
            line,
            column,
            message: message.into(),
        }
    }

    fn rest(&self) -> &'a str {
        &self.src[self.pos..]
    }

    fn peek(&self) -> Option<u8> {
        self.src.as_bytes().get(self.pos).copied()
    }

    fn skip_ws(&mut self) -> Result<(), ParseError> {
        loop {
            let rest = self.rest();
            let trimmed = rest.trim_start();
            self.pos += rest.len() - trimmed.len();
            if trimmed.starts_with("//") {
                self.pos += trimmed.find('\n').unwrap_or(trimmed.len());
            } else if trimmed.starts_with("/*") {
                let end = trimmed
                    .find("*/")
                    .ok_or_else(|| self.err("unterminated /* comment"))?;
                self.pos += end + 2;
            } else {
                return Ok(());
            }
        }
    }

    fn expect(&mut self, c: u8) -> Result<(), ParseError> {
        self.skip_ws()?;
        if self.peek() == Some(c) {
            self.pos += 1;
            Ok(())
        } else {
            Err(self.err(format!("expected '{}'", c as char)))
        }
    }

    fn header(&mut self) -> Result<(String, Format), ParseError> {
        let rest = self.rest().trim_start_matches('\u{feff}').trim_start();
        self.pos = self.src.len() - rest.len();
        if !rest.starts_with("<!--") {
            return Err(self.err("missing <!-- kv3 ... --> header"));
        }
        let end = rest
            .find("-->")
            .ok_or_else(|| self.err("unterminated header"))?;
        let header = &rest[4..end];
        let format = header
            .split_whitespace()
            .find_map(|tok| tok.strip_prefix("format:"))
            .ok_or_else(|| self.err("header names no format"))?;
        let (name, version) = format
            .split_once(':')
            .ok_or_else(|| self.err("format is not NAME:version{GUID}"))?;
        let guid = version
            .strip_prefix("version{")
            .and_then(|v| v.strip_suffix('}'))
            .and_then(Format::from_guid)
            .ok_or_else(|| self.err("format version is not a GUID"))?;
        self.pos += end + 3;
        Ok((name.to_string(), guid))
    }

    fn ident(&mut self) -> &'a str {
        let rest = self.rest();
        let len = rest
            .bytes()
            .take_while(|b| b.is_ascii_alphanumeric() || *b == b'_' || *b == b'.')
            .count();
        let start = self.pos;
        self.pos += len;
        &self.src[start..start + len]
    }

    fn value(&mut self) -> Result<Node, ParseError> {
        self.skip_ws()?;
        let start = self.pos;
        if self
            .peek()
            .is_some_and(|b| b.is_ascii_alphabetic() || b == b'_')
        {
            let word = self.ident().to_string();
            if self.peek() == Some(b':') {
                let flag = FLAGS
                    .iter()
                    .find(|(_, n)| *n == word)
                    .map(|(c, _)| *c)
                    .ok_or_else(|| {
                        self.pos = start;
                        self.err(format!("unknown value flag {word:?}"))
                    })?;
                self.pos += 1;
                let mut n = self.value()?;
                n.flag = Some(flag);
                return Ok(n);
            }
            return match word.as_str() {
                "true" => Ok(leaf(node::BOOLEAN_TRUE, Val::Implied)),
                "false" => Ok(leaf(node::BOOLEAN_FALSE, Val::Implied)),
                "null" => Ok(leaf(node::NULL, Val::Implied)),
                "nan" => Ok(leaf(node::DOUBLE, Val::F64(f64::NAN))),
                "inf" => Ok(leaf(node::DOUBLE, Val::F64(f64::INFINITY))),
                _ => {
                    self.pos = start;
                    Err(self.err(format!("unexpected word {word:?}")))
                }
            };
        }
        match self.peek() {
            Some(b'{') => self.object(),
            Some(b'[') => self.array(),
            Some(b'"') => Ok(leaf(node::STRING, Val::String(self.string()?))),
            Some(b'#') if self.rest().starts_with("#[") => self.blob(),
            Some(b'-' | b'+' | b'.' | b'0'..=b'9') => self.number(),
            Some(_) => Err(self.err("expected a value")),
            None => Err(self.err("unexpected end of input")),
        }
    }

    fn object(&mut self) -> Result<Node, ParseError> {
        self.pos += 1;
        let mut members = Vec::new();
        loop {
            self.skip_ws()?;
            match self.peek() {
                Some(b'}') => {
                    self.pos += 1;
                    return Ok(leaf(node::OBJECT, Val::Object(members)));
                }
                Some(b',') => self.pos += 1,
                Some(b'"') => {
                    let key = self.string()?;
                    self.expect(b'=')?;
                    members.push((key, self.value()?));
                }
                Some(b) if b.is_ascii_alphabetic() || b == b'_' => {
                    let key = self.ident().to_string();
                    self.expect(b'=')?;
                    members.push((key, self.value()?));
                }
                Some(_) => return Err(self.err("expected a key or '}'")),
                None => return Err(self.err("unterminated object")),
            }
        }
    }

    fn array(&mut self) -> Result<Node, ParseError> {
        self.pos += 1;
        let mut items = Vec::new();
        loop {
            self.skip_ws()?;
            match self.peek() {
                Some(b']') => {
                    self.pos += 1;
                    return Ok(leaf(node::ARRAY, Val::Array(items)));
                }
                None => return Err(self.err("unterminated array")),
                _ => {}
            }
            items.push(self.value()?);
            self.skip_ws()?;
            match self.peek() {
                Some(b',') => self.pos += 1,
                Some(b']') => {}
                _ => return Err(self.err("expected ',' or ']'")),
            }
        }
    }

    fn blob(&mut self) -> Result<Node, ParseError> {
        self.pos += 2;
        let mut bytes = Vec::new();
        loop {
            self.skip_ws()?;
            if self.peek() == Some(b']') {
                self.pos += 1;
                return Ok(leaf(node::BINARY_BLOB, Val::Blob(bytes)));
            }
            let pair = self
                .rest()
                .get(..2)
                .and_then(|h| u8::from_str_radix(h, 16).ok())
                .ok_or_else(|| self.err("expected a hex byte or ']'"))?;
            bytes.push(pair);
            self.pos += 2;
        }
    }

    fn string(&mut self) -> Result<String, ParseError> {
        if let Some(body) = self.rest().strip_prefix("\"\"\"") {
            let end = body
                .find("\"\"\"")
                .ok_or_else(|| self.err("unterminated \"\"\" string"))?;
            let raw = &body[..end];
            let raw = raw
                .strip_prefix("\r\n")
                .or_else(|| raw.strip_prefix('\n'))
                .unwrap_or(raw);
            let raw = raw
                .strip_suffix("\r\n")
                .or_else(|| raw.strip_suffix('\n'))
                .unwrap_or(raw);
            let s = raw.to_string();
            self.pos += 3 + end + 3;
            return Ok(s);
        }
        self.pos += 1;
        let mut s = String::new();
        let mut chars = self.rest().char_indices();
        while let Some((i, c)) = chars.next() {
            match c {
                '"' => {
                    self.pos += i + 1;
                    return Ok(s);
                }
                '\\' => match chars.next() {
                    Some((_, 'n')) => s.push('\n'),
                    Some((_, 't')) => s.push('\t'),
                    Some((_, 'r')) => s.push('\r'),
                    Some((_, e)) => s.push(e),
                    None => break,
                },
                c => s.push(c),
            }
        }
        Err(self.err("unterminated string"))
    }

    fn number(&mut self) -> Result<Node, ParseError> {
        let start = self.pos;
        let rest = self.rest();
        if rest.starts_with("-inf") {
            self.pos += 4;
            return Ok(leaf(node::DOUBLE, Val::F64(f64::NEG_INFINITY)));
        }
        let len = rest
            .bytes()
            .enumerate()
            .take_while(|(i, b)| {
                b.is_ascii_digit()
                    || matches!(b, b'.' | b'e' | b'E')
                    || (matches!(b, b'-' | b'+')
                        && (*i == 0 || matches!(rest.as_bytes()[i - 1], b'e' | b'E')))
            })
            .count();
        let tok = &rest[..len];
        self.pos += len;
        let bad = |p: &mut Self| {
            p.pos = start;
            p.err(format!("bad number {tok:?}"))
        };
        if tok.contains(['.', 'e', 'E']) {
            return tok
                .parse::<f64>()
                .map(|d| leaf(node::DOUBLE, Val::F64(d)))
                .map_err(|_| bad(self));
        }
        if let Ok(i) = tok.parse::<i64>() {
            return Ok(leaf(node::INT64, Val::Int(i)));
        }
        tok.trim_start_matches('+')
            .parse::<u64>()
            .map(|u| leaf(node::UINT64, Val::UInt(u)))
            .map_err(|_| bad(self))
    }
}

fn leaf(tag: u8, val: Val) -> Node {
    Node {
        tag,
        flag: None,
        val,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use node::*;

    const DONOR: Format = Format([
        0xe4, 0x1b, 0x57, 0xdd, 0x6e, 0x58, 0x41, 0x4f, 0x8b, 0x2d, 0x5b, 0xbc, 0x96, 0x9e, 0x1c,
        0x53,
    ]);

    fn n(tag: u8, val: Val) -> Node {
        Node {
            tag,
            flag: None,
            val,
        }
    }

    fn flagged(flag: u8, mut node: Node) -> Node {
        node.flag = Some(flag);
        node
    }

    fn obj(members: Vec<(&str, Node)>) -> Node {
        n(
            OBJECT,
            Val::Object(
                members
                    .into_iter()
                    .map(|(k, v)| (k.to_string(), v))
                    .collect(),
            ),
        )
    }

    fn s(text: &str) -> Node {
        n(STRING, Val::String(text.to_string()))
    }

    fn every_variant() -> Node {
        obj(vec![
            ("null", n(NULL, Val::Implied)),
            ("t", n(BOOLEAN_TRUE, Val::Implied)),
            ("f", n(BOOLEAN_FALSE, Val::Implied)),
            ("bool_lane_true", n(BOOLEAN, Val::Bool(1))),
            ("bool_lane_false", n(BOOLEAN, Val::Bool(0))),
            ("i0", n(INT64_ZERO, Val::Implied)),
            ("i1", n(INT64_ONE, Val::Implied)),
            ("d0", n(DOUBLE_ZERO, Val::Implied)),
            ("d1", n(DOUBLE_ONE, Val::Implied)),
            ("i32", n(INT32, Val::Int(-5))),
            ("i64_min", n(INT64, Val::Int(i64::MIN))),
            ("u32", n(UINT32, Val::UInt(7))),
            ("u64_max", n(UINT64, Val::UInt(u64::MAX))),
            ("f32", n(FLOAT, Val::F32(0.1))),
            ("neg_zero", n(DOUBLE, Val::F64(-0.0))),
            ("tiny", n(DOUBLE, Val::F64(1e-300))),
            ("huge", n(DOUBLE, Val::F64(1.5e300))),
            ("third", n(DOUBLE, Val::F64(1.0 / 3.0))),
            ("whole", n(DOUBLE, Val::F64(42.0))),
            ("escapes", s(r#"say "hi" in models\heroes\a.vnmclip"#)),
            ("multiline", s("line one\n\tline \"two\"\nline three\n")),
            ("triple_quotes", s("has \"\"\" and\na newline")),
            ("unicode", s("caf\u{e9} \u{2603}")),
            ("empty_string", s("")),
            (
                "blob_short",
                n(BINARY_BLOB, Val::Blob(vec![0, 1, 0xab, 0xff])),
            ),
            ("blob_long", n(BINARY_BLOB, Val::Blob((0..=255).collect()))),
            ("blob_empty", n(BINARY_BLOB, Val::Blob(Vec::new()))),
            ("empty_array", n(ARRAY, Val::Array(Vec::new()))),
            (
                "mixed",
                n(
                    ARRAY,
                    Val::Array(vec![
                        n(INT32, Val::Int(1)),
                        s("two"),
                        n(DOUBLE_ONE, Val::Implied),
                    ]),
                ),
            ),
            (
                "typed_doubles",
                n(
                    ARRAY_TYPE_AUXILIARY_BUFFER,
                    Val::Typed {
                        sub: DOUBLE,
                        sub_flag: None,
                        items: vec![Val::F64(0.5), Val::F64(-2.25)],
                    },
                ),
            ),
            (
                "typed_objects",
                n(
                    ARRAY_TYPE_BYTE_LENGTH,
                    Val::Typed {
                        sub: OBJECT,
                        sub_flag: None,
                        items: vec![Val::Object(vec![("_class".into(), s("C_OP_FadeAndKill"))])],
                    },
                ),
            ),
            (
                "typed_resources",
                n(
                    ARRAY_TYPED,
                    Val::Typed {
                        sub: STRING,
                        sub_flag: Some(1),
                        items: vec![Val::String("materials/a.vmat".into())],
                    },
                ),
            ),
            (
                "nested",
                n(
                    ARRAY,
                    Val::Array(vec![n(ARRAY, Val::Array(vec![n(INT64_ONE, Val::Implied)]))]),
                ),
            ),
            (
                "res",
                flagged(1, s("models/particle/bookworm_horse_knight.vmdl")),
            ),
            ("res_name", flagged(2, s("particles/x.vpcf"))),
            ("pano", flagged(3, s("file://{images}/x.png"))),
            ("snd", flagged(4, s("Hero.Ability.Cast"))),
            ("sub", flagged(5, obj(vec![("_class", s("CFoo"))]))),
            ("flag_zero", flagged(0, s("plain"))),
            ("odd key", n(INT64_ONE, Val::Implied)),
            ("1leading_digit", n(INT64_ONE, Val::Implied)),
            ("true", n(INT64_ONE, Val::Implied)),
            ("dotted.key", n(INT64_ONE, Val::Implied)),
            ("empty_object", obj(Vec::new())),
        ])
    }

    #[test]
    fn every_variant_round_trips_to_its_canonical_form() {
        let root = every_variant();
        let text = write(&root, DONOR, "vpcf");
        let parsed = parse(&text).unwrap_or_else(|e| panic!("{e}\n{text}"));
        assert_eq!(parsed.format, DONOR);
        assert_eq!(parsed.format_name, "vpcf");
        assert_eq!(parsed.root, canonical(&root), "\n{text}");
        assert_eq!(write(&parsed.root, DONOR, "vpcf"), text);
    }

    #[test]
    fn canonical_keeps_text_shapes_and_flags() {
        let c = canonical(&every_variant());
        let get = |k: &str| c.get(k).unwrap();
        assert_eq!(get("i0").val, Val::Int(0));
        assert_eq!(get("u32").tag, INT64);
        assert_eq!(get("u64_max").val, Val::UInt(u64::MAX));
        assert_eq!(get("f32").val, Val::F64(f64::from(0.1f32)));
        assert_eq!(get("bool_lane_true").tag, BOOLEAN_TRUE);
        assert_eq!(get("flag_zero").flag, None);
        assert_eq!(get("sub").flag, Some(5));
        let Val::Array(items) = &get("typed_resources").val else {
            panic!("typed array not made generic")
        };
        assert_eq!(items[0].flag, Some(1));
    }

    #[test]
    fn layout_matches_valve_sources() {
        let root = obj(vec![
            ("_class", s("CParticleSystemDefinition")),
            ("m_nMaxParticles", n(INT32, Val::Int(5))),
            ("m_spline", n(ARRAY, Val::Array(Vec::new()))),
            (
                "m_vDomainMins",
                n(
                    ARRAY_TYPE_AUXILIARY_BUFFER,
                    Val::Typed {
                        sub: DOUBLE,
                        sub_flag: None,
                        items: vec![Val::F64(0.0), Val::F64(0.375)],
                    },
                ),
            ),
            (
                "m_Renderers",
                n(
                    ARRAY_TYPE_BYTE_LENGTH,
                    Val::Typed {
                        sub: OBJECT,
                        sub_flag: None,
                        items: vec![Val::Object(vec![(
                            "m_model".into(),
                            flagged(1, s("models/particle/bookworm_horse_knight.vmdl")),
                        )])],
                    },
                ),
            ),
        ]);
        assert_eq!(
            write(&root, DONOR, "vpcf"),
            "<!-- kv3 encoding:text:version{e21c7f3c-8a33-41c5-9977-a76d3a32aa0d} \
             format:vpcf:version{dd571be4-586e-4f41-8b2d-5bbc969e1c53} -->\n\
             {\n\
             \t_class = \"CParticleSystemDefinition\"\n\
             \tm_nMaxParticles = 5\n\
             \tm_spline = [  ]\n\
             \tm_vDomainMins = [ 0.0, 0.375 ]\n\
             \tm_Renderers = \n\
             \t[\n\
             \t\t{\n\
             \t\t\tm_model = resource:\"models/particle/bookworm_horse_knight.vmdl\"\n\
             \t\t},\n\
             \t]\n\
             }\n"
        );
    }

    #[test]
    fn non_finite_doubles() {
        let root = obj(vec![
            ("nan", n(DOUBLE, Val::F64(f64::NAN))),
            ("inf", n(DOUBLE, Val::F64(f64::INFINITY))),
            ("ninf", n(DOUBLE, Val::F64(f64::NEG_INFINITY))),
        ]);
        let text = write(&root, DONOR, "vpcf");
        assert!(text.contains("\"nan\" = nan") && text.contains("\"inf\" = inf"));
        assert!(text.contains("ninf = -inf"));
        let p = parse(&text).unwrap().root;
        assert!(matches!(p.get("nan").unwrap().val, Val::F64(d) if d.is_nan()));
        assert_eq!(p.get("ninf").unwrap().val, Val::F64(f64::NEG_INFINITY));
    }

    #[test]
    fn reads_hand_written_text() {
        let text =
            "\u{feff}  <!-- kv3 encoding:text:version{e21c7f3c-8a33-41c5-9977-a76d3a32aa0d} \
                    format:generic:version{7412167c-06e9-4698-aff2-e63eb59037e7} -->\r\n\
                    // a comment\r\n\
                    {\r\n\
                    \tm_a = [ 1, 2, 3, ] /* trailing comma */\r\n\
                    \t\"quoted key\" = -4.5e2\r\n\
                    \tm_b = resource_name: \"x.vpcf\"\r\n\
                    \tm_c = \"\"\"\r\nfirst\r\nsecond\r\n\"\"\"\r\n\
                    \tm_d = #[ 00 ff\r\n10 ]\r\n\
                    }\r\n";
        let p = parse(text).unwrap();
        assert_eq!(p.format_name, "generic");
        assert_eq!(p.format.guid(), "7412167c-06e9-4698-aff2-e63eb59037e7");
        let r = p.root;
        assert_eq!(
            r.get("m_a").unwrap().to_value().as_array().unwrap().len(),
            3
        );
        assert_eq!(r.get("quoted key").unwrap().val, Val::F64(-450.0));
        assert_eq!(r.get("m_b").unwrap().flag, Some(2));
        assert_eq!(
            r.get("m_c").unwrap().val,
            Val::String("first\r\nsecond".into())
        );
        assert_eq!(r.get("m_d").unwrap().val, Val::Blob(vec![0, 0xff, 0x10]));
    }

    #[test]
    fn errors_point_at_the_problem() {
        let head = "<!-- kv3 encoding:text:version{e21c7f3c-8a33-41c5-9977-a76d3a32aa0d} \
                    format:generic:version{7412167c-06e9-4698-aff2-e63eb59037e7} -->\n";
        let e = parse(&format!("{head}{{\n\tm_a = bogus:\"x\"\n}}")).unwrap_err();
        assert_eq!((e.line, e.column), (3, 8));
        assert!(e.message.contains("bogus"));
        assert!(parse("{ }").unwrap_err().message.contains("header"));
        assert!(parse(&format!("{head}{{ m_a = \"open }}"))
            .unwrap_err()
            .message
            .contains("unterminated"));
        assert!(parse(&format!("{head}{{ m_a = 1 }} extra"))
            .unwrap_err()
            .message
            .contains("trailing"));
    }

    #[test]
    fn format_guid_text_round_trips() {
        assert_eq!(DONOR.guid(), "dd571be4-586e-4f41-8b2d-5bbc969e1c53");
        assert_eq!(Format::from_guid(&DONOR.guid()), Some(DONOR));
        assert_eq!(Format::from_guid("dd571be4586e4f418b2d5bbc969e1c53"), None);
    }
}
