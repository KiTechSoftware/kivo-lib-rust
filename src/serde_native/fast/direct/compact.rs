//! Compact serialization with exclusive access to the output buffer.
use super::*;

struct Compact<'a> {
    writer: &'a mut Writer,
    budget: &'a std::cell::RefCell<Option<BudgetState>>,
    place: Place<'a>,
    depth: usize,
}
impl<'s> Compact<'s> {
    fn child<'a>(&'a mut self, place: Place<'a>, bytes: usize) -> Result<Compact<'a>> {
        charge_child_in(self.budget, self.depth, bytes)?;
        Ok(Compact {
            writer: self.writer,
            budget: self.budget,
            place,
            depth: self.depth + 1,
        })
    }
    #[inline]
    fn scalar(self, emit: impl FnOnce(&mut Writer)) -> Result<()> {
        self.writer.prefix(self.place, false);
        emit(self.writer);
        self.writer.check()
    }
    fn sequence(self, len: Option<usize>) -> Result<Sequence<'s>> {
        self.writer.prefix(self.place, false);
        self.writer.out.push('[');
        self.writer.check()?;
        let start = self.writer.out.len();
        Ok(Sequence {
            ser: self,
            count: 0,
            wrapper: false,
            start,
            len,
        })
    }
    fn mapping(self, len: Option<usize>) -> Result<Compound<'s>> {
        let root = matches!(self.place, Place::Root);
        if root {
            self.writer.root_object = true;
        } else {
            self.writer.prefix(self.place, true);
            self.writer.out.push('{');
            self.writer.check()?;
        }
        let start = self.writer.out.len();
        Ok(Compound {
            ser: self,
            keys: SmallVec::new(),
            key: None,
            count: 0,
            root,
            close: (!root).then_some('}'),
            wrapper: false,
            start,
            len,
        })
    }
    fn variant(mut self, name: &'static str) -> Result<(Self, bool)> {
        let root = matches!(self.place, Place::Root);
        if root {
            self.writer.root_object = true;
        } else {
            self.writer.prefix(self.place, true);
            self.writer.out.push('{');
        }
        charge_child_in(self.budget, self.depth, name.len())?;
        self.place = Place::Field(name, if root { 0 } else { self.place.depth() + 1 }, root);
        self.depth += 1;
        Ok((self, !root))
    }
}

struct Sequence<'a> {
    ser: Compact<'a>,
    count: usize,
    wrapper: bool,
    start: usize,
    len: Option<usize>,
}
impl Sequence<'_> {
    #[inline]
    fn element<T: Serialize + ?Sized>(&mut self, value: &T) -> Result<()> {
        if self.count != 0 {
            self.ser.writer.out.push(',');
        }
        let depth = self.ser.place.depth() + 1;
        value.serialize(self.ser.child(Place::Element(depth), 0)?)?;
        self.count += 1;
        self.ser
            .writer
            .reserve_for(self.start, self.count, self.len);
        Ok(())
    }
    fn finish(self) -> Result<()> {
        self.ser.writer.out.push(']');
        if self.wrapper {
            self.ser.writer.out.push('}');
        }
        self.ser.writer.check()
    }
}

struct Compound<'a> {
    ser: Compact<'a>,
    keys: SmallVec<[Text; 4]>,
    key: Option<Text>,
    count: usize,
    root: bool,
    close: Option<char>,
    wrapper: bool,
    start: usize,
    len: Option<usize>,
}

