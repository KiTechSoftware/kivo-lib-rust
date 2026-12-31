//! Bounded reader for canonical, unqualified Kivo documents.
//!
//! Anything outside this exact spelling is handled by the general reader.
use crate::{Kind, Limits, Name, Value};
use std::collections::BTreeMap;

struct Reader<'a> {
    source: &'a str,
    pos: usize,
    tokens: usize,
    nodes: usize,
    max_depth: usize,
    limits: Limits,
}

impl Reader<'_> {
    fn decode_string(raw: &str) -> Option<String> {
        if raw.as_bytes().windows(2).any(|p| p == b"\\u") {
            return serde_json::from_str(raw).ok();
        }
        let mut out = String::with_capacity(raw.len() - 2);
        let mut start = 1;
        let mut pos = 1;
        let end = raw.len() - 1;
        while pos < end {
            if raw.as_bytes()[pos] != b'\\' {
                pos += 1;
                continue;
            }
            out.push_str(&raw[start..pos]);
            pos += 1;
            out.push(match *raw.as_bytes().get(pos)? {
                b'"' => '"',
                b'\\' => '\\',
                b'/' => '/',
                b'b' => '\u{8}',
                b'f' => '\u{c}',
                b'n' => '\n',
                b'r' => '\r',
                b't' => '\t',
                _ => return None,
            });
            pos += 1;
            start = pos;
        }
        out.push_str(&raw[start..end]);
        Some(out)
    }
    fn byte(&self) -> Option<u8> {
        self.source.as_bytes().get(self.pos).copied()
    }

    fn literal(&mut self, text: &str) -> Option<()> {
        if !self.source[self.pos..].starts_with(text) {
            return None;
        }
        self.pos += text.len();
        Some(())
    }

    fn token(&mut self) -> Option<()> {
        self.tokens += 1;
        (self.tokens <= self.limits.tokens && self.tokens <= self.limits.aggregate_tokens)
            .then_some(())
    }

    fn punctuation(&mut self, text: &str) -> Option<()> {
        self.literal(text)?;
        self.token()
    }

    fn indent(&mut self, depth: usize) -> Option<()> {
        let count = depth * 4;
        let spaces = self.source.as_bytes().get(self.pos..self.pos + count)?;
        if !spaces.iter().all(|&b| b == b' ') {
            return None;
        }
        self.pos += count;
        Some(())
    }

    fn name(&mut self) -> Option<Name> {
        let start = self.pos;
        let first = self.byte()?;
        if !first.is_ascii_alphabetic() && first != b'_' {
            return None;
        }
        self.pos += 1;
        while self
            .byte()
            .is_some_and(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
        {
            self.pos += 1;
        }
        self.token()?;
        let name = &self.source[start..self.pos];
        if matches!(
            name,
            "define" | "namespace" | "import" | "schema" | "override" | "pub"
        ) {
            return None;
        }
        Some(Name::local(name))
    }

    fn horizontal(&mut self) {
        while matches!(self.byte(), Some(b' ' | b'\t')) {
            self.pos += 1;
        }
    }

    fn breaks(&mut self) -> bool {
        let mut newline = false;
        loop {
            self.horizontal();
            if self.source[self.pos..].starts_with("\r\n") {
                self.pos += 2;
            } else if self.byte() == Some(b'\n') {
                self.pos += 1;
            } else {
                return newline;
            }
            newline = true;
        }
    }

    // Return true when another item may follow. A separator must occur
    // between items, exactly as in the general parser.
    fn separator(&mut self, close: Option<u8>, array: bool) -> Option<bool> {
        self.horizontal();
        if self.byte() == close {
            return Some(false);
        }
        let newline = self.breaks();
        let explicit = match self.byte() {
            Some(b',') if close.is_some() => true,
            Some(b';') if !array => true,
            _ => false,
        };
        if explicit {
            let b = self.byte()?;
            self.punctuation(std::str::from_utf8(&[b]).ok()?)?;
            self.breaks();
        } else if !newline {
            return None;
        }
        Some(self.byte() != close)
    }

    fn relaxed_members(&mut self, depth: usize, root: bool) -> Option<Value> {
        let mut fields = Vec::new();
        self.breaks();
        let close = if root { None } else { Some(b'}') };
        while self.byte() != close {
            let name = self.name()?;
            self.horizontal();
            if self.byte() == Some(b'=') {
                self.punctuation("=")?;
                self.horizontal();
            } else if self.byte() != Some(b'{') {
                return None;
            }
            let value = self.relaxed_value(depth + 1)?;
            fields.push((name, value));
            if !self.separator(close, false)? {
                break;
            }
        }
        if !root {
            self.punctuation("}")?;
        }
        fields.sort_unstable_by(|a, b| a.0.cmp(&b.0));
        if fields.windows(2).any(|pair| pair[0].0 == pair[1].0) {
            return None;
        }
        Some(Value::new(Kind::Object(fields.into_iter().collect())))
    }

    fn relaxed_value(&mut self, depth: usize) -> Option<Value> {
        self.max_depth = self.max_depth.max(depth);
        if matches!(self.byte(), Some(b'"' | b'\'')) {
            self.nodes += 1;
            if depth > self.limits.nesting || self.nodes >= self.limits.visits {
                return None;
            }
            let quote = self.byte()?;
            let start = self.pos;
            self.pos += 1;
            let mut escaped = false;
            while let Some(b) = self.byte() {
                if b == quote {
                    let end = self.pos;
                    self.pos += 1;
                    self.token()?;
                    let text = if escaped {
                        Self::decode_string(&self.source[start..self.pos])?
                    } else {
                        self.source[start + 1..end].to_owned()
                    };
                    return Some(Value::string(text));
                }
                if b < 0x20 {
                    return None;
                }
                if b == b'\\' && quote == b'"' {
                    escaped = true;
                    self.pos += 1;
                    self.byte()?;
                }
                self.pos += 1;
            }
            return None;
        }
        if !matches!(self.byte(), Some(b'{' | b'[')) {
            return self.value(depth);
        }
        self.nodes += 1;
        if depth > self.limits.nesting || self.nodes >= self.limits.visits {
            return None;
        }
        if self.byte() == Some(b'{') {
            self.punctuation("{")?;
            return self.relaxed_members(depth, false);
        }
        self.punctuation("[")?;
        self.breaks();
        let mut values = Vec::new();
        while self.byte() != Some(b']') {
            values.push((None, self.relaxed_value(depth + 1)?));
            if !self.separator(Some(b']'), true)? {
                break;
            }
        }
        self.punctuation("]")?;
        Some(Value::new(Kind::Array(values)))
    }

    fn members(&mut self, depth: usize, root: bool) -> Option<Value> {
        let mut fields: Vec<(Name, Value)> = Vec::new();
        if !root {
            if self.byte() == Some(b'}') {
                self.punctuation("}")?;
                return Some(Value::new(Kind::Object(BTreeMap::new())));
            }
            self.literal("\n")?;
        }
        loop {
            if root && self.byte().is_none() {
                break;
            }
            self.indent(depth)?;
            let name = self.name()?;
            if fields.last().is_some_and(|(last, _)| last >= &name) {
                return None;
            }
            self.literal(" ")?;
            if self.byte() != Some(b'{') {
                self.punctuation("=")?;
                self.literal(" ")?;
                if self.byte() == Some(b'{') {
                    return None;
                }
            }
            let value = self.value(depth + 1)?;
            fields.push((name, value));
            if root {
                self.literal("\n")?;
            } else if self.byte() == Some(b',') {
                self.punctuation(",")?;
                self.literal("\n")?;
            } else {
                self.literal("\n")?;
                self.indent(depth - 1)?;
                self.punctuation("}")?;
                break;
            }
        }
        Some(Value::new(Kind::Object(fields.into_iter().collect())))
    }

    fn value(&mut self, depth: usize) -> Option<Value> {
        self.nodes += 1;
        if depth > self.limits.nesting || self.nodes >= self.limits.visits {
            return None;
        }
        match self.byte()? {
            b'{' => {
                self.punctuation("{")?;
                self.members(depth, false)
            }
            b'[' => {
                self.punctuation("[")?;
                let mut values = Vec::new();
                if self.byte() != Some(b']') {
                    self.literal("\n")?;
                    loop {
                        self.indent(depth)?;
                        values.push((None, self.value(depth + 1)?));
                        if self.byte() == Some(b',') {
                            self.punctuation(",")?;
                            self.literal("\n")?;
                        } else {
                            self.literal("\n")?;
                            self.indent(depth - 1)?;
                            break;
                        }
                    }
                }
                self.punctuation("]")?;
                Some(Value::new(Kind::Array(values)))
            }
            b'"' => {
                self.pos += 1;
                let start = self.pos;
                while let Some(b) = self.byte() {
                    if b == b'"' {
                        let text = &self.source[start..self.pos];
                        self.pos += 1;
                        self.token()?;
                        return Some(Value::string(text));
                    }
                    if b == b'\\' || b < 0x20 {
                        return None;
                    }
                    self.pos += 1;
                }
                None
            }
            b'-' | b'0'..=b'9' => {
                let start = self.pos;
                if self.byte() == Some(b'-') {
                    self.pos += 1;
                }
                while self.byte().is_some_and(|b| b.is_ascii_digit()) {
                    self.pos += 1;
                }
                let raw = &self.source[start..self.pos];
                if !crate::native::canonical_integer(raw)
                    || raw.trim_start_matches('-').len() > self.limits.numeric_digits
                {
                    return None;
                }
                self.token()?;
                Some(Value::new(Kind::Number(raw.to_owned())))
            }
            _ => {
                for (word, kind) in [
                    ("true", Kind::Boolean(true)),
                    ("false", Kind::Boolean(false)),
                    ("null", Kind::Null),
                ] {
                    if self.source[self.pos..].starts_with(word) {
                        self.pos += word.len();
                        self.token()?;
                        return Some(Value::new(kind));
                    }
                }
                None
            }
        }
    }
}

