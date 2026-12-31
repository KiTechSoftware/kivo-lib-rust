// Native values whose strings live only for the duration of parsing.
use super::*;
#[derive(Clone, Copy)]
pub(super) struct NativeDeserializer<'a, 's> {
    value: &'a Value,
    strings: &'a std::collections::HashSet<&'s str>,
}
impl<'a, 's> NativeDeserializer<'a, 's> {
    pub(super) fn new(value: &'a Value, strings: &'a std::collections::HashSet<&'s str>) -> Self {
        Self { value, strings }
    }
}

struct NativeSeq<'a, 's>(
    std::slice::Iter<'a, (Option<Name>, Value)>,
    &'a std::collections::HashSet<&'s str>,
);
impl<'de, 'a, 's: 'de> SeqAccess<'de> for NativeSeq<'a, 's> {
    type Error = crate::Error;
    fn next_element_seed<T: de::DeserializeSeed<'de>>(
        &mut self,
        seed: T,
    ) -> Result<Option<T::Value>> {
        match self.0.next() {
            Some((None, v)) => seed
                .deserialize(NativeDeserializer::new(v, self.1))
                .map(Some),
            Some((Some(_), _)) => Err(error("named elements require native Value")),
            None => Ok(None),
        }
    }
    fn size_hint(&self) -> Option<usize> {
        Some(self.0.len())
    }
}
struct NativeMap<'a, 's> {
    strings: &'a std::collections::HashSet<&'s str>,
    iter: std::collections::btree_map::Iter<'a, Name, Value>,
    value: Option<&'a Value>,
}
impl<'de, 'a, 's: 'de> MapAccess<'de> for NativeMap<'a, 's> {
    type Error = crate::Error;
    fn next_key_seed<K: de::DeserializeSeed<'de>>(&mut self, seed: K) -> Result<Option<K::Value>> {
        match self.iter.next() {
            Some((n, v)) if n.namespace.is_empty() => {
                self.value = Some(v);
                if let Some(s) = self.strings.get(n.local.as_str()) {
                    seed.deserialize(de::value::BorrowedStrDeserializer::<crate::Error>::new(s))
                        .map(Some)
                } else {
                    seed.deserialize(de::value::StrDeserializer::<crate::Error>::new(&n.local))
                        .map(Some)
                }
            }
            Some(_) => Err(error("namespaced keys require native Value")),
            None => Ok(None),
        }
    }
    fn next_value_seed<V: de::DeserializeSeed<'de>>(&mut self, seed: V) -> Result<V::Value> {
        seed.deserialize(NativeDeserializer::new(
            self.value
                .take()
                .ok_or_else(|| error("missing map value"))?,
            self.strings,
        ))
    }
    fn size_hint(&self) -> Option<usize> {
        Some(self.iter.len())
    }
}
struct NativeEnum<'a, 's> {
    strings: &'a std::collections::HashSet<&'s str>,
    name: &'a str,
    value: Option<&'a Value>,
}
impl<'de, 'a, 's: 'de> EnumAccess<'de> for NativeEnum<'a, 's> {
    type Error = crate::Error;
    type Variant = Self;
    fn variant_seed<V: de::DeserializeSeed<'de>>(self, seed: V) -> Result<(V::Value, Self)> {
        let name = if let Some(s) = self.strings.get(self.name) {
            seed.deserialize(de::value::BorrowedStrDeserializer::<crate::Error>::new(s))?
        } else {
            seed.deserialize(de::value::StrDeserializer::<crate::Error>::new(self.name))?
        };
        Ok((name, self))
    }
}
impl<'de, 'a, 's: 'de> VariantAccess<'de> for NativeEnum<'a, 's> {
    type Error = crate::Error;
    fn unit_variant(self) -> Result<()> {
        match self.value {
            None => Ok(()),
            Some(v) => Deserialize::deserialize(NativeDeserializer::new(v, self.strings)),
        }
    }
    fn newtype_variant_seed<T: de::DeserializeSeed<'de>>(self, seed: T) -> Result<T::Value> {
        seed.deserialize(NativeDeserializer::new(
            self.value.ok_or_else(|| error("missing variant value"))?,
            self.strings,
        ))
    }
    fn tuple_variant<V: Visitor<'de>>(self, len: usize, visitor: V) -> Result<V::Value> {
        de::Deserializer::deserialize_tuple(
            NativeDeserializer::new(
                self.value.ok_or_else(|| error("missing variant value"))?,
                self.strings,
            ),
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
            NativeDeserializer::new(
                self.value.ok_or_else(|| error("missing variant value"))?,
                self.strings,
            ),
            "",
            fields,
            visitor,
        )
    }
}
impl<'de, 'a, 's: 'de> de::Deserializer<'de> for NativeDeserializer<'a, 's> {
    type Error = crate::Error;
    fn deserialize_any<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value> {
        plain(self.value)?;
        match &self.value.kind {
            Kind::Null => visitor.visit_unit(),
            Kind::Boolean(b) => visitor.visit_bool(*b),
            Kind::String(s) => match self.strings.get(s.as_str()) {
                Some(borrowed) => visitor.visit_borrowed_str(borrowed),
                None => visitor.visit_str(s),
            },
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
            Kind::Array(a) => visitor.visit_seq(NativeSeq(a.iter(), self.strings)),
            Kind::Object(m) => visitor.visit_map(NativeMap {
                strings: self.strings,
                iter: m.iter(),
                value: None,
            }),
        }
    }
    fn deserialize_f32<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value> {
        plain(self.value)?;
        match &self.value.kind {
            Kind::Number(s) => visitor.visit_f32(as_float(s, true)? as f32),
            _ => Err(error("expected number")),
        }
    }
    fn deserialize_f64<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value> {
        plain(self.value)?;
        match &self.value.kind {
            Kind::Number(s) => visitor.visit_f64(as_float(s, false)?),
            _ => Err(error("expected number")),
        }
    }
    fn deserialize_option<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value> {
        plain(self.value)?;
        if matches!(self.value.kind, Kind::Null) {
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
                wire_text(self.value)?,
            ))
        } else {
            plain(self.value)?;
            visitor.visit_newtype_struct(self)
        }
    }
    fn deserialize_enum<V: Visitor<'de>>(
        self,
        _: &'static str,
        _: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value> {
        plain(self.value)?;
        let e = match &self.value.kind {
            Kind::String(s) => NativeEnum {
                strings: self.strings,
                name: s,
                value: None,
            },
            Kind::Object(m) if m.len() == 1 => {
                let (n, v) = m.iter().next().unwrap();
                if !n.namespace.is_empty() {
                    return Err(error("namespaced variant"));
                }
                NativeEnum {
                    strings: self.strings,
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
