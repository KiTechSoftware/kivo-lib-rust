use crate::{
    native::{at, canonical_integer, number, Result},
    unicode18,
};
use std::borrow::Cow;

#[derive(Clone, Debug)]
pub struct Token {
    pub kind: &'static str,
    pub raw: Cow<'static, str>,
    text: String,
    pub start: usize,
    pub end: usize,
}
impl Token {
    pub fn text(&self) -> &str {
        if self.kind == "id" {
            &self.raw
        } else {
            &self.text
        }
    }
    pub fn take_text(&mut self) -> String {
        if self.kind == "id" {
            std::mem::take(&mut self.raw).into_owned()
        } else {
            std::mem::take(&mut self.text)
        }
    }
}
// ASCII identifiers dominate configuration files. Keep the Unicode tables for
// non-ASCII scalars so the language's Unicode version remains authoritative.
pub(crate) fn ident_start(c: char) -> bool {
    if c.is_ascii() {
        c.is_ascii_alphabetic() || c == '_'
    } else {
        unicode18::start(c)
    }
}
pub(crate) fn ident_continue(c: char) -> bool {
    if c.is_ascii() {
        c.is_ascii_alphanumeric() || c == '_' || c == '-'
    } else {
        unicode18::continue_(c)
    }
}
fn ch(s: &str, i: usize) -> char {
    s[i..].chars().next().unwrap()
}
fn hex4(s: &str) -> Option<u16> {
    let h = s.get(..4)?;
    if !h.bytes().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    u16::from_str_radix(h, 16).ok()
}
pub fn scan(bytes: &[u8]) -> Result<Vec<Token>> {
    if bytes.len() > crate::limits::current().source_bytes {
        return Err(at("KIVO_RESOURCE", "lex", "source limit", 0, bytes.len()));
    }
    let s = std::str::from_utf8(bytes)
        .map_err(|_| at("KIVO_SYNTAX", "lex", "invalid UTF-8", 0, bytes.len()))?;
    let mut i = if s.starts_with('\u{feff}') { 3 } else { 0 };
    let mut out = Vec::new();
    let mut count = 0;
    while i < s.len() {
        let start = i;
        let c = ch(s, i);
        let mut text = String::new();
        let kind = if c == ' ' || c == '\t' {
            i += 1;
            continue;
        } else if c == '\n' || s[i..].starts_with("\r\n") {
            i += if c == '\r' { 2 } else { 1 };
            "nl"
        } else if c == '#' || s[i..].starts_with("//") {
            while i < s.len() && !matches!(s.as_bytes()[i], b'\n' | b'\r') {
                i += 1
            }
            "comment"
        } else if s[i..].starts_with("/*") {
            i += 2;
            let mut d = 1;
            while i < s.len() && d > 0 {
                if s[i..].starts_with("/*") {
                    d += 1;
                    i += 2;
                    if d > crate::limits::current().comment_depth {
                        return Err(at("KIVO_RESOURCE", "lex", "comment depth", start, i));
                    }
                } else if s[i..].starts_with("*/") {
                    d -= 1;
                    i += 2
                } else {
                    i += ch(s, i).len_utf8()
                }
            }
            if d != 0 {
                return Err(at("KIVO_SYNTAX", "lex", "unclosed comment", start, i));
            }
            "comment"
        } else if c == '"' || c == '\'' {
            // Decode ordinary double-quoted strings in one copy.
            let simple_end = if c == '"' && !s[i..].starts_with("\"\"\"") {
                s.as_bytes()[i + 1..]
                    .iter()
                    .position(|&b| b == b'"' || b == b'\\' || b < 0x20)
                    .map(|offset| i + 1 + offset)
                    .filter(|&end| s.as_bytes()[end] == b'"')
            } else {
                None
            };
            if let Some(end) = simple_end {
                text.push_str(&s[i + 1..end]);
                i = end + 1;
                "str"
            } else {
                let triple = s[i..].starts_with(&c.to_string().repeat(3));
                let delim = c.to_string().repeat(if triple { 3 } else { 1 });
                i += delim.len();
                loop {
                    if i == s.len() {
                        return Err(at("KIVO_SYNTAX", "lex", "unclosed string", start, i));
                    }
                    if s[i..].starts_with(&delim) {
                        i += delim.len();
                        break;
                    }
                    let x = ch(s, i);
                    if !triple && (x as u32) < 32 {
                        return Err(at("KIVO_SYNTAX", "lex", "control in string", i, i + 1));
                    }
                    if c == '"' && x == '\\' {
                        let esc = i;
                        i += 1;
                        if i == s.len() {
                            return Err(at("KIVO_SYNTAX", "lex", "unclosed escape", start, i));
                        }
                        let e = ch(s, i);
                        i += e.len_utf8();
                        match e {
                            '"' | '\\' | '/' => text.push(e),
                            'b' => text.push('\u{8}'),
                            'f' => text.push('\u{c}'),
                            'n' => text.push('\n'),
                            'r' => text.push('\r'),
                            't' => text.push('\t'),
                            'u' => {
                                let a = hex4(&s[i..]).ok_or_else(|| {
                                    at("KIVO_SYNTAX", "lex", "invalid Unicode escape", esc, i)
                                })?;
                                i += 4;
                                let scalar = if (0xd800..=0xdbff).contains(&a) {
                                    if !s[i..].starts_with("\\u") {
                                        return Err(at(
                                            "KIVO_SYNTAX",
                                            "lex",
                                            "unpaired surrogate",
                                            esc,
                                            i,
                                        ));
                                    }
                                    let b = hex4(&s[i + 2..])
                                        .filter(|b| (0xdc00..=0xdfff).contains(b))
                                        .ok_or_else(|| {
                                            at("KIVO_SYNTAX", "lex", "unpaired surrogate", esc, i)
                                        })?;
                                    i += 6;
                                    0x10000 + ((a as u32 - 0xd800) << 10) + (b as u32 - 0xdc00)
                                } else {
                                    a as u32
                                };
                                text.push(char::from_u32(scalar).ok_or_else(|| {
                                    at("KIVO_SYNTAX", "lex", "unpaired surrogate", esc, i)
                                })?);
                            }
                            _ => return Err(at("KIVO_SYNTAX", "lex", "invalid escape", esc, i)),
                        }
                    } else {
                        text.push(x);
                        i += x.len_utf8()
                    }
                }
                if triple {
                    "multi"
                } else {
                    "str"
                }
            }
        } else if s[i..].starts_with("...") {
            i += 3;
            "..."
        } else if "{}[]()=,;@$:.".contains(c) {
            i += 1;
            match c {
                '{' => "{",
                '}' => "}",
                '[' => "[",
                ']' => "]",
                '(' => "(",
                ')' => ")",
                '=' => "=",
                ',' => ",",
                ';' => ";",
                '@' => "@",
                '$' => "$",
                ':' => ":",
                _ => ".",
            }
        } else if ident_start(c) {
            i += c.len_utf8();
            while i < s.len() {
                let b = s.as_bytes()[i];
                if b.is_ascii() {
                    if b.is_ascii_alphanumeric() || b == b'_' || b == b'-' {
                        i += 1;
                    } else {
                        break;
                    }
                } else {
                    let c = ch(s, i);
                    if !ident_continue(c) {
                        break;
                    }
                    i += c.len_utf8();
                }
            }
            "id"
        } else if c.is_ascii_digit() || c == '+' || c == '-' {
            i += 1;
            while i < s.len()
                && (s.as_bytes()[i].is_ascii_alphanumeric() || b"_.+-".contains(&s.as_bytes()[i]))
            {
                i += 1
            }
            if let Err(mut e) = if canonical_integer(&s[start..i]) {
                crate::limits::check_number(&s[start..i])
            } else {
                number(&s[start..i]).and_then(|_| crate::limits::check_number(&s[start..i]))
            } {
                e.0[0].source = Some("<input>".into());
                e.0[0].span = Some(crate::native::Span { start, end: i });
                return Err(e);
            }
            "num"
        } else {
            return Err(at(
                "KIVO_SYNTAX",
                "lex",
                "unexpected scalar",
                start,
                start + c.len_utf8(),
            ));
        };
        if !matches!(kind, "nl" | "comment") {
            count += 1;
            if count > crate::limits::current().tokens {
                return Err(at("KIVO_RESOURCE", "lex", "token limit", start, i));
            }
        }
        let raw = match kind {
            "{" | "}" | "[" | "]" | "(" | ")" | "=" | "," | ";" | "@" | "$" | ":" | "." | "..." => {
                Cow::Borrowed(kind)
            }
            "nl" if &s[start..i] == "\n" => Cow::Borrowed("\n"),
            "nl" => Cow::Borrowed("\r\n"),
            _ => Cow::Owned(s[start..i].into()),
        };
        out.push(Token {
            kind,
            raw,
            text,
            start,
            end: i,
        });
    }
    out.push(Token {
        kind: "eof",
        raw: Cow::Borrowed(""),
        text: String::new(),
        start: i,
        end: i,
    });
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ascii_identifier_fast_path_matches_unicode_tables() {
        for byte in 0..=127u8 {
            let c = char::from(byte);
            assert_eq!(ident_start(c), unicode18::start(c), "{c:?}");
            assert_eq!(ident_continue(c), unicode18::continue_(c), "{c:?}");
        }
    }
}
