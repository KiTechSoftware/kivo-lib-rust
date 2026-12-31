use crate::{
    Kind, Name, Options, Result, Value,
    native::{fail, number, rational},
    read_document,
};
use num_rational::BigRational;
use num_traits::{One, ToPrimitive, Zero};
use serde::{
    Deserialize, Serialize,
    de::{self, DeserializeOwned, EnumAccess, MapAccess, SeqAccess, VariantAccess, Visitor},
    ser::{
        self, SerializeMap, SerializeSeq, SerializeStruct, SerializeStructVariant, SerializeTuple,
        SerializeTupleStruct, SerializeTupleVariant,
    },
};
use std::{
    collections::BTreeMap,
    fmt,
    io::{Read, Write},
};

const NATIVE: &str = "$kivo::Value";
mod fast;
mod stream;
mod streaming;
mod transient;
pub use streaming::{read_fields, read_sequence, write_fields, write_sequence};
fn error(msg: &str) -> crate::Error {
    fail("KIVO_REPRESENTATION", "resolve", msg)
}
impl ser::Error for crate::Error {
    fn custom<T: fmt::Display>(msg: T) -> Self {
        serde_error(msg)
    }
}
impl de::Error for crate::Error {
    fn custom<T: fmt::Display>(msg: T) -> Self {
        serde_error(msg)
    }
}
fn serde_error(msg: impl fmt::Display) -> crate::Error {
    let message = msg.to_string();
    if message.starts_with("KIVO_RESOURCE:") {
        fail("KIVO_RESOURCE", "resolve", &message)
    } else {
        error(&message)
    }
}
#[derive(Clone, Copy, Default)]
struct Budget {
    nodes: usize,
    bytes: usize,
}
#[derive(Clone, Copy)]
struct BudgetState {
    used: Budget,
    visits: usize,
    expansion_bytes: usize,
    nesting: usize,
}
impl BudgetState {
    fn new(limits: crate::Limits) -> Self {
        Self {
            used: Budget::default(),
            visits: limits.visits,
            expansion_bytes: limits.expansion_bytes,
            nesting: limits.nesting,
        }
    }
    fn set_limits(&mut self, limits: crate::Limits) {
        self.visits = limits.visits;
        self.expansion_bytes = limits.expansion_bytes;
        self.nesting = limits.nesting;
    }
}
thread_local! {
    static BUDGET: std::cell::RefCell<Option<BudgetState>> = const { std::cell::RefCell::new(None) };
}
pub(crate) fn update_budget_limits(limits: crate::Limits) {
    BUDGET.with(|cell| {
        if let Some(state) = cell.borrow_mut().as_mut() {
            state.set_limits(limits);
        }
    });
}
struct BudgetScope(bool);
impl Drop for BudgetScope {
    fn drop(&mut self) {
        if self.0 {
            BUDGET.with(|b| *b.borrow_mut() = None);
        }
    }
}
fn budgeted<T>(f: impl FnOnce() -> Result<T>) -> Result<T> {
    let owner = BUDGET.with(|b| {
        let mut slot = b.borrow_mut();
        if slot.is_none() {
            *slot = Some(BudgetState::new(crate::limits::current()));
            true
        } else {
            false
        }
    });
    let _scope = BudgetScope(owner);
    f()
}
#[inline]
fn charge(nodes: usize, bytes: usize) -> Result<()> {
    BUDGET.with(|cell| charge_in(cell, nodes, bytes))
}
#[inline]
fn charge_in(
    cell: &std::cell::RefCell<Option<BudgetState>>,
    nodes: usize,
    bytes: usize,
) -> Result<()> {
    let mut slot = cell.borrow_mut();
    let b = slot.get_or_insert_with(|| BudgetState::new(crate::limits::current()));
    b.used.nodes = b.used.nodes.saturating_add(nodes);
    b.used.bytes = b.used.bytes.saturating_add(bytes);
    if b.used.nodes > b.visits || b.used.bytes > b.expansion_bytes {
        return Err(fail("KIVO_RESOURCE", "resolve", "Serde aggregate limit"));
    }
    Ok(())
}
#[inline]
fn charge_child(depth: usize, extra_bytes: usize) -> Result<()> {
    BUDGET.with(|cell| charge_child_in(cell, depth, extra_bytes))
}
#[inline]
fn charge_child_in(
    cell: &std::cell::RefCell<Option<BudgetState>>,
    depth: usize,
    extra_bytes: usize,
) -> Result<()> {
    let mut slot = cell.borrow_mut();
    let state = slot.get_or_insert_with(|| BudgetState::new(crate::limits::current()));
    if depth >= state.nesting {
        return Err(fail("KIVO_RESOURCE", "resolve", "Serde nesting limit"));
    }
    state.used.nodes = state.used.nodes.saturating_add(1);
    state.used.bytes = state
        .used
        .bytes
        .saturating_add(32)
        .saturating_add(extra_bytes);
    if state.used.nodes > state.visits || state.used.bytes > state.expansion_bytes {
        return Err(fail("KIVO_RESOURCE", "resolve", "Serde aggregate limit"));
    }
    Ok(())
}
fn charge_name(n: &Name) -> Result<()> {
    charge(0, n.local.len().saturating_add(n.namespace.len()))
}
// A flat internal representation retains lexical namespace scopes as well as
// resolved names. Child indices always precede their parent.
#[derive(Serialize, Deserialize)]
struct WireNode {
    kind: WireKind,
    #[serde(deserialize_with = "bounded_vec")]
    attributes: Vec<(Name, usize)>,
    namespaces: BTreeMap<String, String>,
}
#[derive(Serialize, Deserialize)]
enum WireKind {
    Object(#[serde(deserialize_with = "bounded_vec")] Vec<(Name, usize)>),
    Array(#[serde(deserialize_with = "bounded_vec")] Vec<(Option<Name>, usize)>),
    String(String),
    Number(String),
    Boolean(bool),
    Null,
}
// Charge each sequence entry before deserializing it. The same budget covers
// nodes and their references, including attributes and array entries.
fn bounded_vec<'de, D, T>(deserializer: D) -> std::result::Result<Vec<T>, D::Error>
where
    D: de::Deserializer<'de>,
    T: Deserialize<'de>,
{
    struct Entry<T>(std::marker::PhantomData<T>);
    impl<'de, T: Deserialize<'de>> de::DeserializeSeed<'de> for Entry<T> {
        type Value = T;
        fn deserialize<D: de::Deserializer<'de>>(self, d: D) -> std::result::Result<T, D::Error> {
            charge(1, 32).map_err(de::Error::custom)?;
            T::deserialize(d)
        }
    }
    struct Entries<T>(std::marker::PhantomData<T>);
    impl<'de, T: Deserialize<'de>> Visitor<'de> for Entries<T> {
        type Value = Vec<T>;
        fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
            f.write_str("a bounded sequence")
        }
        fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> std::result::Result<Vec<T>, A::Error> {
            let mut values = Vec::new();
            while let Some(value) = seq.next_element_seed(Entry(std::marker::PhantomData))? {
                values.push(value);
            }
            Ok(values)
        }
    }
    deserializer.deserialize_seq(Entries(std::marker::PhantomData))
}
#[derive(Deserialize)]
struct WireNodes(#[serde(deserialize_with = "bounded_vec")] Vec<WireNode>);

fn wire(value: &Value) -> Result<Vec<WireNode>> {
    fn visit(v: &Value, nodes: &mut Vec<WireNode>, depth: usize) -> Result<usize> {
        if depth > crate::limits::current().nesting {
            return Err(fail("KIVO_RESOURCE", "resolve", "native nesting limit"));
        }
        charge(1, 32)?;
        for (prefix, uri) in &v.namespaces {
            charge(
                0,
                16usize
                    .saturating_add(prefix.len())
                    .saturating_add(uri.len()),
            )?;
        }
        let mut attributes = Vec::new();
        for (name, value) in &v.attributes {
            charge_name(name)?;
            attributes.push((name.clone(), visit(value, nodes, depth + 1)?));
        }
        let kind = match &v.kind {
            Kind::Object(m) => {
                let mut entries = Vec::new();
                for (name, value) in m {
                    charge_name(name)?;
                    entries.push((name.clone(), visit(value, nodes, depth + 1)?));
                }
                WireKind::Object(entries)
            }
            Kind::Array(a) => {
                let mut entries = Vec::new();
                for (name, value) in a {
                    if let Some(n) = name {
                        charge_name(n)?;
                    }
                    entries.push((name.clone(), visit(value, nodes, depth + 1)?));
                }
                WireKind::Array(entries)
            }
            Kind::String(s) => {
                charge(0, s.len())?;
                WireKind::String(s.clone())
            }
            Kind::Number(s) => {
                charge(0, s.len())?;
                crate::limits::check_number(s)?;
                WireKind::Number(s.clone())
            }
            Kind::Boolean(b) => WireKind::Boolean(*b),
            Kind::Null => WireKind::Null,
        };
        let index = nodes.len();
        nodes.push(WireNode {
            kind,
            attributes,
            namespaces: v.namespaces.clone(),
        });
        Ok(index)
    }
    let mut nodes = Vec::new();
    visit(value, &mut nodes, 0)?;
    Ok(nodes)
}
fn unwire(text: &str) -> Result<Value> {
    budgeted(|| unwire_inner(text))
}
fn unwire_inner(text: &str) -> Result<Value> {
    charge(0, text.len())?;
    if text.len() > crate::limits::current().expansion_bytes {
        return Err(fail("KIVO_RESOURCE", "resolve", "native value limit"));
    }
    let nodes = serde_json::from_str::<WireNodes>(text)
        .map_err(|e| {
            let message = e.to_string();
            if message.starts_with("KIVO_RESOURCE:") {
                fail("KIVO_RESOURCE", "resolve", &message)
            } else {
                error("invalid native value")
            }
        })?
        .0;
    let mut values: Vec<Option<(Value, usize)>> = Vec::with_capacity(nodes.len());
    for node in nodes {
        for (prefix, uri) in &node.namespaces {
            let mut chars = prefix.chars();
            if !chars.next().is_some_and(crate::unicode18::start)
                || !chars.all(crate::unicode18::continue_)
                || !crate::resolve::valid_uri(uri)
            {
                return Err(error("invalid native namespace"));
            }
        }
        let mut depth = 0;
        let mut take = |index: usize| -> Result<Value> {
            let (value, child_depth) = values
                .get_mut(index)
                .and_then(Option::take)
                .ok_or_else(|| error("invalid native child"))?;
            depth = depth.max(child_depth + 1);
            if depth > crate::limits::current().nesting {
                return Err(fail("KIVO_RESOURCE", "resolve", "native nesting limit"));
            }
            Ok(value)
        };
        let mut attributes = BTreeMap::new();
        for (name, index) in node.attributes {
            if attributes.insert(name, take(index)?).is_some() {
                return Err(error("duplicate native attribute"));
            }
        }
        let kind = match node.kind {
            WireKind::Object(entries) => {
                let mut map = BTreeMap::new();
                for (name, index) in entries {
                    if map.insert(name, take(index)?).is_some() {
                        return Err(error("duplicate native property"));
                    }
                }
                Kind::Object(map)
            }
            WireKind::Array(entries) => Kind::Array(
                entries
                    .into_iter()
                    .map(|(name, index)| Ok((name, take(index)?)))
                    .collect::<Result<_>>()?,
            ),
            WireKind::String(s) => Kind::String(s),
            WireKind::Number(s) => Kind::Number(s),
            WireKind::Boolean(b) => Kind::Boolean(b),
            WireKind::Null => Kind::Null,
        };
        values.push(Some((
            Value {
                kind,
                attributes,
                namespaces: node.namespaces,
            },
            depth,
        )));
    }
    let (root, _) = values
        .pop()
        .flatten()
        .ok_or_else(|| error("missing native root"))?;
    if values.iter().any(Option::is_some) {
        return Err(error("unreferenced native value"));
    }
    crate::validate_value(&root)?;
    Ok(root)
}
fn wire_text(value: &Value) -> Result<String> {
    budgeted(|| {
        let nodes = wire(value)?;
        crate::validate_value(value)?;
        struct Bounded(Vec<u8>);
        impl Write for Bounded {
            fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
                charge(0, bytes.len())
                    .map_err(|_| std::io::Error::other("Serde aggregate limit"))?;
                self.0.extend_from_slice(bytes);
                Ok(bytes.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        let mut output = Bounded(Vec::new());
        serde_json::to_writer(&mut output, &nodes)
            .map_err(|_| fail("KIVO_RESOURCE", "resolve", "native value output limit"))?;
        String::from_utf8(output.0).map_err(|_| error("invalid native value"))
    })
}
impl Serialize for Value {
    fn serialize<S: ser::Serializer>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error> {
        let text = wire_text(self).map_err(ser::Error::custom)?;
        serializer.serialize_newtype_struct(NATIVE, &text)
    }
}
impl<'de> Deserialize<'de> for Value {
    fn deserialize<D: de::Deserializer<'de>>(
        deserializer: D,
    ) -> std::result::Result<Self, D::Error> {
        struct NativeVisitor;
        impl<'de> Visitor<'de> for NativeVisitor {
            type Value = Value;
            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("a Kivo native value")
            }
            fn visit_newtype_struct<D: de::Deserializer<'de>>(
                self,
                d: D,
            ) -> std::result::Result<Value, D::Error> {
                let text = String::deserialize(d)?;
                unwire(&text).map_err(de::Error::custom)
            }
        }
        deserializer.deserialize_newtype_struct(NATIVE, NativeVisitor)
    }
}
fn scalar(kind: Kind) -> Value {
    Value::new(kind)
}
fn integer(s: &str) -> Result<Value> {
    charge(0, s.len())?;
    Ok(scalar(Kind::Number(number(s)?)))
}
fn float(f: f64) -> Result<Value> {
    let r = BigRational::from_float(f).ok_or_else(|| error("non-finite number"))?;
    let mut den = r.denom().clone();
    let mut scale = 0u32;
    while !den.is_one() {
        den >>= 1;
        scale += 1;
    }
    let n = r.numer() * num_bigint_rational::BigInt::from(5u8).pow(scale);
    let negative = n < num_bigint_rational::BigInt::zero();
    let digits = if negative {
        (-n).to_string()
    } else {
        n.to_string()
    };
    let text = if scale == 0 {
        digits
    } else {
        let digits = format!("{:0>width$}", digits, width = scale as usize + 1);
        let split = digits.len() - scale as usize;
        format!("{}.{}", &digits[..split], &digits[split..])
    };
    integer(&if negative { format!("-{text}") } else { text })
}
#[derive(Clone, Copy)]
struct NativeSerializer {
    depth: usize,
}
impl NativeSerializer {
    fn child(self) -> Result<Self> {
        charge_child(self.depth, 0)?;
        Ok(Self {
            depth: self.depth + 1,
        })
    }
    fn seq(self) -> SeqBuilder {
        SeqBuilder {
            ser: self,
            values: Vec::new(),
            variant: None,
        }
    }
    fn map(self) -> MapBuilder {
        MapBuilder {
            ser: self,
            values: BTreeMap::new(),
            key: None,
            variant: None,
        }
    }
}
struct SeqBuilder {
    ser: NativeSerializer,
    values: Vec<(Option<Name>, Value)>,
    variant: Option<String>,
}
impl SeqBuilder {
    fn push<T: Serialize + ?Sized>(&mut self, v: &T) -> Result<()> {
        if self.values.len() >= crate::limits::current().visits {
            return Err(fail("KIVO_RESOURCE", "resolve", "Serde collection limit"));
        }
        self.values.push((None, v.serialize(self.ser.child()?)?));
        Ok(())
    }
    fn finish(self) -> Result<Value> {
        let value = scalar(Kind::Array(self.values));
        Ok(match self.variant {
            Some(name) => wrap(name, value),
            None => value,
        })
    }
}
fn wrap(name: String, value: Value) -> Value {
    scalar(Kind::Object(BTreeMap::from([(Name::local(name), value)])))
}
macro_rules! seq_impl {
    ($trait:ident, $method:ident) => {
        impl $trait for SeqBuilder {
            type Ok = Value;
            type Error = crate::Error;
            fn $method<T: Serialize + ?Sized>(&mut self, v: &T) -> Result<()> {
                self.push(v)
            }
            fn end(self) -> Result<Value> {
                self.finish()
            }
        }
    };
}
seq_impl!(SerializeSeq, serialize_element);
seq_impl!(SerializeTuple, serialize_element);
seq_impl!(SerializeTupleStruct, serialize_field);
seq_impl!(SerializeTupleVariant, serialize_field);
struct MapBuilder {
    ser: NativeSerializer,
    values: BTreeMap<Name, Value>,
    key: Option<String>,
    variant: Option<String>,
}
impl MapBuilder {
    fn field<T: Serialize + ?Sized>(&mut self, key: &str, value: &T) -> Result<()> {
        charge(0, key.len())?;
        let v = value.serialize(self.ser.child()?)?;
        if self.values.insert(Name::local(key), v).is_some() {
            return Err(error("duplicate map key"));
        }
        if self.values.len() > crate::limits::current().visits {
            return Err(fail("KIVO_RESOURCE", "resolve", "Serde collection limit"));
        }
        Ok(())
    }
    fn finish(self) -> Result<Value> {
        if self.key.is_some() {
            return Err(error("map key without value"));
        }
        let v = scalar(Kind::Object(self.values));
        Ok(match self.variant {
            Some(name) => wrap(name, v),
            None => v,
        })
    }
}
impl SerializeMap for MapBuilder {
    type Ok = Value;
    type Error = crate::Error;
    fn serialize_key<T: Serialize + ?Sized>(&mut self, key: &T) -> Result<()> {
        if self.key.is_some() {
            return Err(error("map key without value"));
        }
        self.key = Some(match key.serialize(self.ser.child()?)?.kind {
            Kind::String(s) => s,
            _ => return Err(error("Kivo map keys must be strings")),
        });
        Ok(())
    }
    fn serialize_value<T: Serialize + ?Sized>(&mut self, value: &T) -> Result<()> {
        let key = self
            .key
            .take()
            .ok_or_else(|| error("map value without key"))?;
        self.field(&key, value)
    }
    fn end(self) -> Result<Value> {
        self.finish()
    }
}
macro_rules! struct_impl {
    ($trait:ident) => {
        impl $trait for MapBuilder {
            type Ok = Value;
            type Error = crate::Error;
            fn serialize_field<T: Serialize + ?Sized>(
                &mut self,
                key: &'static str,
                v: &T,
            ) -> Result<()> {
                self.field(key, v)
            }
            fn end(self) -> Result<Value> {
                self.finish()
            }
        }
    };
}
struct_impl!(SerializeStruct);
struct_impl!(SerializeStructVariant);
macro_rules! ints {
    ($($method:ident:$ty:ty),*) => { $(fn $method(self, v: $ty) -> Result<Value> { integer(&v.to_string()) })* };
}
impl ser::Serializer for NativeSerializer {
    type Ok = Value;
    type Error = crate::Error;
    type SerializeSeq = SeqBuilder;
    type SerializeTuple = SeqBuilder;
    type SerializeTupleStruct = SeqBuilder;
    type SerializeTupleVariant = SeqBuilder;
    type SerializeMap = MapBuilder;
    type SerializeStruct = MapBuilder;
    type SerializeStructVariant = MapBuilder;
    ints!(serialize_i8:i8, serialize_i16:i16, serialize_i32:i32, serialize_i64:i64, serialize_i128:i128,
          serialize_u8:u8, serialize_u16:u16, serialize_u32:u32, serialize_u64:u64, serialize_u128:u128);
    fn serialize_bool(self, v: bool) -> Result<Value> {
        Ok(scalar(Kind::Boolean(v)))
    }
    fn serialize_f32(self, v: f32) -> Result<Value> {
        float(v as f64)
    }
    fn serialize_f64(self, v: f64) -> Result<Value> {
        float(v)
    }
    fn serialize_char(self, v: char) -> Result<Value> {
        Ok(Value::string(v.to_string()))
    }
    fn serialize_str(self, v: &str) -> Result<Value> {
        charge(0, v.len())?;
        Ok(Value::string(v))
    }
    fn serialize_bytes(self, v: &[u8]) -> Result<Value> {
        let mut seq = self.seq();
        for x in v {
            seq.push(x)?;
        }
        seq.finish()
    }
    fn serialize_none(self) -> Result<Value> {
        Ok(scalar(Kind::Null))
    }
    fn serialize_some<T: Serialize + ?Sized>(self, v: &T) -> Result<Value> {
        v.serialize(self.child()?)
    }
    fn serialize_unit(self) -> Result<Value> {
        self.serialize_none()
    }
    fn serialize_unit_struct(self, _: &'static str) -> Result<Value> {
        self.serialize_none()
    }
    fn serialize_unit_variant(
        self,
        _: &'static str,
        _: u32,
        variant: &'static str,
    ) -> Result<Value> {
        charge(0, variant.len())?;
        Ok(Value::string(variant))
    }
    fn serialize_newtype_struct<T: Serialize + ?Sized>(
        self,
        name: &'static str,
        v: &T,
    ) -> Result<Value> {
        if name == NATIVE {
            let value = v.serialize(self.child()?)?;
            match value.kind {
                Kind::String(text) => unwire(&text),
                _ => Err(error("invalid native envelope")),
            }
        } else {
            v.serialize(self.child()?)
        }
    }
    fn serialize_newtype_variant<T: Serialize + ?Sized>(
        self,
        _: &'static str,
        _: u32,
        variant: &'static str,
        v: &T,
    ) -> Result<Value> {
        charge(0, variant.len())?;
        Ok(wrap(variant.into(), v.serialize(self.child()?)?))
    }
    fn serialize_seq(self, _: Option<usize>) -> Result<SeqBuilder> {
        Ok(self.seq())
    }
    fn serialize_tuple(self, _: usize) -> Result<SeqBuilder> {
        Ok(self.seq())
    }
    fn serialize_tuple_struct(self, _: &'static str, _: usize) -> Result<SeqBuilder> {
        Ok(self.seq())
    }
    fn serialize_tuple_variant(
        self,
        _: &'static str,
        _: u32,
        name: &'static str,
        _: usize,
    ) -> Result<SeqBuilder> {
        charge(0, name.len())?;
        let mut b = self.seq();
        b.variant = Some(name.into());
        Ok(b)
    }
    fn serialize_map(self, _: Option<usize>) -> Result<MapBuilder> {
        Ok(self.map())
    }
    fn serialize_struct(self, _: &'static str, _: usize) -> Result<MapBuilder> {
        Ok(self.map())
    }
    fn serialize_struct_variant(
        self,
        _: &'static str,
        _: u32,
        name: &'static str,
        _: usize,
    ) -> Result<MapBuilder> {
        charge(0, name.len())?;
        let mut b = self.map();
        b.variant = Some(name.into());
        Ok(b)
    }
}
struct NativeDeserializer<'a>(&'a Value);
struct NativeSeq<'a>(std::slice::Iter<'a, (Option<Name>, Value)>);
impl<'de> SeqAccess<'de> for NativeSeq<'de> {
    type Error = crate::Error;
    fn next_element_seed<T: de::DeserializeSeed<'de>>(
        &mut self,
        seed: T,
    ) -> Result<Option<T::Value>> {
        match self.0.next() {
            Some((None, v)) => seed.deserialize(NativeDeserializer(v)).map(Some),
            Some((Some(_), _)) => Err(error("named elements require native Value")),
            None => Ok(None),
        }
    }
    fn size_hint(&self) -> Option<usize> {
        Some(self.0.len())
    }
}
struct NativeMap<'a> {
    iter: std::collections::btree_map::Iter<'a, Name, Value>,
    value: Option<&'a Value>,
}
impl<'de> MapAccess<'de> for NativeMap<'de> {
    type Error = crate::Error;
    fn next_key_seed<K: de::DeserializeSeed<'de>>(&mut self, seed: K) -> Result<Option<K::Value>> {
        match self.iter.next() {
            Some((n, v)) if n.namespace.is_empty() => {
                self.value = Some(v);
                seed.deserialize(de::value::BorrowedStrDeserializer::<crate::Error>::new(
                    &n.local,
                ))
                .map(Some)
            }
            Some(_) => Err(error("namespaced keys require native Value")),
            None => Ok(None),
        }
    }
    fn next_value_seed<V: de::DeserializeSeed<'de>>(&mut self, seed: V) -> Result<V::Value> {
        seed.deserialize(NativeDeserializer(
            self.value
                .take()
                .ok_or_else(|| error("missing map value"))?,
        ))
    }
    fn size_hint(&self) -> Option<usize> {
        Some(self.iter.len())
    }
}
struct NativeEnum<'a> {
    name: &'a str,
    value: Option<&'a Value>,
}
impl<'de> EnumAccess<'de> for NativeEnum<'de> {
    type Error = crate::Error;
    type Variant = Self;
    fn variant_seed<V: de::DeserializeSeed<'de>>(self, seed: V) -> Result<(V::Value, Self)> {
        let name = seed.deserialize(de::value::BorrowedStrDeserializer::<crate::Error>::new(
            self.name,
        ))?;
        Ok((name, self))
    }
}
impl<'de> VariantAccess<'de> for NativeEnum<'de> {
    type Error = crate::Error;
    fn unit_variant(self) -> Result<()> {
        match self.value {
            None => Ok(()),
            Some(v) => Deserialize::deserialize(NativeDeserializer(v)),
        }
    }
    fn newtype_variant_seed<T: de::DeserializeSeed<'de>>(self, seed: T) -> Result<T::Value> {
        seed.deserialize(NativeDeserializer(
            self.value.ok_or_else(|| error("missing variant value"))?,
        ))
    }
    fn tuple_variant<V: Visitor<'de>>(self, len: usize, visitor: V) -> Result<V::Value> {
        de::Deserializer::deserialize_tuple(
            NativeDeserializer(self.value.ok_or_else(|| error("missing variant value"))?),
            len,
            visitor,
        )
    }
    fn struct_variant<V: Visitor<'de>>(
        self,
        fields: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value> {
        de::Deserializer::deserialize_struct(
            NativeDeserializer(self.value.ok_or_else(|| error("missing variant value"))?),
            "",
            fields,
            visitor,
        )
    }
}
fn plain(v: &Value) -> Result<()> {
    if !v.attributes.is_empty() {
        Err(error("attributes require native Value"))
    } else {
        Ok(())
    }
}
fn as_float(s: &str, single: bool) -> Result<f64> {
    let r = rational(s).ok_or_else(|| error("invalid number"))?;
    let f = if single {
        r.to_f32().map(f64::from)
    } else {
        r.to_f64()
    }
    .ok_or_else(|| error("number out of range"))?;
    if BigRational::from_float(f).as_ref() != Some(&r) {
        return Err(error("inexact floating-point conversion"));
    }
    Ok(f)
}
impl<'de> de::Deserializer<'de> for NativeDeserializer<'de> {
    type Error = crate::Error;
    fn deserialize_any<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value> {
        plain(self.0)?;
        match &self.0.kind {
            Kind::Null => visitor.visit_unit(),
            Kind::Boolean(b) => visitor.visit_bool(*b),
            Kind::String(s) => visitor.visit_borrowed_str(s),
            Kind::Number(s) => {
                // Serde's integer visitors already enforce the target range.
                // Avoid constructing a BigRational for ordinary decimal integers.
                if crate::native::canonical_integer(s) {
                    if let Ok(n) = s.parse::<i64>() {
                        return visitor.visit_i64(n);
                    }
                    if let Ok(n) = s.parse::<u64>() {
                        return visitor.visit_u64(n);
                    }
                    if let Ok(n) = s.parse::<i128>() {
                        return visitor.visit_i128(n);
                    }
                    if let Ok(n) = s.parse::<u128>() {
                        return visitor.visit_u128(n);
                    }
                    return Err(error("integer outside Serde range"));
                }
                let r = rational(s).ok_or_else(|| error("invalid number"))?;
                if r.is_integer() {
                    let n = r.to_integer();
                    if let Some(i) = n.to_i64() {
                        visitor.visit_i64(i)
                    } else if let Some(i) = n.to_u64() {
                        visitor.visit_u64(i)
                    } else if let Some(i) = n.to_i128() {
                        visitor.visit_i128(i)
                    } else if let Some(i) = n.to_u128() {
                        visitor.visit_u128(i)
                    } else {
                        Err(error("integer outside Serde range"))
                    }
                } else {
                    visitor.visit_f64(as_float(s, false)?)
                }
            }
            Kind::Array(a) => visitor.visit_seq(NativeSeq(a.iter())),
            Kind::Object(m) => visitor.visit_map(NativeMap {
                iter: m.iter(),
                value: None,
            }),
        }
    }
    fn deserialize_f32<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value> {
        plain(self.0)?;
        match &self.0.kind {
            Kind::Number(s) => visitor.visit_f32(as_float(s, true)? as f32),
            _ => Err(error("expected number")),
        }
    }
    fn deserialize_f64<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value> {
        plain(self.0)?;
        match &self.0.kind {
            Kind::Number(s) => visitor.visit_f64(as_float(s, false)?),
            _ => Err(error("expected number")),
        }
    }
    fn deserialize_option<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value> {
        plain(self.0)?;
        if matches!(self.0.kind, Kind::Null) {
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
                wire_text(self.0)?,
            ))
        } else {
            plain(self.0)?;
            visitor.visit_newtype_struct(self)
        }
    }
    fn deserialize_enum<V: Visitor<'de>>(
        self,
        _: &'static str,
        _: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value> {
        plain(self.0)?;
        let e = match &self.0.kind {
            Kind::String(s) => NativeEnum {
                name: s,
                value: None,
            },
            Kind::Object(m) if m.len() == 1 => {
                let (n, v) = m.iter().next().unwrap();
                if !n.namespace.is_empty() {
                    return Err(error("namespaced variant"));
                }
                NativeEnum {
                    name: &n.local,
                    value: Some(v),
                }
            }
            _ => return Err(error("expected enum string or single-key object")),
        };
        visitor.visit_enum(e)
    }
    fn deserialize_ignored_any<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value> {
        visitor.visit_unit()
    }
    serde::forward_to_deserialize_any! {
        bool i8 i16 i32 i64 i128 u8 u16 u32 u64 u128 char str string bytes byte_buf
        unit unit_struct seq tuple tuple_struct map struct identifier
    }
}