pub(crate) fn canonical_document(bytes: &[u8]) -> Option<Value> {
    let limits = crate::limits::current();
    if bytes.is_empty()
        || bytes.len() > limits.source_bytes
        || bytes.len() > limits.aggregate_bytes
        || bytes.len() > limits.expansion_bytes
    {
        return None;
    }
    let source = std::str::from_utf8(bytes).ok()?;
    let mut reader = Reader {
        source,
        pos: 0,
        tokens: 0,
        nodes: 0,
        max_depth: 0,
        limits,
    };
    let root = reader.members(0, true)?;
    (reader.pos == source.len() && reader.nodes > 0).then_some(root)
}

pub(crate) fn relaxed_document(bytes: &[u8]) -> Option<Value> {
    let limits = crate::limits::current();
    if bytes.is_empty() || bytes.len() > limits.source_bytes || bytes.len() > limits.aggregate_bytes
    {
        return None;
    }
    let source = std::str::from_utf8(bytes).ok()?;
    let mut reader = Reader {
        source,
        pos: 0,
        tokens: 0,
        nodes: 0,
        max_depth: 0,
        limits,
    };
    let root = reader.relaxed_members(0, true)?;
    if reader.pos != source.len() || reader.nodes == 0 {
        return None;
    }
    // Each source byte can account for at most two indented output lines
    // and escaped string content. Use a conservative bound to avoid walking
    // the tree again when the expansion budget is comfortably larger.
    let upper_bound = bytes
        .len()
        .saturating_mul(reader.max_depth.saturating_mul(8).saturating_add(16));
    if upper_bound > limits.expansion_bytes {
        crate::canonical::canonical_len(&root).ok()?;
    }
    Some(root)
}

