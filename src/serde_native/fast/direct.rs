//! Write canonical text while traversing Serde values. Object field ranges
//! are reordered in place after serialization, so user serializers run once.
use super::*;
use smallvec::SmallVec;
use std::cell::RefCell;
mod compact;

struct Writer {
    out: String,
    scratch: String,
    native: Vec<Value>,
    limit: usize,
    root_object: bool,
    compact: bool,
    reserved: bool,
}
impl Writer {
    fn reserve_for(&mut self, start: usize, count: usize, total: Option<usize>) {
        // Estimate from emitted data, never solely from an arbitrary Serde hint.
        if !self.reserved && count == 4 && total.is_some_and(|n| n >= 32) {
            let written = self.out.len().saturating_sub(start);
            let estimate = written.saturating_mul(total.unwrap()) / count;
            let extra = estimate
                .saturating_sub(written)
                .min(256 * 1024)
                .min(self.limit.saturating_sub(self.out.len()));
            self.out.reserve_exact(extra);
            self.reserved = true;
        }
    }
    #[inline]
    fn check(&self) -> Result<()> {
        if self.out.len() > self.limit {
            Err(fail("KIVO_RESOURCE", "format", "output limit"))
        } else {
            Ok(())
        }
    }
    #[inline]
    fn indent(&mut self, depth: usize) {
        if self.compact {
            return;
        }
        if let Some(s) = crate::canonical::SPACES.get(..depth * 4) {
            self.out.push_str(s);
        } else {
            self.out.extend(std::iter::repeat_n(' ', depth * 4));
        }
    }
    #[inline(always)]
    fn quote(&mut self, s: &str) {
        if s.bytes().all(|b| b >= 32 && b != b'"' && b != b'\\') {
            self.out.push('"');
            self.out.push_str(s);
            self.out.push('"');
            return;
        }
        self.quote_escaped(s);
    }
    #[cold]
    fn quote_escaped(&mut self, s: &str) {
        let original = self.out.len();
        self.out.push('"');
        let mut start = 0;
        for (i, b) in s.bytes().enumerate() {
            let escape = match b {
                b'"' => "\\\"",
                b'\\' => "\\\\",
                b'\n' => "\\n",
                b'\r' => "\\r",
                b'\t' => "\\t",
                8 => "\\b",
                12 => "\\f",
                0..=31 => {
                    self.out.truncate(original);
                    self.out.push_str(&crate::canonical::quote(s));
                    return;
                }
                _ => continue,
            };
            self.out.push_str(&s[start..i]);
            self.out.push_str(escape);
            start = i + 1;
        }
        self.out.push_str(&s[start..]);
        self.out.push('"');
    }
    #[inline]
    fn integer(&mut self, magnitude: u64, negative: bool) {
        if negative {
            self.out.push('-');
        }
        let mut buffer = itoa::Buffer::new();
        self.out.push_str(buffer.format(magnitude));
    }
    #[inline(always)]
    fn prefix(&mut self, place: Place<'_>, object: bool) {
        match place {
            Place::Root => (),
            Place::Element(depth) => self.indent(depth),
            Place::Field(name, depth, root_parent) => {
                self.indent(depth);
                if crate::canonical::bare(name) {
                    self.out.push_str(name);
                } else {
                    self.quote(name);
                }
                if object && !(root_parent && name == "schema") {
                    self.out.push(' ');
                } else {
                    self.out.push_str(if self.compact { "=" } else { " = " });
                }
            }
        }
    }
}
#[derive(Clone, Copy)]
enum Place<'a> {
    Root,
    Field(&'a str, usize, bool),
    Element(usize),
}
impl Place<'_> {
    fn depth(self) -> usize {
        match self {
            Self::Root => 0,
            Self::Field(_, d, _) | Self::Element(d) => d,
        }
    }
}
#[derive(Clone, Copy)]
struct Direct<'a> {
    writer: &'a RefCell<Writer>,
    budget: &'a std::cell::RefCell<Option<BudgetState>>,
    place: Place<'a>,
    ser: NativeSerializer,
}
impl<'a> Direct<'a> {
    #[inline(always)]
    fn scalar(self, f: impl FnOnce(&mut Writer)) -> Result<()> {
        let mut w = self.writer.borrow_mut();
        w.prefix(self.place, false);
        f(&mut w);
        w.check()
    }
    #[inline(always)]
    fn child<'b>(self, place: Place<'b>, bytes: usize) -> Result<Direct<'b>>
    where
        'a: 'b,
    {
        charge_child_in(self.budget, self.ser.depth, bytes)?;
        Ok(Direct {
            writer: self.writer,
            budget: self.budget,
            place,
            ser: NativeSerializer {
                depth: self.ser.depth + 1,
            },
        })
    }
    #[inline]
    fn map(self, len: Option<usize>) -> Result<Map<'a>> {
        let root = matches!(self.place, Place::Root);
        if root {
            self.writer.borrow_mut().root_object = true;
        }
        if !root {
            let mut w = self.writer.borrow_mut();
            w.prefix(self.place, true);
            w.out.push('{');
            w.check()?;
        }
        Ok(Map {
            ser: self,
            fields: SmallVec::with_capacity(len.unwrap_or(0).min(64)),
            key: None,
            root,
            sorted: true,
            wrapper: None,
            compact: self.writer.borrow().compact,
            start: self.writer.borrow().out.len(),
            len,
        })
    }
    #[inline]
    fn seq(self, len: Option<usize>) -> Result<Seq<'a>> {
        let mut w = self.writer.borrow_mut();
        w.prefix(self.place, false);
        w.out.push('[');
        w.check()?;
        Ok(Seq {
            ser: self,
            count: 0,
            wrapper: None,
            len,
            start: w.out.len(),
        })
    }
    // Open the single-field object used for externally tagged variants.
    fn variant(self, name: &'static str) -> Result<(Direct<'a>, Wrapper)> {
        let root = matches!(self.place, Place::Root);
        let depth = self.place.depth();
        {
            let mut w = self.writer.borrow_mut();
            if root {
                w.root_object = true;
            }
            if !root {
                w.prefix(self.place, true);
                w.out.push('{');
            }
            if !root && !w.compact {
                w.out.push('\n');
            }
        }
        let child = self.child(
            Place::Field(name, if root { 0 } else { depth + 1 }, root),
            name.len(),
        )?;
        Ok((child, Wrapper { root, depth }))
    }
}
#[derive(Clone, Copy)]
struct Wrapper {
    root: bool,
    depth: usize,
}
impl Wrapper {
    fn close(self, writer: &RefCell<Writer>) -> Result<()> {
        if !self.root {
            let mut w = writer.borrow_mut();
            if !w.compact {
                w.out.push('\n');
                w.indent(self.depth);
            }
            w.out.push('}');
            w.check()?;
        }
        Ok(())
    }
}
struct Field {
    key: Text,
    start: usize,
    end: usize,
}
struct Map<'a> {
    ser: Direct<'a>,
    fields: SmallVec<[Field; 4]>,
    key: Option<Text>,
    root: bool,
    sorted: bool,
    wrapper: Option<Wrapper>,
    compact: bool,
    start: usize,
    len: Option<usize>,
}
impl Map<'_> {
    #[inline(always)]
    fn field<T: Serialize + ?Sized>(&mut self, key: Text, value: &T) -> Result<()> {
        if self.compact {
            if self.fields.len() < 8 {
                if self
                    .fields
                    .iter()
                    .any(|field| field.key.as_str() == key.as_str())
                {
                    return Err(error("duplicate map key"));
                }
            } else {
                self.sorted = false;
            }
        } else if self.sorted {
            if let Some(last) = self.fields.last() {
                match last.key.as_str().cmp(key.as_str()) {
                    std::cmp::Ordering::Less => (),
                    std::cmp::Ordering::Equal => return Err(error("duplicate map key")),
                    std::cmp::Ordering::Greater => self.sorted = false,
                }
            }
        }
        let start = {
            let mut w = self.ser.writer.borrow_mut();
            if self.fields.is_empty() {
                if !self.root && !w.compact {
                    w.out.push('\n');
                }
            } else {
                let separator = if self.root {
                    "\n"
                } else if w.compact {
                    ","
                } else {
                    ",\n"
                };
                w.out.push_str(separator);
            }
            if self.compact {
                0
            } else {
                w.out.len()
            }
        };
        let depth = if self.root {
            0
        } else {
            self.ser.place.depth() + 1
        };
        value.serialize(self.ser.child(
            Place::Field(key.as_str(), depth, self.root),
            key.as_str().len(),
        )?)?;
        let end = if self.compact {
            0
        } else {
            self.ser.writer.borrow().out.len()
        };
        self.fields.push(Field { key, start, end });
        if self.fields.len() == 4 && self.len.is_some_and(|n| n >= 32) {
            self.ser
                .writer
                .borrow_mut()
                .reserve_for(self.start, self.fields.len(), self.len);
        }
        Ok(())
    }
    fn finish(mut self) -> Result<()> {
        if self.key.is_some() {
            return Err(error("map key without value"));
        }
        let mut w = self.ser.writer.borrow_mut();
        if !self.sorted {
            let start = self.fields.first().unwrap().start;
            let end = self.fields.last().unwrap().end;
            self.fields
                .sort_unstable_by(|a, b| a.key.as_str().cmp(b.key.as_str()));
            if self
                .fields
                .windows(2)
                .any(|p| p[0].key.as_str() == p[1].key.as_str())
            {
                return Err(error("duplicate map key"));
            }
            if !w.compact {
                let Writer { out, scratch, .. } = &mut *w;
                scratch.clear();
                for (i, field) in self.fields.iter().enumerate() {
                    if i != 0 {
                        scratch.push_str(if self.root { "\n" } else { ",\n" });
                    }
                    scratch.push_str(&out[field.start..field.end]);
                }
                out.replace_range(start..end, scratch);
            }
        }
        if self.root {
            if self.fields.is_empty() {
                w.out.push_str("{}");
            }
        } else {
            if !self.fields.is_empty() && !w.compact {
                w.out.push('\n');
                w.indent(self.ser.place.depth());
            }
            w.out.push('}');
        }
        w.check()?;
        drop(w);
        if let Some(wrapper) = self.wrapper {
            wrapper.close(self.ser.writer)?;
        }
        Ok(())
    }
}
impl SerializeMap for Map<'_> {
    type Ok = ();
    type Error = crate::Error;
    fn serialize_key<T: Serialize + ?Sized>(&mut self, key: &T) -> Result<()> {
        if self.key.is_some() {
            return Err(error("map key without value"));
        }
        self.key = Some(match key.serialize(Serializer(self.ser.ser.child()?))? {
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
    fn end(self) -> Result<()> {
        self.finish()
    }
}
macro_rules! structure {
    ($trait:ident) => {
        impl $trait for Map<'_> {
            type Ok = ();
            type Error = crate::Error;
            fn serialize_field<T: Serialize + ?Sized>(
                &mut self,
                key: &'static str,
                value: &T,
            ) -> Result<()> {
                self.field(Text::Static(key), value)
            }
            fn end(self) -> Result<()> {
                self.finish()
            }
        }
    };
}
structure!(SerializeStruct);
structure!(SerializeStructVariant);

struct Seq<'a> {
    ser: Direct<'a>,
    count: usize,
    wrapper: Option<Wrapper>,
    len: Option<usize>,
    start: usize,
}
impl Seq<'_> {
    #[inline]
    fn element<T: Serialize + ?Sized>(&mut self, v: &T) -> Result<()> {
        {
            let mut w = self.ser.writer.borrow_mut();
            if w.compact {
                if self.count != 0 {
                    w.out.push(',');
                }
            } else {
                w.out.push_str(if self.count == 0 { "\n" } else { ",\n" });
            }
        }
        v.serialize(
            self.ser
                .child(Place::Element(self.ser.place.depth() + 1), 0)?,
        )?;
        self.count += 1;
        // Estimate a large sequence from actual output instead of trusting
        // arbitrary Serde size hints. Reserve at most once per document.
        if self.count == 4 && self.len.is_some_and(|n| n >= 32) {
            self.ser
                .writer
                .borrow_mut()
                .reserve_for(self.start, self.count, self.len);
        }
        Ok(())
    }
    fn finish(self) -> Result<()> {
        let mut w = self.ser.writer.borrow_mut();
        if self.count > 0 && !w.compact {
            w.out.push('\n');
            w.indent(self.ser.place.depth());
        }
        w.out.push(']');
        w.check()?;
        drop(w);
        if let Some(wrapper) = self.wrapper {
            wrapper.close(self.ser.writer)?;
        }
        Ok(())
    }
}
macro_rules! sequence {
    ($trait:ident, $method:ident) => {
        impl $trait for Seq<'_> {
            type Ok = ();
            type Error = crate::Error;
            fn $method<T: Serialize + ?Sized>(&mut self, v: &T) -> Result<()> {
                self.element(v)
            }
            fn end(self) -> Result<()> {
                self.finish()
            }
        }
    };
}
sequence!(SerializeSeq, serialize_element);
sequence!(SerializeTuple, serialize_element);
sequence!(SerializeTupleStruct, serialize_field);
sequence!(SerializeTupleVariant, serialize_field);
macro_rules! integer {
    ($method:ident, $ty:ty, $signed:expr) => {
        #[inline]
        fn $method(self, v: $ty) -> Result<()> {
            let n = v as i128;
            let magnitude = n.unsigned_abs() as u64;
            charge_in(
                self.budget,
                0,
                decimal_digits(magnitude) + usize::from($signed && n < 0),
            )?;
            self.scalar(|w| w.integer(magnitude, $signed && n < 0))
        }
    };
}
impl<'a> ser::Serializer for Direct<'a> {
    type Ok = ();
    type Error = crate::Error;
    type SerializeSeq = Seq<'a>;
    type SerializeTuple = Seq<'a>;
    type SerializeTupleStruct = Seq<'a>;
    type SerializeTupleVariant = Seq<'a>;
    type SerializeMap = Map<'a>;
    type SerializeStruct = Map<'a>;
    type SerializeStructVariant = Map<'a>;
    integer!(serialize_i8, i8, true);
    integer!(serialize_i16, i16, true);
    integer!(serialize_i32, i32, true);
    integer!(serialize_i64, i64, true);
    integer!(serialize_u8, u8, false);
    integer!(serialize_u16, u16, false);
    integer!(serialize_u32, u32, false);
    integer!(serialize_u64, u64, false);
    fn serialize_i128(self, v: i128) -> Result<()> {
        if let Ok(n) = i64::try_from(v) {
            return self.serialize_i64(n);
        }
        let s = v.to_string();
        charge_in(self.budget, 0, s.len())?;
        self.scalar(|w| w.out.push_str(&s))
    }
    fn serialize_u128(self, v: u128) -> Result<()> {
        if let Ok(n) = u64::try_from(v) {
            return self.serialize_u64(n);
        }
        let s = v.to_string();
        charge_in(self.budget, 0, s.len())?;
        self.scalar(|w| w.out.push_str(&s))
    }
    #[inline]
    fn serialize_bool(self, v: bool) -> Result<()> {
        self.scalar(|w| w.out.push_str(if v { "true" } else { "false" }))
    }
    fn serialize_f32(self, v: f32) -> Result<()> {
        self.serialize_f64(v as f64)
    }
    fn serialize_f64(self, v: f64) -> Result<()> {
        match float(v)?.kind {
            Kind::Number(s) => self.scalar(|w| w.out.push_str(&s)),
            _ => unreachable!(),
        }
    }
    fn serialize_char(self, v: char) -> Result<()> {
        let mut buf = [0; 4];
        self.scalar(|w| w.quote(v.encode_utf8(&mut buf)))
    }
    #[inline]
    fn serialize_str(self, v: &str) -> Result<()> {
        charge_in(self.budget, 0, v.len())?;
        self.scalar(|w| w.quote(v))
    }
    fn serialize_bytes(self, v: &[u8]) -> Result<()> {
        let mut seq = self.seq(Some(v.len()))?;
        for b in v {
            seq.element(b)?;
        }
        seq.finish()
    }
    fn serialize_none(self) -> Result<()> {
        self.scalar(|w| w.out.push_str("null"))
    }
    fn serialize_some<T: Serialize + ?Sized>(self, v: &T) -> Result<()> {
        v.serialize(self.child(self.place, 0)?)
    }
    fn serialize_unit(self) -> Result<()> {
        self.serialize_none()
    }
    fn serialize_unit_struct(self, _: &'static str) -> Result<()> {
        self.serialize_none()
    }
    fn serialize_unit_variant(self, _: &'static str, _: u32, name: &'static str) -> Result<()> {
        charge_in(self.budget, 0, name.len())?;
        self.scalar(|w| w.quote(name))
    }
    fn serialize_newtype_struct<T: Serialize + ?Sized>(
        self,
        name: &'static str,
        v: &T,
    ) -> Result<()> {
        if name == NATIVE {
            let child = self.ser.child()?;
            let native = match v.serialize(child)?.kind {
                Kind::String(s) => unwire(&s)?,
                _ => return Err(error("invalid native envelope")),
            };
            let mut w = self.writer.borrow_mut();
            w.prefix(self.place, false);
            let id = w.native.len();
            w.native.push(native);
            w.out.push('\0');
            w.out.push_str(&id.to_string());
            w.out.push('\0');
            w.check()
        } else {
            v.serialize(self.child(self.place, 0)?)
        }
    }
    fn serialize_newtype_variant<T: Serialize + ?Sized>(
        self,
        _: &'static str,
        _: u32,
        name: &'static str,
        v: &T,
    ) -> Result<()> {
        let (child, wrapper) = self.variant(name)?;
        v.serialize(child)?;
        wrapper.close(self.writer)
    }
    fn serialize_seq(self, len: Option<usize>) -> Result<Seq<'a>> {
        self.seq(len)
    }
    fn serialize_tuple(self, len: usize) -> Result<Seq<'a>> {
        self.seq(Some(len))
    }
    fn serialize_tuple_struct(self, _: &'static str, len: usize) -> Result<Seq<'a>> {
        self.seq(Some(len))
    }
    fn serialize_tuple_variant(
        self,
        _: &'static str,
        _: u32,
        name: &'static str,
        len: usize,
    ) -> Result<Seq<'a>> {
        let (child, wrapper) = self.variant(name)?;
        let mut seq = child.seq(Some(len))?;
        seq.wrapper = Some(wrapper);
        Ok(seq)
    }
    fn serialize_map(self, len: Option<usize>) -> Result<Map<'a>> {
        self.map(len)
    }
    fn serialize_struct(self, _: &'static str, len: usize) -> Result<Map<'a>> {
        self.map(Some(len))
    }
    fn serialize_struct_variant(
        self,
        _: &'static str,
        _: u32,
        name: &'static str,
        len: usize,
    ) -> Result<Map<'a>> {
        let (child, wrapper) = self.variant(name)?;
        let mut map = child.map(Some(len))?;
        map.wrapper = Some(wrapper);
        Ok(map)
    }
}
pub(super) fn to_string<T: Serialize + ?Sized>(value: &T, compact: bool) -> Result<String> {
    if compact {
        return compact::to_string(value);
    }
    budgeted(|| {
        BUDGET.with(|budget| {
            charge_in(budget, 1, 32)?;
            let writer = RefCell::new(Writer {
                out: String::new(),
                scratch: String::new(),
                native: Vec::new(),
                limit: crate::limits::current().expansion_bytes,
                root_object: false,
                compact,
                reserved: false,
            });
            value.serialize(Direct {
                writer: &writer,
                budget,
                place: Place::Root,
                ser: NativeSerializer { depth: 0 },
            })?;
            finish(writer.into_inner())
        })
    })
}