// Struct field names are static. Keeping their references directly avoids
// copying the larger representation used for dynamically serialized map keys.
struct Structure<'a> {
    ser: Compact<'a>,
    keys: SmallVec<[&'static str; 4]>,
    root: bool,
    close: Option<char>,
    wrapper: bool,
    start: usize,
    len: Option<usize>,
}
impl<'a> Structure<'a> {
    fn new(map: Compound<'a>) -> Self {
        Self {
            ser: map.ser,
            keys: SmallVec::new(),
            root: map.root,
            close: map.close,
            wrapper: map.wrapper,
            start: map.start,
            len: map.len,
        }
    }
    fn field<T: Serialize + ?Sized>(&mut self, key: &'static str, value: &T) -> Result<()> {
        if self.keys.len() < 8 && self.keys.contains(&key) {
            return Err(error("duplicate map key"));
        }
        if !self.keys.is_empty() {
            self.ser.writer.out.push(if self.root { '\n' } else { ',' });
        }
        let depth = if self.root {
            0
        } else {
            self.ser.place.depth() + 1
        };
        value.serialize(
            self.ser
                .child(Place::Field(key, depth, self.root), key.len())?,
        )?;
        self.keys.push(key);
        self.ser
            .writer
            .reserve_for(self.start, self.keys.len(), self.len);
        Ok(())
    }
    fn finish(mut self) -> Result<()> {
        if self.keys.len() > 8 {
            self.keys.sort_unstable();
            if self.keys.windows(2).any(|p| p[0] == p[1]) {
                return Err(error("duplicate map key"));
            }
        }
        if self.root && self.keys.is_empty() {
            self.ser.writer.out.push_str("{}");
        }
        if let Some(c) = self.close {
            self.ser.writer.out.push(c);
        }
        if self.wrapper {
            self.ser.writer.out.push('}');
        }
        self.ser.writer.check()
    }
}
impl Compound<'_> {
    #[inline]
    fn field<T: Serialize + ?Sized>(&mut self, key: Text, value: &T) -> Result<()> {
        if self.count < 8 && self.keys.iter().any(|k| k.as_str() == key.as_str()) {
            return Err(error("duplicate map key"));
        }
        if self.count != 0 {
            self.ser.writer.out.push(if self.root { '\n' } else { ',' });
        }
        let depth = if self.root {
            0
        } else {
            self.ser.place.depth() + 1
        };
        value.serialize(self.ser.child(
            Place::Field(key.as_str(), depth, self.root),
            key.as_str().len(),
        )?)?;
        self.keys.push(key);
        self.count += 1;
        self.ser
            .writer
            .reserve_for(self.start, self.count, self.len);
        Ok(())
    }
    fn finish(mut self) -> Result<()> {
        if self.key.is_some() {
            return Err(error("map key without value"));
        }
        if self.keys.len() > 8 {
            self.keys
                .sort_unstable_by(|a, b| a.as_str().cmp(b.as_str()));
            if self.keys.windows(2).any(|p| p[0].as_str() == p[1].as_str()) {
                return Err(error("duplicate map key"));
            }
        }
        if self.root && self.count == 0 {
            self.ser.writer.out.push_str("{}");
        }
        if let Some(c) = self.close {
            self.ser.writer.out.push(c);
        }
        if self.wrapper {
            self.ser.writer.out.push('}');
        }
        self.ser.writer.check()
    }
}
macro_rules! seq {
    ($trait:ident, $method:ident) => {
        impl $trait for Sequence<'_> {
            type Ok = ();
            type Error = crate::Error;
            fn $method<T: Serialize + ?Sized>(&mut self, value: &T) -> Result<()> {
                self.element(value)
            }
            fn end(self) -> Result<()> {
                self.finish()
            }
        }
    };
}
seq!(SerializeSeq, serialize_element);
seq!(SerializeTuple, serialize_element);
seq!(SerializeTupleStruct, serialize_field);
seq!(SerializeTupleVariant, serialize_field);
macro_rules! structure {
    ($trait:ident) => {
        impl $trait for Structure<'_> {
            type Ok = ();
            type Error = crate::Error;
            fn serialize_field<T: Serialize + ?Sized>(
                &mut self,
                key: &'static str,
                value: &T,
            ) -> Result<()> {
                self.field(key, value)
            }
            fn end(self) -> Result<()> {
                self.finish()
            }
        }
    };
}
structure!(SerializeStruct);
structure!(SerializeStructVariant);
impl SerializeMap for Compound<'_> {
    type Ok = ();
    type Error = crate::Error;
    fn serialize_key<T: Serialize + ?Sized>(&mut self, key: &T) -> Result<()> {
        if self.key.is_some() {
            return Err(error("map key without value"));
        }
        self.key = Some(
            match key.serialize(Serializer(
                NativeSerializer {
                    depth: self.ser.depth,
                }
                .child()?,
            ))? {
                Node::String(s) => s,
                Node::Native(v) => match v.kind {
                    Kind::String(s) => Text::new(&s),
                    _ => return Err(error("Kivo map keys must be strings")),
                },
                _ => return Err(error("Kivo map keys must be strings")),
            },
        );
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
macro_rules! integer_compact {
    ($method:ident, $ty:ty, $magnitude:expr, $negative:expr) => {
        #[inline]
        fn $method(self, value: $ty) -> Result<()> {
            let magnitude = ($magnitude)(value);
            let negative = ($negative)(value);
            charge_in(
                self.budget,
                0,
                decimal_digits(magnitude) + usize::from(negative),
            )?;
            self.scalar(|w| w.integer(magnitude, negative))
        }
    };
}
impl<'a> ser::Serializer for Compact<'a> {
    type Ok = ();
    type Error = crate::Error;
    type SerializeSeq = Sequence<'a>;
    type SerializeTuple = Sequence<'a>;
    type SerializeTupleStruct = Sequence<'a>;
    type SerializeTupleVariant = Sequence<'a>;
    type SerializeMap = Compound<'a>;
    type SerializeStruct = Structure<'a>;
    type SerializeStructVariant = Structure<'a>;
    integer_compact!(
        serialize_i8,
        i8,
        |v: i8| v.unsigned_abs() as u64,
        |v: i8| v < 0
    );
    integer_compact!(
        serialize_i16,
        i16,
        |v: i16| v.unsigned_abs() as u64,
        |v: i16| v < 0
    );
    integer_compact!(
        serialize_i32,
        i32,
        |v: i32| v.unsigned_abs() as u64,
        |v: i32| v < 0
    );
    integer_compact!(serialize_i64, i64, |v: i64| v.unsigned_abs(), |v: i64| v
        < 0);
    integer_compact!(serialize_u8, u8, |v: u8| v as u64, |_: u8| false);
    integer_compact!(serialize_u16, u16, |v: u16| v as u64, |_: u16| false);
    integer_compact!(serialize_u32, u32, |v: u32| v as u64, |_: u32| false);
    integer_compact!(serialize_u64, u64, |v: u64| v, |_: u64| false);
    fn serialize_i128(self, value: i128) -> Result<()> {
        if let Ok(v) = i64::try_from(value) {
            return self.serialize_i64(v);
        }
        let s = value.to_string();
        charge_in(self.budget, 0, s.len())?;
        self.scalar(|w| w.out.push_str(&s))
    }
    fn serialize_u128(self, value: u128) -> Result<()> {
        if let Ok(v) = u64::try_from(value) {
            return self.serialize_u64(v);
        }
        let s = value.to_string();
        charge_in(self.budget, 0, s.len())?;
        self.scalar(|w| w.out.push_str(&s))
    }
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
        let mut seq = self.sequence(Some(v.len()))?;
        for b in v {
            seq.element(b)?;
        }
        seq.finish()
    }
    fn serialize_none(self) -> Result<()> {
        self.scalar(|w| w.out.push_str("null"))
    }
    fn serialize_unit(self) -> Result<()> {
        self.serialize_none()
    }
    fn serialize_unit_struct(self, _: &'static str) -> Result<()> {
        self.serialize_none()
    }
    fn serialize_some<T: Serialize + ?Sized>(mut self, v: &T) -> Result<()> {
        let place = self.place;
        v.serialize(self.child(place, 0)?)
    }
    fn serialize_unit_variant(self, _: &'static str, _: u32, name: &'static str) -> Result<()> {
        charge_in(self.budget, 0, name.len())?;
        self.scalar(|w| w.quote(name))
    }
    fn serialize_newtype_struct<T: Serialize + ?Sized>(
        mut self,
        name: &'static str,
        v: &T,
    ) -> Result<()> {
        if name == NATIVE {
            charge_child_in(self.budget, self.depth, 0)?;
            let native = match v
                .serialize(NativeSerializer {
                    depth: self.depth + 1,
                })?
                .kind
            {
                Kind::String(s) => unwire(&s)?,
                _ => return Err(error("invalid native envelope")),
            };
            self.writer.prefix(self.place, false);
            let id = self.writer.native.len();
            self.writer.native.push(native);
            self.writer.out.push('\0');
            self.writer.out.push_str(&id.to_string());
            self.writer.out.push('\0');
            self.writer.check()
        } else {
            let place = self.place;
            v.serialize(self.child(place, 0)?)
        }
    }
    fn serialize_newtype_variant<T: Serialize + ?Sized>(
        self,
        _: &'static str,
        _: u32,
        name: &'static str,
        v: &T,
    ) -> Result<()> {
        let (child, close) = self.variant(name)?;
        v.serialize(Compact {
            writer: &mut *child.writer,
            budget: child.budget,
            place: child.place,
            depth: child.depth,
        })?;
        if close {
            child.writer.out.push('}');
        }
        child.writer.check()
    }
    fn serialize_seq(self, len: Option<usize>) -> Result<Self::SerializeSeq> {
        self.sequence(len)
    }
    fn serialize_tuple(self, len: usize) -> Result<Self::SerializeTuple> {
        self.sequence(Some(len))
    }
    fn serialize_tuple_struct(
        self,
        _: &'static str,
        len: usize,
    ) -> Result<Self::SerializeTupleStruct> {
        self.sequence(Some(len))
    }
    fn serialize_tuple_variant(
        self,
        _: &'static str,
        _: u32,
        name: &'static str,
        len: usize,
    ) -> Result<Self::SerializeTupleVariant> {
        let (child, close) = self.variant(name)?;
        let mut seq = child.sequence(Some(len))?;
        seq.wrapper = close;
        Ok(seq)
    }
    fn serialize_map(self, len: Option<usize>) -> Result<Self::SerializeMap> {
        self.mapping(len)
    }
    fn serialize_struct(self, _: &'static str, len: usize) -> Result<Self::SerializeStruct> {
        self.mapping(Some(len)).map(Structure::new)
    }
    fn serialize_struct_variant(
        self,
        _: &'static str,
        _: u32,
        name: &'static str,
        len: usize,
    ) -> Result<Self::SerializeStructVariant> {
        let (child, close) = self.variant(name)?;
        let mut map = child.mapping(Some(len))?;
        map.wrapper = close;
        Ok(Structure::new(map))
    }
}
pub(super) fn to_string<T: Serialize + ?Sized>(value: &T) -> Result<String> {
    budgeted(|| {
        BUDGET.with(|budget| {
            charge_in(budget, 1, 32)?;
            let mut writer = Writer {
                out: String::new(),
                scratch: String::new(),
                native: Vec::new(),
                limit: crate::limits::current().expansion_bytes,
                root_object: false,
                compact: true,
                reserved: false,
            };
            value.serialize(Compact {
                writer: &mut writer,
                budget,
                place: Place::Root,
                depth: 0,
            })?;
            finish(writer)
        })
    })
}