#[cfg(all(test, feature = "serde"))]
mod tests {
    use super::*;
    use crate::{with_limits, Options};
    use proptest::prelude::*;

    fn compare(source: &str) {
        let fast =
            canonical_document(source.as_bytes()).or_else(|| relaxed_document(source.as_bytes()));
        if let Some(root) = fast {
            let (tokens, statements) = crate::parser::parse(source.as_bytes()).unwrap();
            let general = crate::resolve::resolve_parsed(
                source.len(),
                &tokens,
                &statements,
                Options::default(),
            )
            .unwrap();
            assert_eq!(root, general.root, "{source:?}");
        }
    }

    #[test]
    fn common_spellings_and_limits_match_general_reader() {
        let source = "server {\n host = \"localhost\"\n port = 8080\n}\ntags = [\"a\", \"b\"]\n";
        assert!(relaxed_document(source.as_bytes()).is_some());
        for limit in 1..80 {
            let limits = Limits {
                visits: limit,
                tokens: limit,
                aggregate_tokens: limit,
                expansion_bytes: limit * 16,
                source_bytes: limit * 16,
                numeric_digits: limit,
                ..Limits::default()
            };
            with_limits(limits, || {
                compare(source);
                Ok(())
            })
            .unwrap();
        }
    }

    proptest! {
        #[test]
        fn accepted_sources_match_general_reader(
            suffix in "[a-z0-9_ ,;=\\[\\]{}\\n\\t\\-]{0,80}"
        ) {
            let source = format!("a = 1\n{suffix}");
            compare(&source);
        }

        #[test]
        fn canonical_records_match_general_reader(
            names in prop::collection::vec("[a-zA-Z0-9 ]{0,20}", 0..20),
            numbers in prop::collection::vec(any::<i64>(), 0..20)
        ) {
            #[derive(serde::Serialize)]
            struct Record { names: Vec<String>, numbers: Vec<i64> }
            let value = Record { names, numbers };
            let text = crate::to_string(&value).unwrap();
            compare(&text);
        }

        #[test]
        fn relaxed_records_match_general_reader(
            a in any::<i64>(), b in any::<bool>(),
            sep in prop::sample::select(vec!["\n", "\r\n", "; ", "\n; "])
        ) {
            compare(&format!("server {{ host = 'localhost', port = {a} }}{sep}enabled = {b}\n"));
        }
    }
}
