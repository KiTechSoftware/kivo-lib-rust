//! Compact intermediate representation for canonical Serde output.
use super::*;
use crate::Limits;
mod direct;
// Short strings are common in configuration keys and values. Keep them
// inline while sorting fields and rendering the document.
enum Text {
    Inline { bytes: [u8; 22], len: u8 },
    Static(&'static str),
    Heap(String),
}
impl Text {
    fn new(s: &str) -> Self {
        if s.len() <= 22 {
            let mut bytes = [0; 22];
            bytes[..s.len()].copy_from_slice(s.as_bytes());
            Self::Inline {
                bytes,
                len: s.len() as u8,
            }
        } else {
            Self::Heap(s.into())
        }
    }
    fn as_str(&self) -> &str {
        match self {
            // SAFETY: Inline bytes are copied only from a valid str in Text::new.
            Self::Inline { bytes, len } => unsafe {
                std::str::from_utf8_unchecked(&bytes[..*len as usize])
            },
            Self::Static(s) => s,
            Self::Heap(s) => s,
        }
    }
    fn into_string(self) -> String {
        match self {
            Self::Heap(s) => s,
            other => other.as_str().to_owned(),
        }
    }
}

enum Node {
    Null,
    Bool(bool),
    String(Text),
    Number(String),
    Signed(i64),
    Unsigned(u64),
    Array(Vec<Node>),
    Object(Vec<(Text, Node)>),
    Native(Box<Value>),
}

impl Node {
    fn native(self) -> Value {
        Value::new(match self {
            Self::Null => Kind::Null,
            Self::Bool(b) => Kind::Boolean(b),
            Self::String(s) => Kind::String(s.into_string()),
            Self::Number(s) => Kind::Number(s),
            Self::Signed(n) => Kind::Number(n.to_string()),
            Self::Unsigned(n) => Kind::Number(n.to_string()),
            Self::Array(a) => Kind::Array(a.into_iter().map(|v| (None, v.native())).collect()),
            Self::Object(m) => Kind::Object(
                m.into_iter()
                    .map(|(k, v)| (Name::local(k.into_string()), v.native()))
                    .collect(),
            ),
            Self::Native(v) => return *v,
        })
    }
    fn check(&self, depth: usize, count: &mut usize, limits: &Limits) -> Result<bool> {
        *count += 1;
        if depth > limits.nesting || *count > limits.visits {
            return Err(fail("KIVO_RESOURCE", "validate", "native value limit"));
        }
        match self {
            Self::Native(_) => return Ok(true),
            Self::Array(a) => {
                for v in a {
                    if v.check(depth + 1, count, limits)? {
                        return Ok(true);
                    }
                }
            }
            Self::Object(m) => {
                for (_, v) in m {
                    if v.check(depth + 1, count, limits)? {
                        return Ok(true);
                    }
                }
            }
            _ => (),
        }
        Ok(false)
    }
}

#[derive(Clone, Copy)]
struct Serializer(NativeSerializer);
impl Serializer {
    fn child(self) -> Result<Self> {
        Ok(Self(self.0.child()?))
    }
    fn field_child(self, key_bytes: usize) -> Result<Self> {
        charge_child(self.0.depth, key_bytes)?;
        Ok(Self(NativeSerializer {
            depth: self.0.depth + 1,
        }))
    }
    fn seq(self, len: Option<usize>) -> Sequence {
        Sequence {
            ser: self,
            values: Vec::with_capacity(len.unwrap_or(0).min(4096)),
            variant: None,
        }
    }
    fn map(self, len: Option<usize>) -> Mapping {
        Mapping {
            ser: self,
            values: Vec::with_capacity(len.unwrap_or(0).min(64)),
            key: None,
            variant: None,
            sorted: true,
        }
    }
}
fn wrap(name: &'static str, value: Node) -> Node {
    Node::Object(vec![(Text::Static(name), value)])
}
struct Sequence {
    ser: Serializer,
    values: Vec<Node>,
    variant: Option<&'static str>,
}
impl Sequence {
    fn push<T: Serialize + ?Sized>(&mut self, value: &T) -> Result<()> {
        // Each child is charged before it is serialized.
        self.values.push(value.serialize(self.ser.child()?)?);
        Ok(())
    }
    fn finish(self) -> Result<Node> {
        let value = Node::Array(self.values);
        Ok(match self.variant {
            Some(name) => wrap(name, value),
            None => value,
        })
    }
}
macro_rules! sequence {
    ($trait:ident, $method:ident) => {
        impl $trait for Sequence {
            type Ok = Node;
            type Error = crate::Error;
            fn $method<T: Serialize + ?Sized>(&mut self, v: &T) -> Result<()> {
                self.push(v)
            }
            fn end(self) -> Result<Node> {
                self.finish()
            }
        }
    };
}
sequence!(SerializeSeq, serialize_element);
sequence!(SerializeTuple, serialize_element);
sequence!(SerializeTupleStruct, serialize_field);
sequence!(SerializeTupleVariant, serialize_field);

struct Mapping {
    ser: Serializer,
    values: Vec<(Text, Node)>,
    key: Option<Text>,
    variant: Option<&'static str>,
    sorted: bool,
}
impl Mapping {
    fn field<T: Serialize + ?Sized>(&mut self, key: Text, value: &T) -> Result<()> {
        let value = value.serialize(self.ser.field_child(key.as_str().len())?)?;
        if self.sorted {
            if let Some((previous, _)) = self.values.last() {
                match previous.as_str().cmp(key.as_str()) {
                    std::cmp::Ordering::Less => (),
                    std::cmp::Ordering::Equal => return Err(error("duplicate map key")),
                    std::cmp::Ordering::Greater => self.sorted = false,
                }
            }
        }
        self.values.push((key, value));
        Ok(())
    }
    fn finish(mut self) -> Result<Node> {
        if self.key.is_some() {
            return Err(error("map key without value"));
        }
        if !self.sorted {
            self.values
                .sort_unstable_by(|a, b| a.0.as_str().cmp(b.0.as_str()));
        }
        if !self.sorted
            && self
                .values
                .windows(2)
                .any(|p| p[0].0.as_str() == p[1].0.as_str())
        {
            return Err(error("duplicate map key"));
        }
        let value = Node::Object(self.values);
        Ok(match self.variant {
            Some(name) => wrap(name, value),
            None => value,
        })
    }
}
impl SerializeMap for Mapping {
    type Ok = Node;
    type Error = crate::Error;
    fn serialize_key<T: Serialize + ?Sized>(&mut self, key: &T) -> Result<()> {
        if self.key.is_some() {
            return Err(error("map key without value"));
        }
        self.key = Some(match key.serialize(self.ser.child()?)? {
            Node::String(s) => s,
            Node::Native(v) => match v.kind {
                Kind::String(s) => Text::new(&s),
                _ => return Err(error("Kivo map keys must be strings")),
            },
            _ => return Err(error("Kivo map keys must be strings")),
        });
        Ok(())
    }
    fn serialize_value<T: Serialize + ?Sized>(&mut self, value: &T) -> Result<()> {
        let key = self
            .key
            .take()
            .ok_or_else(|| error("map value without key"))?;
        self.field(key, value)
    }
    fn end(self) -> Result<Node> {
        self.finish()
    }
}
macro_rules! structure {
    ($trait:ident) => {
        impl $trait for Mapping {
            type Ok = Node;
            type Error = crate::Error;
            fn serialize_field<T: Serialize + ?Sized>(
                &mut self,
                key: &'static str,
                value: &T,
            ) -> Result<()> {
                self.field(Text::Static(key), value)
            }
            fn end(self) -> Result<Node> {
                self.finish()
            }
        }
    };
}
structure!(SerializeStruct);
structure!(SerializeStructVariant);
#[inline]
fn decimal_digits(value: u64) -> usize {
    if value < 10 {
        1
    } else if value < 100 {
        2
    } else if value < 1_000 {
        3
    } else if value < 10_000 {
        4
    } else {
        value.ilog10() as usize + 1
    }
}
#[inline]
fn signed(value: i64) -> Result<Node> {
    let digits = decimal_digits(value.unsigned_abs());
    charge(0, digits + usize::from(value < 0))?;
    Ok(Node::Signed(value))
}
#[inline]
fn unsigned(value: u64) -> Result<Node> {
    let digits = decimal_digits(value);
    charge(0, digits)?;
    Ok(Node::Unsigned(value))
}
macro_rules! integers {
    ($convert:ident; $($method:ident:$ty:ty),*) => { $(
        fn $method(self, value: $ty) -> Result<Node> {
            $convert(value.into())
        }
    )* };
}
impl ser::Serializer for Serializer {
    type Ok = Node;
    type Error = crate::Error;
    type SerializeSeq = Sequence;
    type SerializeTuple = Sequence;
    type SerializeTupleStruct = Sequence;
    type SerializeTupleVariant = Sequence;
    type SerializeMap = Mapping;
    type SerializeStruct = Mapping;
    type SerializeStructVariant = Mapping;
    integers!(signed; serialize_i8:i8, serialize_i16:i16, serialize_i32:i32, serialize_i64:i64);
    integers!(unsigned; serialize_u8:u8, serialize_u16:u16, serialize_u32:u32, serialize_u64:u64);
    fn serialize_i128(self, value: i128) -> Result<Node> {
        if let Ok(n) = i64::try_from(value) {
            return signed(n);
        }
        let text = value.to_string();
        charge(0, text.len())?;
        Ok(Node::Number(text))
    }
    fn serialize_u128(self, value: u128) -> Result<Node> {
        if let Ok(n) = u64::try_from(value) {
            return unsigned(n);
        }
        let text = value.to_string();
        charge(0, text.len())?;
        Ok(Node::Number(text))
    }
    fn serialize_bool(self, v: bool) -> Result<Node> {
        Ok(Node::Bool(v))
    }
    fn serialize_f32(self, v: f32) -> Result<Node> {
        self.serialize_f64(v as f64)
    }
    fn serialize_f64(self, v: f64) -> Result<Node> {
        match float(v)?.kind {
            Kind::Number(n) => Ok(Node::Number(n)),
            _ => unreachable!(),
        }
    }
    fn serialize_char(self, v: char) -> Result<Node> {
        let mut bytes = [0; 4];
        Ok(Node::String(Text::new(v.encode_utf8(&mut bytes))))
    }
    fn serialize_str(self, v: &str) -> Result<Node> {
        charge(0, v.len())?;
        Ok(Node::String(Text::new(v)))
    }
    fn serialize_bytes(self, v: &[u8]) -> Result<Node> {
        let mut seq = self.seq(Some(v.len()));
        for b in v {
            seq.push(b)?;
        }
        seq.finish()
    }
    fn serialize_none(self) -> Result<Node> {
        Ok(Node::Null)
    }
    fn serialize_some<T: Serialize + ?Sized>(self, v: &T) -> Result<Node> {
        v.serialize(self.child()?)
    }
    fn serialize_unit(self) -> Result<Node> {
        self.serialize_none()
    }
    fn serialize_unit_struct(self, _: &'static str) -> Result<Node> {
        self.serialize_none()
    }
    fn serialize_unit_variant(self, _: &'static str, _: u32, name: &'static str) -> Result<Node> {
        charge(0, name.len())?;
        Ok(Node::String(Text::Static(name)))
    }
    fn serialize_newtype_struct<T: Serialize + ?Sized>(
        self,
        name: &'static str,
        v: &T,
    ) -> Result<Node> {
        if name == NATIVE {
            return match v.serialize(self.0.child()?)?.kind {
                Kind::String(text) => Ok(Node::Native(Box::new(unwire(&text)?))),
                _ => Err(error("invalid native envelope")),
            };
        }
        v.serialize(self.child()?)
    }
    fn serialize_newtype_variant<T: Serialize + ?Sized>(
        self,
        _: &'static str,
        _: u32,
        name: &'static str,
        v: &T,
    ) -> Result<Node> {
        charge(0, name.len())?;
        Ok(wrap(name, v.serialize(self.child()?)?))
    }
    fn serialize_seq(self, len: Option<usize>) -> Result<Sequence> {
        Ok(self.seq(len))
    }
    fn serialize_tuple(self, len: usize) -> Result<Sequence> {
        Ok(self.seq(Some(len)))
    }
    fn serialize_tuple_struct(self, _: &'static str, len: usize) -> Result<Sequence> {
        Ok(self.seq(Some(len)))
    }
    fn serialize_tuple_variant(
        self,
        _: &'static str,
        _: u32,
        name: &'static str,
        len: usize,
    ) -> Result<Sequence> {
        charge(0, name.len())?;
        let mut seq = self.seq(Some(len));
        seq.variant = Some(name);
        Ok(seq)
    }
    fn serialize_map(self, len: Option<usize>) -> Result<Mapping> {
        Ok(self.map(len))
    }
    fn serialize_struct(self, _: &'static str, len: usize) -> Result<Mapping> {
        Ok(self.map(Some(len)))
    }
    fn serialize_struct_variant(
        self,
        _: &'static str,
        _: u32,
        name: &'static str,
        len: usize,
    ) -> Result<Mapping> {
        charge(0, name.len())?;
        let mut map = self.map(Some(len));
        map.variant = Some(name);
        Ok(map)
    }
}

struct Printer {
    out: String,
    limit: usize,
}
impl Printer {
    // Common configuration maps contain only bare keys and integer values.
    // Render them in one pass after checking the entire shape.
    fn flat_integers(&mut self, fields: &[(Text, Node)]) -> bool {
        if !fields.iter().all(|(key, value)| {
            crate::canonical::bare(key.as_str())
                && matches!(value, Node::Signed(_) | Node::Unsigned(_))
        }) {
            return false;
        }
        for (key, value) in fields {
            if self.out.len() > self.limit {
                break;
            }
            self.out.push_str(key.as_str());
            self.out.push_str(" = ");
            match value {
                Node::Signed(n) => self.integer(n.unsigned_abs(), *n < 0),
                Node::Unsigned(n) => self.integer(*n, false),
                _ => unreachable!(),
            }
            self.out.push('\n');
        }
        true
    }
    fn put(&mut self, text: &str) {
        if self.out.len() <= self.limit {
            self.out.push_str(text);
        }
    }
    fn integer(&mut self, mut value: u64, negative: bool) {
        let mut digits = [0u8; 20];
        let mut pos = digits.len();
        loop {
            pos -= 1;
            digits[pos] = b'0' + (value % 10) as u8;
            value /= 10;
            if value == 0 {
                break;
            }
        }
        if negative {
            self.put("-");
        }
        self.put(std::str::from_utf8(&digits[pos..]).unwrap());
    }
    fn indent(&mut self, depth: usize) {
        if self.out.len() <= self.limit {
            if let Some(spaces) = crate::canonical::SPACES.get(..depth * 4) {
                self.out.push_str(spaces);
            } else {
                self.out.extend(std::iter::repeat_n(' ', depth * 4));
            }
        }
    }
    fn quoted(&mut self, text: &str) {
        if self.out.len() > self.limit {
            return;
        }
        let original_len = self.out.len();
        self.out.push('"');
        let mut start = 0;
        for (i, b) in text.bytes().enumerate() {
            let escape = match b {
                b'"' => "\\\"",
                b'\\' => "\\\\",
                b'\n' => "\\n",
                b'\r' => "\\r",
                b'\t' => "\\t",
                8 => "\\b",
                12 => "\\f",
                0..=31 => {
                    self.out.truncate(original_len);
                    self.put(&crate::canonical::quote(text));
                    return;
                }
                _ => continue,
            };
            self.out.push_str(&text[start..i]);
            self.out.push_str(escape);
            if self.out.len() > self.limit {
                return;
            }
            start = i + 1;
        }
        self.out.push_str(&text[start..]);
        self.out.push('"');
    }
    fn name(&mut self, name: &str) {
        if crate::canonical::bare(name) {
            self.put(name);
        } else {
            self.quoted(name);
        }
    }
    fn named(&mut self, name: &str, value: &Node, depth: usize, root: bool) {
        self.name(name);
        if matches!(value, Node::Object(_)) && !(root && name == "schema") {
            self.put(" ");
        } else {
            self.put(" = ");
        }
        self.value(value, depth);
    }
    fn value(&mut self, value: &Node, depth: usize) {
        match value {
            Node::Null => self.put("null"),
            Node::Bool(b) => self.put(if *b { "true" } else { "false" }),
            Node::String(s) => self.quoted(s.as_str()),
            Node::Number(s) => self.put(s),
            Node::Signed(n) => self.integer(n.unsigned_abs(), *n < 0),
            Node::Unsigned(n) => self.integer(*n, false),
            Node::Object(m) => {
                if m.is_empty() {
                    self.put("{}");
                    return;
                }
                self.put("{\n");
                for (i, (name, v)) in m.iter().enumerate() {
                    self.indent(depth + 1);
                    self.named(name.as_str(), v, depth + 1, false);
                    if i + 1 < m.len() {
                        self.put(",");
                    }
                    self.put("\n");
                }
                self.indent(depth);
                self.put("}");
            }
            Node::Array(a) => {
                if a.is_empty() {
                    self.put("[]");
                    return;
                }
                self.put("[\n");
                for (i, v) in a.iter().enumerate() {
                    self.indent(depth + 1);
                    self.value(v, depth + 1);
                    if i + 1 < a.len() {
                        self.put(",");
                    }
                    self.put("\n");
                }
                self.indent(depth);
                self.put("]");
            }
            Node::Native(_) => unreachable!(),
        }
    }
}
pub(super) fn to_string<T: Serialize + ?Sized>(value: &T) -> Result<String> {
    if crate::limits::current() == Limits::default() {
        direct::to_string(value, false)
    } else {
        tree_to_string(value)
    }
}
pub(super) fn to_compact_string<T: Serialize + ?Sized>(value: &T) -> Result<String> {
    direct::to_string(value, true)
}
#[allow(dead_code)]
fn tree_to_string<T: Serialize + ?Sized>(value: &T) -> Result<String> {
    let node = budgeted(|| {
        charge(1, 32)?;
        value.serialize(Serializer(NativeSerializer { depth: 0 }))
    })?;
    let limits = crate::limits::current();
    let mut count = 0;
    if node.check(0, &mut count, &limits)? {
        return crate::canonical(&node.native());
    }
    let mut printer = Printer {
        out: String::with_capacity(count.saturating_mul(16).min(limits.expansion_bytes)),
        limit: limits.expansion_bytes,
    };
    match &node {
        Node::Object(m) if !m.is_empty() && printer.flat_integers(m) => (),
        Node::Object(m) if !m.is_empty() => {
            for (name, value) in m {
                printer.named(name.as_str(), value, 0, true);
                printer.put("\n");
            }
        }
        _ => {
            printer.value(&node, 0);
            printer.put("\n");
        }
    }
    if printer.out.len() > printer.limit {
        return Err(fail("KIVO_RESOURCE", "format", "output limit"));
    }
    Ok(printer.out)
}