/// Convert a Serde value into a native Kivo value.
pub fn to_value<T: Serialize + ?Sized>(value: &T) -> Result<Value> {
    let result = serialize_value(value)?;
    crate::validate_value(&result)?;
    Ok(result)
}

fn serialize_value<T: Serialize + ?Sized>(value: &T) -> Result<Value> {
    budgeted(|| {
        charge(1, 32)?;
        value.serialize(NativeSerializer { depth: 0 })
    })
}
// Account the complete input before validation or target allocation. Collection
// storage is estimated conservatively, and string payloads are charged even
// when the target borrows them.
fn account_input(value: &Value) -> Result<()> {
    fn add(b: &mut Budget, nodes: usize, bytes: usize, limits: &crate::Limits) -> Result<()> {
        let nodes = b.nodes.saturating_add(nodes);
        let bytes = b.bytes.saturating_add(bytes);
        if nodes > limits.visits || bytes > limits.expansion_bytes {
            return Err(fail("KIVO_RESOURCE", "resolve", "Serde aggregate limit"));
        }
        *b = Budget { nodes, bytes };
        Ok(())
    }
    fn walk(value: &Value, depth: usize, b: &mut Budget, limits: &crate::Limits) -> Result<()> {
        if depth > limits.nesting {
            return Err(fail("KIVO_RESOURCE", "resolve", "Serde nesting limit"));
        }
        add(b, 1, 32, limits)?;
        for (prefix, uri) in &value.namespaces {
            add(b, 0, prefix.len().saturating_add(uri.len()), limits)?;
        }
        for (name, child) in &value.attributes {
            add(b, 0, std::mem::size_of::<(Name, Value)>(), limits)?;
            add(
                b,
                0,
                name.local.len().saturating_add(name.namespace.len()),
                limits,
            )?;
            walk(child, depth + 1, b, limits)?;
        }
        match &value.kind {
            Kind::String(s) | Kind::Number(s) => add(b, 0, s.len(), limits)?,
            Kind::Object(m) => {
                add(
                    b,
                    0,
                    m.len().saturating_mul(std::mem::size_of::<(Name, Value)>()),
                    limits,
                )?;
                for (name, child) in m {
                    add(
                        b,
                        0,
                        name.local.len().saturating_add(name.namespace.len()),
                        limits,
                    )?;
                    walk(child, depth + 1, b, limits)?;
                }
            }
            Kind::Array(a) => {
                add(
                    b,
                    0,
                    a.len()
                        .saturating_mul(std::mem::size_of::<(Option<Name>, Value)>()),
                    limits,
                )?;
                for (name, child) in a {
                    if let Some(name) = name {
                        add(
                            b,
                            0,
                            name.local.len().saturating_add(name.namespace.len()),
                            limits,
                        )?;
                    }
                    walk(child, depth + 1, b, limits)?;
                }
            }
            _ => (),
        }
        Ok(())
    }
    // No user callbacks occur during this traversal. Keep accounting local
    // and publish the consumed budget once, including on failure.
    BUDGET.with(|cell| {
        let limits = crate::limits::current();
        let mut slot = cell.borrow_mut();
        let state = slot.get_or_insert_with(|| BudgetState::new(limits));
        walk(value, 0, &mut state.used, &limits)
    })
}
/// Deserialize a native value, borrowing strings where supported by the target.
pub fn from_value<'de, T: Deserialize<'de>>(value: &'de Value) -> Result<T> {
    budgeted(|| {
        account_input(value)?;
        crate::validate_value(value)?;
        T::deserialize(NativeDeserializer(value))
    })
}
/// Parse and resolve a Kivo document, then deserialize its root.
pub fn from_str<T: DeserializeOwned>(source: &str) -> Result<T> {
    from_slice(source.as_bytes())
}
/// Deserialize from a string, borrowing unescaped strings and keys when possible.
/// Escaped strings and general Kivo expressions are decoded into owned storage
/// and are supplied to Serde as transient strings.
pub fn from_borrowed_str<'de, T: Deserialize<'de>>(source: &'de str) -> Result<T> {
    if crate::limits::current() == crate::Limits::default() {
        if let Some(root) = stream::parse(source.as_bytes()) {
            return budgeted(|| {
                root.account()?;
                T::deserialize(stream::Deserializer(&root, 0))
            });
        }
    }
    let doc = read_document(source.as_bytes(), Options::default())?;
    budgeted(|| {
        account_input(&doc.root)?;
        crate::validate_value(&doc.root)?;
        // Only source slices whose spelling is already the decoded string can
        // be borrowed. Escapes and computed values remain transient.
        let mut strings = std::collections::HashSet::new();
        for token in crate::lexer::scan(source.as_bytes())? {
            let raw = &source[token.start..token.end];
            if token.kind == "id" {
                strings.insert(raw);
            } else if token.kind == "str" && raw.len() >= 2 {
                let inner = &raw[1..raw.len() - 1];
                if !inner.contains('\\') {
                    strings.insert(inner);
                }
            }
        }
        T::deserialize(transient::NativeDeserializer::new(&doc.root, &strings))
    })
}
/// Parse UTF-8 Kivo bytes and deserialize the resolved root.
pub fn from_slice<T: DeserializeOwned>(source: &[u8]) -> Result<T> {
    from_slice_with_options(source, Options::default())
}
/// Parse a Kivo string with explicit resource authority.
pub fn from_str_with_options<T: DeserializeOwned>(source: &str, options: Options) -> Result<T> {
    from_slice_with_options(source.as_bytes(), options)
}
/// Parse Kivo bytes with explicit resource authority.
pub fn from_slice_with_options<T: DeserializeOwned>(source: &[u8], options: Options) -> Result<T> {
    if (options.version.is_empty() || options.version == "1.0")
        && crate::limits::current() == crate::Limits::default()
    {
        if let Some(root) = stream::parse(source) {
            return budgeted(|| {
                root.account()?;
                T::deserialize(stream::Deserializer(&root, 0))
            });
        }
    }
    from_value(&read_document(source, options)?.root)
}
/// Read at most the configured source budget plus one byte before parsing.
pub fn from_reader<T: DeserializeOwned, R: Read>(reader: R) -> Result<T> {
    from_reader_with_options(reader, Options::default())
}
/// Read a bounded input and resolve it with explicit resource authority.
pub fn from_reader_with_options<T: DeserializeOwned, R: Read>(
    reader: R,
    options: Options,
) -> Result<T> {
    let limit = crate::limits::current().source_bytes;
    let mut bytes = Vec::new();
    reader
        .take((limit as u64).saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(|e| error(&e.to_string()))?;
    from_slice_with_options(&bytes, options)
}
/// Serialize a value as canonical Kivo source.
pub fn to_string<T: Serialize + ?Sized>(value: &T) -> Result<String> {
    fast::to_string(value)
}
/// Serialize compact Kivo text. Field order follows Serde and output is not
/// guaranteed to be canonical. Use `to_string` for canonical output.
pub fn to_compact_string<T: Serialize + ?Sized>(value: &T) -> Result<String> {
    fast::to_compact_string(value)
}
/// Serialize a value as UTF-8 canonical Kivo bytes.
pub fn to_vec<T: Serialize + ?Sized>(value: &T) -> Result<Vec<u8>> {
    Ok(to_string(value)?.into_bytes())
}
/// Write canonical Kivo bytes to a writer.
pub fn to_writer<W: Write, T: Serialize + ?Sized>(mut writer: W, value: &T) -> Result<()> {
    writer
        .write_all(&to_vec(value)?)
        .map_err(|e| error(&e.to_string()))
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_wire_limits_are_checked_before_decoding_each_entry() {
        use crate::{Limits, with_limits};
        with_limits(
            Limits {
                visits: 1,
                ..Default::default()
            },
            || {
                // The second node is invalid JSON for a WireNode. The budget must
                // reject it before the decoder attempts to construct it.
                let input = r#"[{"kind":"Null","attributes":[],"namespaces":{}},false]"#;
                assert_eq!(unwire(input).unwrap_err().0[0].code, "KIVO_RESOURCE");
                let input = r#"[{"kind":{"Array":[[null,0]]},"attributes":[],"namespaces":{}}]"#;
                assert_eq!(unwire(input).unwrap_err().0[0].code, "KIVO_RESOURCE");
                Ok(())
            },
        )
        .unwrap();
        with_limits(
            Limits {
                visits: 2,
                ..Default::default()
            },
            || {
                assert!(unwire(r#"[{"kind":"Null","attributes":[],"namespaces":{}}]"#).is_ok());
                Ok(())
            },
        )
        .unwrap();
    }

    #[test]
    fn native_wire_retains_namespace_scopes() {
        let doc = read_document(
            b"namespace n = \"urn:example:n\"\nobject { x = 1 }",
            Options::default(),
        )
        .unwrap();
        let restored: Value = from_value(&to_value(&doc.root).unwrap()).unwrap();
        assert_eq!(restored.namespaces, doc.root.namespaces);
        assert_eq!(
            restored.get("object").unwrap().namespaces,
            doc.root.get("object").unwrap().namespaces
        );
    }

    #[test]
    fn native_wire_rejects_invalid_references_and_depth() {
        let invalid = r#"[{"kind":{"Array":[[null,0]]},"attributes":[],"namespaces":{}}]"#;
        assert!(unwire(invalid).is_err());
        let mut nodes = vec![WireNode {
            kind: WireKind::Null,
            attributes: vec![],
            namespaces: BTreeMap::new(),
        }];
        for i in 0..=crate::limits::current().nesting {
            nodes.push(WireNode {
                kind: WireKind::Array(vec![(None, i)]),
                attributes: vec![],
                namespaces: BTreeMap::new(),
            });
        }
        assert!(unwire(&serde_json::to_string(&nodes).unwrap()).is_err());
    }
}