fn finish(writer: Writer) -> Result<String> {
    let mut w = writer;
    w.out.push('\n');
    w.check()?;
    if w.native.is_empty() {
        return Ok(w.out);
    }
    if w.native.len() == 1 && w.out == "\x000\x00\n" {
        return crate::canonical(&w.native[0]);
    }
    // Native values can carry namespaces and attributes, which require
    // document-wide canonicalization. Use placeholders that cannot occur
    // in quoted source, then replace them in the resolved tree.
    let mut sentinel = "__kivo_native_placeholder__".to_owned();
    while w.out.contains(&sentinel) {
        sentinel.push('_');
    }
    let mut source = String::new();
    let mut parts = w.out.split('\0');
    source.push_str(parts.next().unwrap_or(""));
    while let Some(id) = parts.next() {
        let i = id
            .parse::<usize>()
            .ok()
            .filter(|&i| i < w.native.len())
            .ok_or_else(|| error("invalid native placeholder"))?;
        source.push_str(&crate::canonical::quote(&format!("{sentinel}{i}")));
        source.push_str(
            parts
                .next()
                .ok_or_else(|| error("invalid native placeholder"))?,
        );
    }
    let wrapped = if w.root_object {
        format!("__root {{\n{source}}}\n")
    } else {
        format!("__root = {source}")
    };
    let doc = crate::read_document(wrapped.as_bytes(), Default::default())?;
    let mut root = doc
        .root
        .get("__root")
        .ok_or_else(|| error("missing native root"))?
        .clone();
    // Field sorting may change the order of native values. Each marker
    // carries its own index in the temporary string.
    fn replace_indexed(v: &mut Value, sentinel: &str, native: &[Value]) {
        match &mut v.kind {
            Kind::String(s) => {
                if let Some(i) = s
                    .strip_prefix(sentinel)
                    .and_then(|s| s.parse::<usize>().ok())
                {
                    if let Some(n) = native.get(i) {
                        *v = n.clone();
                    }
                }
            }
            Kind::Object(m) => {
                for v in m.values_mut() {
                    replace_indexed(v, sentinel, native);
                }
            }
            Kind::Array(a) => {
                for (_, v) in a {
                    replace_indexed(v, sentinel, native);
                }
            }
            _ => (),
        }
    }
    replace_indexed(&mut root, &sentinel, &w.native);
    crate::canonical(&root)
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;
    use serde_json::Value as Json;

    fn previous<T: Serialize + ?Sized>(value: &T) -> Result<String> {
        budgeted(|| {
            BUDGET.with(|budget| {
                charge_in(budget, 1, 32)?;
                let writer = RefCell::new(Writer {
                    out: String::new(),
                    scratch: String::new(),
                    native: Vec::new(),
                    limit: crate::limits::current().expansion_bytes,
                    root_object: false,
                    compact: true,
                    reserved: false,
                });
                value.serialize(Direct {
                    writer: &writer,
                    budget,
                    place: Place::Root,
                    ser: NativeSerializer { depth: 0 },
                })?;
                finish(writer.into_inner())
            })
        })
    }
    #[test]
    fn compact_variants_and_native_match_previous_writer() {
        #[derive(Serialize)]
        enum Variant {
            Unit,
            Newtype(Vec<i64>),
            Tuple(i64, String),
            Struct { z: bool, a: String },
        }
        for value in [
            Variant::Unit,
            Variant::Newtype(vec![1, -2]),
            Variant::Tuple(i64::MIN, "text".into()),
            Variant::Struct {
                z: true,
                a: "text".into(),
            },
        ] {
            assert_eq!(
                compact::to_string(&value).unwrap(),
                previous(&value).unwrap()
            );
            let values = vec![value];
            assert_eq!(
                compact::to_string(&values).unwrap(),
                previous(&values).unwrap()
            );
        }
        let native = crate::read_document(b"x(@tag=\"a\") = [1, 2]", Default::default())
            .unwrap()
            .root;
        assert_eq!(
            compact::to_string(&native).unwrap(),
            previous(&native).unwrap()
        );
        assert_eq!(
            compact::to_string(&vec![native.clone()]).unwrap(),
            previous(&vec![native]).unwrap()
        );
    }
    proptest! {
        #[test]
        fn compact_matches_previous_writer(value in prop_oneof![
            Just(Json::Null),
            any::<bool>().prop_map(Json::Bool),
            any::<i64>().prop_map(Json::from),
            "[a-zé ,\\\\\n\"]{0,16}".prop_map(Json::String),
        ].prop_recursive(5, 80, 5, |inner| prop_oneof![
            prop::collection::vec(inner.clone(), 0..5).prop_map(Json::Array),
            prop::collection::btree_map("[a-zA-Z_ -]{1,10}", inner, 0..10)
                .prop_map(|m| Json::Object(m.into_iter().collect())),
        ])) {
            prop_assert_eq!(compact::to_string(&value).unwrap(), previous(&value).unwrap());
        }
    }
}
