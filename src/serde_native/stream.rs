//! Borrowed canonical documents stored in a single preorder tape.
use super::*;
use serde::de::Deserializer as _;
use std::mem::size_of;

#[derive(Clone, Copy)]
enum Token<'a> {
    Null,
    Bool(bool),
    String(&'a str),
    Number(&'a str),
    Array,
    Object,
}
#[derive(Clone, Copy)]
enum Tag {
    Null,
    Bool(bool),
    String,
    DecodedString,
    Number,
    Array,
    Object,
}
struct Entry {
    tag: Tag,
    start: u32,
    size: u32,
    key_start: u32,
    key_size: u32,
    // The fast reader uses default limits, which bound all indices well
    // below u32::MAX. Compact indices keep the tape cache-friendly.
    end: u32,
}
pub(super) struct Tape<'a>(Vec<Entry>, pub(super) usize, Vec<u32>, &'a str, Vec<String>);
struct Reader<'a> {
    s: &'a str,
    pos: usize,
    tokens: usize,
    bytes: usize,
    limits: crate::Limits,
    tape: Vec<Entry>,
    compact: bool,
    order: Vec<u32>,
    strings: Vec<String>,
}
impl<'a> Reader<'a> {
    fn byte(&self) -> Option<u8> {
        self.s.as_bytes().get(self.pos).copied()
    }
    fn literal(&mut self, s: &str) -> Option<()> {
        if !self.s[self.pos..].starts_with(s) {
            return None;
        }
        self.pos += s.len();
        Some(())
    }
    fn token(&mut self) -> Option<()> {
        self.tokens += 1;
        (self.tokens <= self.limits.tokens && self.tokens <= self.limits.aggregate_tokens)
            .then_some(())
    }
    fn punct(&mut self, s: &str) -> Option<()> {
        self.literal(s)?;
        self.token()
    }
    fn account(&mut self, n: usize) -> Option<()> {
        self.bytes = self.bytes.checked_add(n)?;
        (self.bytes <= self.limits.expansion_bytes).then_some(())
    }
    fn node(&mut self, depth: usize, key: Option<&'a str>, token: Token<'a>) -> Option<usize> {
        if depth > self.limits.nesting || self.tape.len() >= self.limits.visits {
            return None;
        }
        self.account(32)?;
        let index = self.tape.len();
        // Estimate the remaining tape from actual parsed input. This avoids
        // repeated doubling on large documents while bounding over-reservation.
        if index == 1024 && self.pos != 0 {
            let estimate = index.saturating_mul(self.s.len()) / self.pos;
            let target = estimate.min(index + 8192).min(self.limits.visits);
            if target > self.tape.capacity() {
                self.tape.reserve_exact(target - index);
            }
        }
        let (tag, value) = match token {
            Token::Null => (Tag::Null, None),
            Token::Bool(b) => (Tag::Bool(b), None),
            Token::String(s) => (Tag::String, Some(s)),
            Token::Number(s) => (Tag::Number, Some(s)),
            Token::Array => (Tag::Array, None),
            Token::Object => (Tag::Object, None),
        };
        let (start, size) = value.map_or((u32::MAX, 0), |s| self.span(s));
        let (key_start, key_size) = key.map_or((0, 0), |s| self.span(s));
        self.tape.push(Entry {
            tag,
            start,
            size,
            key_start,
            key_size,
            end: (index + 1) as u32,
        });
        Some(index)
    }
    fn span(&self, s: &str) -> (u32, u32) {
        // All spans are slices of self.s and the source limit fits in u32.
        (
            (s.as_ptr() as usize - self.s.as_ptr() as usize) as u32,
            s.len() as u32,
        )
    }
    fn key(&self, index: usize) -> &'a str {
        let e = &self.tape[index];
        let start = e.key_start as usize;
        &self.s[start..start + e.key_size as usize]
    }
    fn name(&mut self) -> Option<&'a str> {
        let start = self.pos;
        let b = self.byte()?;
        if !b.is_ascii_alphabetic() && b != b'_' {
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
        let name = &self.s[start..self.pos];
        if matches!(
            name,
            "define" | "namespace" | "import" | "schema" | "override" | "pub"
        ) {
            return None;
        }
        self.account(size_of::<(Name, Value)>() + name.len())?;
        Some(name)
    }
    fn indent(&mut self, depth: usize) -> Option<()> {
        let count = depth * 4;
        if !self
            .s
            .as_bytes()
            .get(self.pos..self.pos + count)?
            .iter()
            .all(|&b| b == b' ')
        {
            return None;
        }
        self.pos += count;
        Some(())
    }
    fn members(&mut self, index: usize, depth: usize, root: bool) -> Option<()> {
        if self.compact {
            return self.compact_members(index, depth, root);
        }
        if !root {
            if self.byte() == Some(b'}') {
                self.punct("}")?;
                return Some(());
            }
            self.literal("\n")?;
        }
        let mut previous = None;
        let mut count = 0;
        loop {
            if root && self.byte().is_none() {
                break;
            }
            self.indent(depth)?;
            let name = self.name()?;
            if previous.is_some_and(|p| p >= name) {
                return None;
            }
            previous = Some(name);
            self.literal(" ")?;
            if self.byte() != Some(b'{') {
                self.punct("=")?;
                self.literal(" ")?;
                if self.byte() == Some(b'{') {
                    return None;
                }
            }
            self.value(depth + 1, Some(name))?;
            count += 1;
            if root {
                self.literal("\n")?;
            } else if self.byte() == Some(b',') {
                self.punct(",")?;
                self.literal("\n")?;
            } else {
                self.literal("\n")?;
                self.indent(depth - 1)?;
                self.punct("}")?;
                break;
            }
        }
        self.tape[index].end = self.tape.len() as u32;
        self.tape[index].size = count as u32;
        Some(())
    }
    fn compact_members(&mut self, index: usize, depth: usize, root: bool) -> Option<()> {
        if !root && self.byte() == Some(b'}') {
            self.punct("}")?;
            return Some(());
        }
        let mut fields = smallvec::SmallVec::<[usize; 8]>::new();
        let mut count = 0;
        let mut sorted = true;
        loop {
            if root && self.byte().is_none() {
                break;
            }
            let name = self.name()?;
            if self.byte() == Some(b' ') {
                self.literal(" ")?;
                if self.byte() != Some(b'{') {
                    return None;
                }
            } else {
                self.punct("=")?;
                if self.byte() == Some(b'{') {
                    return None;
                }
            }
            if fields.last().is_some_and(|&i| self.key(i) >= name) {
                sorted = false;
            }
            fields.push(self.tape.len());
            self.value(depth + 1, Some(name))?;
            count += 1;
            if root {
                self.literal("\n")?;
            } else if self.byte() == Some(b',') {
                self.punct(",")?;
            } else {
                self.punct("}")?;
                break;
            }
        }
        self.tape[index].end = self.tape.len() as u32;
        self.tape[index].size = count as u32;
        if sorted {
            return Some(());
        }
        fields.sort_unstable_by_key(|&i| self.key(i));
        if fields.windows(2).any(|p| self.key(p[0]) == self.key(p[1])) {
            return None;
        }
        self.tape[index].start = self.order.len() as u32;
        self.order.extend(fields.iter().map(|&i| i as u32));
        Some(())
    }
    fn value(&mut self, depth: usize, key: Option<&'a str>) -> Option<()> {
        match self.byte()? {
            b'{' => {
                let i = self.node(depth, key, Token::Object)?;
                self.punct("{")?;
                self.members(i, depth, false)
            }
            b'[' => {
                let i = self.node(depth, key, Token::Array)?;
                self.punct("[")?;
                let mut count = 0;
                if self.compact {
                    if self.byte() != Some(b']') {
                        loop {
                            self.account(size_of::<(Option<Name>, Value)>())?;
                            self.value(depth + 1, None)?;
                            count += 1;
                            if self.byte() == Some(b',') {
                                self.punct(",")?;
                            } else {
                                break;
                            }
                        }
                    }
                    self.punct("]")?;
                    self.tape[i].end = self.tape.len() as u32;
                    self.tape[i].size = count as u32;
                    return Some(());
                }
                if self.byte() != Some(b']') {
                    self.literal("\n")?;
                    loop {
                        self.indent(depth)?;
                        self.account(size_of::<(Option<Name>, Value)>())?;
                        self.value(depth + 1, None)?;
                        count += 1;
                        if self.byte() == Some(b',') {
                            self.punct(",")?;
                            self.literal("\n")?;
                        } else {
                            self.literal("\n")?;
                            self.indent(depth - 1)?;
                            break;
                        }
                    }
                }
                self.punct("]")?;
                self.tape[i].end = self.tape.len() as u32;
                self.tape[i].size = count as u32;
                Some(())
            }
            b'"' => {
                self.pos += 1;
                let start = self.pos;
                let mut escaped = false;
                while let Some(b) = self.byte() {
                    if b == b'"' {
                        let s = &self.s[start..self.pos];
                        self.pos += 1;
                        self.token()?;
                        if escaped {
                            let decoded: String =
                                serde_json::from_str(&self.s[start - 1..self.pos]).ok()?;
                            self.account(decoded.len())?;
                            let index = self.strings.len();
                            self.strings.push(decoded);
                            let node = self.node(depth, key, Token::Null)?;
                            self.tape[node].tag = Tag::DecodedString;
                            self.tape[node].start = index as u32;
                        } else {
                            self.account(s.len())?;
                            self.node(depth, key, Token::String(s))?;
                        }
                        return Some(());
                    }
                    if b < 0x20 {
                        return None;
                    }
                    if b == b'\\' {
                        escaped = true;
                        self.pos += 1;
                        self.byte()?;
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
                let s = &self.s[start..self.pos];
                if !crate::native::canonical_integer(s)
                    || s.trim_start_matches('-').len() > self.limits.numeric_digits
                {
                    return None;
                }
                self.token()?;
                self.account(s.len())?;
                self.node(depth, key, Token::Number(s))?;
                Some(())
            }
            _ => {
                for (word, token) in [
                    ("true", Token::Bool(true)),
                    ("false", Token::Bool(false)),
                    ("null", Token::Null),
                ] {
                    if self.s[self.pos..].starts_with(word) {
                        self.pos += word.len();
                        self.token()?;
                        self.node(depth, key, token)?;
                        return Some(());
                    }
                }
                None
            }
        }
    }
}
pub(super) fn parse(bytes: &[u8]) -> Option<Tape<'_>> {
    let limits = crate::Limits::default();
    if bytes.is_empty()
        || bytes.len() > limits.source_bytes
        || bytes.len() > limits.aggregate_bytes
        || bytes.len() > limits.expansion_bytes
    {
        return None;
    }
    let s = std::str::from_utf8(bytes).ok()?;
    fn attempt(s: &str, limits: crate::Limits, compact: bool) -> Option<Tape<'_>> {
        let mut r = Reader {
            s,
            pos: 0,
            tokens: 0,
            bytes: 0,
            limits,
            tape: Vec::new(),
            compact,
            order: Vec::new(),
            strings: Vec::new(),
        };
        // Root arrays and scalars use the same representation as nested
        // values. Container indentation starts one level below the root.
        if s.starts_with(['[', '{', '"', '-'])
            || s.as_bytes().first().is_some_and(u8::is_ascii_digit)
            || ["true\n", "false\n", "null\n"]
                .iter()
                .any(|p| s.starts_with(p))
        {
            r.value(1, None)?;
            r.literal("\n")?;
            return (r.pos == s.len()).then_some(Tape(r.tape, r.bytes, r.order, s, r.strings));
        }
        let root = r.node(0, None, Token::Object)?;
        r.members(root, 0, true)?;
        (r.pos == s.len() && r.tape.len() > 1)
            .then_some(Tape(r.tape, r.bytes, r.order, s, r.strings))
    }
    attempt(s, limits, false).or_else(|| attempt(s, limits, true))
}
impl Tape<'_> {
    pub(super) fn account(&self) -> Result<()> {
        charge(self.0.len(), self.1)
    }
}
impl<'a> Tape<'a> {
    fn source_string(&self, index: usize) -> Option<&'a str> {
        let e = &self.0[index];
        if matches!(e.tag, Tag::String) {
            let start = e.start as usize;
            Some(&self.3[start..start + e.size as usize])
        } else {
            None
        }
    }
    fn token(&self, index: usize) -> Token<'_> {
        let e = &self.0[index];
        let text = || {
            let start = e.start as usize;
            &self.3[start..start + e.size as usize]
        };
        match e.tag {
            Tag::Null => Token::Null,
            Tag::Bool(b) => Token::Bool(b),
            Tag::String => Token::String(text()),
            Tag::DecodedString => Token::String(&self.4[e.start as usize]),
            Tag::Number => Token::Number(text()),
            Tag::Array => Token::Array,
            Tag::Object => Token::Object,
        }
    }
    fn key(&self, index: usize) -> &'a str {
        let e = &self.0[index];
        let start = e.key_start as usize;
        &self.3[start..start + e.key_size as usize]
    }
    fn native(&self, index: usize) -> Value {
        let entry = &self.0[index];
        let kind = match self.token(index) {
            Token::Null => Kind::Null,
            Token::Bool(b) => Kind::Boolean(b),
            Token::String(s) => Kind::String(s.into()),
            Token::Number(s) => Kind::Number(s.into()),
            Token::Array => {
                let mut a = Vec::with_capacity(entry.size as usize);
                let mut i = index + 1;
                while i < entry.end as usize {
                    a.push((None, self.native(i)));
                    i = self.0[i].end as usize;
                }
                Kind::Array(a)
            }
            Token::Object => {
                let mut m = BTreeMap::new();
                let mut i = index + 1;
                while i < entry.end as usize {
                    m.insert(Name::local(self.key(i)), self.native(i));
                    i = self.0[i].end as usize;
                }
                Kind::Object(m)
            }
        };
        Value::new(kind)
    }
}
#[derive(Clone, Copy)]
pub(super) struct Deserializer<'a, 's>(pub(super) &'a Tape<'s>, pub(super) usize);
struct Children<'a, 's> {
    tape: &'a Tape<'s>,
    next: usize,
    end: usize,
    len: usize,
    order: Option<std::slice::Iter<'a, u32>>,
}
impl<'a, 's> Children<'a, 's> {
    fn new(d: Deserializer<'a, 's>) -> Self {
        let e = &d.0 .0[d.1];
        Self {
            tape: d.0,
            next: d.1 + 1,
            end: e.end as usize,
            len: e.size as usize,
            order: (matches!(e.tag, Tag::Object) && e.start != u32::MAX).then(|| {
                let start = e.start as usize;
                d.0 .2[start..start + e.size as usize].iter()
            }),
        }
    }
    fn next(&mut self) -> Option<Deserializer<'a, 's>> {
        if self.len == 0 {
            return None;
        }
        let i = if let Some(order) = &mut self.order {
            *order.next()? as usize
        } else {
            if self.next >= self.end {
                return None;
            }
            let i = self.next;
            self.next = self.tape.0[i].end as usize;
            i
        };
        self.len -= 1;
        Some(Deserializer(self.tape, i))
    }
}
impl<'de, 'a, 's: 'de> SeqAccess<'de> for Children<'a, 's> {
    type Error = crate::Error;
    fn next_element_seed<T: de::DeserializeSeed<'de>>(
        &mut self,
        seed: T,
    ) -> Result<Option<T::Value>> {
        self.next().map(|v| seed.deserialize(v)).transpose()
    }
    fn size_hint(&self) -> Option<usize> {
        Some(self.len)
    }
}
struct Map<'a, 's> {
    children: Children<'a, 's>,
    value: Option<Deserializer<'a, 's>>,
}
impl<'de, 'a, 's: 'de> MapAccess<'de> for Map<'a, 's> {
    type Error = crate::Error;
    fn next_key_seed<K: de::DeserializeSeed<'de>>(&mut self, seed: K) -> Result<Option<K::Value>> {
        match self.children.next() {
            Some(d) => {
                self.value = Some(d);
                seed.deserialize(de::value::BorrowedStrDeserializer::<crate::Error>::new(
                    d.0.key(d.1),
                ))
                .map(Some)
            }
            None => Ok(None),
        }
    }
    fn next_value_seed<V: de::DeserializeSeed<'de>>(&mut self, seed: V) -> Result<V::Value> {
        seed.deserialize(
            self.value
                .take()
                .ok_or_else(|| error("missing map value"))?,
        )
    }
    fn size_hint(&self) -> Option<usize> {
        Some(self.children.len)
    }
}
impl<'de, 'a, 's: 'de> de::Deserializer<'de> for Deserializer<'a, 's> {
    type Error = crate::Error;
    fn deserialize_any<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value> {
        match self.0.token(self.1) {
            Token::Null => visitor.visit_unit(),
            Token::Bool(b) => visitor.visit_bool(b),
            Token::String(s) => match self.0.source_string(self.1) {
                Some(s) => visitor.visit_borrowed_str(s),
                None => visitor.visit_str(s),
            },
            Token::Number(s) => {
                if let Ok(n) = s.parse::<i64>() {
                    visitor.visit_i64(n)
                } else if let Ok(n) = s.parse::<u64>() {
                    visitor.visit_u64(n)
                } else if let Ok(n) = s.parse::<i128>() {
                    visitor.visit_i128(n)
                } else if let Ok(n) = s.parse::<u128>() {
                    visitor.visit_u128(n)
                } else {
                    Err(error("integer outside Serde range"))
                }
            }
            Token::Array => visitor.visit_seq(Children::new(self)),
            Token::Object => visitor.visit_map(Map {
                children: Children::new(self),
                value: None,
            }),
        }
    }
    fn deserialize_f32<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value> {
        match self.0.token(self.1) {
            Token::Number(s) => visitor.visit_f32(as_float(s, true)? as f32),
            _ => Err(error("expected number")),
        }
    }
    fn deserialize_f64<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value> {
        match self.0.token(self.1) {
            Token::Number(s) => visitor.visit_f64(as_float(s, false)?),
            _ => Err(error("expected number")),
        }
    }
    fn deserialize_option<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value> {
        if matches!(self.0.token(self.1), Token::Null) {
            visitor.visit_none()
        } else {
            visitor.visit_some(self)
        }
    }
    fn deserialize_newtype_struct<V: Visitor<'de>>(
        self,
        name: &'static str,
        visitor: V,
    ) -> Result<V::Value> {
        if name == NATIVE {
            visitor.visit_newtype_struct(de::value::StringDeserializer::<crate::Error>::new(
                wire_text(&self.0.native(self.1))?,
            ))
        } else {
            visitor.visit_newtype_struct(self)
        }
    }
    fn deserialize_enum<V: Visitor<'de>>(
        self,
        _: &'static str,
        _: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value> {
        let e = &self.0 .0[self.1];
        match self.0.token(self.1) {
            Token::String(s) => visitor.visit_enum(Enum {
                name: s,
                value: None,
            }),
            Token::Object if e.size == 1 => {
                let i = self.1 + 1;
                visitor.visit_enum(Enum {
                    name: self.0.key(i),
                    value: Some(Deserializer(self.0, i)),
                })
            }
            _ => Err(error("expected enum string or single-key object")),
        }
    }
    fn deserialize_ignored_any<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value> {
        visitor.visit_unit()
    }
    serde::forward_to_deserialize_any! {
        bool i8 i16 i32 i64 i128 u8 u16 u32 u64 u128 char str string bytes byte_buf
        unit unit_struct seq tuple tuple_struct map struct identifier
    }
}
struct Enum<'a, 's> {
    name: &'a str,
    value: Option<Deserializer<'a, 's>>,
}
impl<'de, 'a, 's: 'de> EnumAccess<'de> for Enum<'a, 's> {
    type Error = crate::Error;
    type Variant = Self;
    fn variant_seed<V: de::DeserializeSeed<'de>>(self, seed: V) -> Result<(V::Value, Self)> {
        let name = seed.deserialize(de::value::StrDeserializer::<crate::Error>::new(self.name))?;
        Ok((name, self))
    }
}
impl<'de, 'a, 's: 'de> VariantAccess<'de> for Enum<'a, 's> {
    type Error = crate::Error;
    fn unit_variant(self) -> Result<()> {
        match self.value {
            None => Ok(()),
            Some(v) => Deserialize::deserialize(v),
        }
    }
    fn newtype_variant_seed<T: de::DeserializeSeed<'de>>(self, seed: T) -> Result<T::Value> {
        seed.deserialize(self.value.ok_or_else(|| error("missing variant value"))?)
    }
    fn tuple_variant<V: Visitor<'de>>(self, len: usize, visitor: V) -> Result<V::Value> {
        self.value
            .ok_or_else(|| error("missing variant value"))?
            .deserialize_tuple(len, visitor)
    }
    fn struct_variant<V: Visitor<'de>>(
        self,
        fields: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value> {
        self.value
            .ok_or_else(|| error("missing variant value"))?
            .deserialize_struct("", fields, visitor)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    proptest! {
        #[test]
        fn root_arrays_match_general_reader(
            values in prop::collection::vec((any::<i64>(), "[a-zA-Z0-9 \"\\\\é]{0,20}"), 0..30)
        ) {
            let values: Vec<_> = values.into_iter().map(|(number, text)| {
                std::collections::BTreeMap::from([("number", number.to_string()), ("text", text)])
            }).collect();
            for text in [crate::to_string(&values).unwrap(), crate::to_compact_string(&values).unwrap()] {
                let tape = parse(text.as_bytes()).expect("root array should use the fast path");
                let (tokens, statements) = crate::parser::parse(text.as_bytes()).unwrap();
                let reference = crate::resolve::resolve_parsed(
                    text.len(), &tokens, &statements, Options::default()
                ).unwrap().root;
                prop_assert_eq!(tape.native(0), reference);
            }
        }
        #[test]
        fn borrowed_tape_matches_general_reader(
            values in prop::collection::vec((any::<i64>(), any::<bool>(), "[a-zA-Z0-9 \\\"\\\\\n\\té]{0,20}"), 0..30)
        ) {
            #[derive(Serialize)]
            struct Record { z: i64, active: bool, name: String }
            #[derive(Serialize)]
            struct Config { records: Vec<Record>, title: String }
            let config = Config {
                records: values.into_iter().map(|(z, active, name)| Record { z, active, name }).collect(),
                title: "test".into(),
            };
            for text in [crate::to_string(&config).unwrap(), crate::to_compact_string(&config).unwrap()] {
                let tape = parse(text.as_bytes()).expect("writer output should use the fast path");
                {
                    let (tokens, statements) = crate::parser::parse(text.as_bytes()).unwrap();
                    let reference = crate::resolve::resolve_parsed(
                        text.len(), &tokens, &statements, Options::default()
                    ).unwrap().root;
                    prop_assert_eq!(tape.native(0), reference);
                }
            }
        }
    }
}
