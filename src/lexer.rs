use crate::{
    native::{at, number, Result},
    unicode18,
};

#[derive(Clone, Debug)]
pub struct Token {
    pub kind: &'static str,
    pub raw: String,
    pub text: String,
    pub start: usize,
    pub end: usize,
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
        } else if unicode18::start(c) {
            i += c.len_utf8();
            while i < s.len() && unicode18::continue_(ch(s, i)) {
                i += ch(s, i).len_utf8()
            }
            text = s[start..i].into();
            "id"
        } else if c.is_ascii_digit() || c == '+' || c == '-' {
            i += 1;
            while i < s.len()
                && (s.as_bytes()[i].is_ascii_alphanumeric() || b"_.+-".contains(&s.as_bytes()[i]))
            {
                i += 1
            }
            if let Err(mut e) =
                number(&s[start..i]).and_then(|_| crate::limits::check_number(&s[start..i]))
            {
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
        out.push(Token {
            kind,
            raw: s[start..i].into(),
            text,
            start,
            end: i,
        });
    }
    out.push(Token {
        kind: "eof",
        raw: String::new(),
        text: String::new(),
        start: i,
        end: i,
    });
    Ok(out)
}
