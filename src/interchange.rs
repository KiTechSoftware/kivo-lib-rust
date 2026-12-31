#[cfg(any(
    feature = "json",
    feature = "jsonld",
    feature = "xml",
    feature = "yaml",
    feature = "toml"
))]
use crate::native::number;
use crate::native::{Kind, Name, Result, Value, fail};
#[cfg(any(
    feature = "json",
    feature = "jsonld",
    feature = "xml",
    feature = "yaml",
    feature = "toml"
))]
use crate::resolve::Options;
#[cfg(feature = "xml")]
use base64::{Engine, engine::general_purpose::STANDARD as B64};
use serde::{
    Deserialize, Deserializer,
    de::{self, MapAccess, SeqAccess, Visitor},
};
use serde_json::{Value as Json, json};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ConversionOptions {
    pub mode: String,
    pub attributes: Option<AttributeMapping>,
    pub named_elements: bool,
    pub namespaces: bool,
    pub namespace_wrapper: bool,
    pub omit_attributes: bool,
    pub unordered: bool,
    pub vocabulary: Vec<VocabularyEntry>,
    pub selected_node: String,
}
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct AttributeMapping {
    pub enabled: bool,
    pub container: String,
    pub value: String,
}
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct VocabularyEntry {
    pub name: Name,
    pub iri: String,
    pub role: String,
    pub language: String,
    pub datatype: String,
}
pub fn repr(msg: &str) -> crate::native::Error {
    fail("KIVO_REPRESENTATION", "convert", msg)
}
// Validate duplicate JSON keys before building the value tree.
struct Unique;
impl<'de> Deserialize<'de> for Unique {
    fn deserialize<D: Deserializer<'de>>(d: D) -> std::result::Result<Self, D::Error> {
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = Unique;
            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("JSON value")
            }
            fn visit_bool<E: de::Error>(self, _: bool) -> std::result::Result<Unique, E> {
                Ok(Unique)
            }
            fn visit_i64<E: de::Error>(self, _: i64) -> std::result::Result<Unique, E> {
                Ok(Unique)
            }
            fn visit_u64<E: de::Error>(self, _: u64) -> std::result::Result<Unique, E> {
                Ok(Unique)
            }
            fn visit_f64<E: de::Error>(self, _: f64) -> std::result::Result<Unique, E> {
                Ok(Unique)
            }
            fn visit_str<E: de::Error>(self, _: &str) -> std::result::Result<Unique, E> {
                Ok(Unique)
            }
            fn visit_unit<E: de::Error>(self) -> std::result::Result<Unique, E> {
                Ok(Unique)
            }
            fn visit_seq<A: SeqAccess<'de>>(
                self,
                mut a: A,
            ) -> std::result::Result<Unique, A::Error> {
                while a.next_element::<Unique>()?.is_some() {}
                Ok(Unique)
            }
            fn visit_map<A: MapAccess<'de>>(
                self,
                mut a: A,
            ) -> std::result::Result<Unique, A::Error> {
                let mut keys = BTreeSet::new();
                while let Some(k) = a.next_key::<String>()? {
                    if !keys.insert(k) {
                        return Err(de::Error::custom("duplicate key"));
                    }
                    a.next_value::<Unique>()?;
                }
                Ok(Unique)
            }
        }
        d.deserialize_any(V)
    }
}
pub fn json_input(b: &[u8]) -> Result<Json> {
    let mut d = serde_json::Deserializer::from_slice(b);
    Unique::deserialize(&mut d).map_err(|_| repr("invalid or duplicate JSON"))?;
    d.end().map_err(|_| repr("trailing JSON"))?;
    serde_json::from_slice(b).map_err(|_| repr("invalid JSON"))
}
#[cfg(any(
    feature = "json",
    feature = "jsonld",
    feature = "xml",
    feature = "yaml",
    feature = "toml"
))]
pub fn decode_envelope(j: &Json) -> Result<Value> {
    fn keys(j: &Json, req: &[&str], opt: &[&str]) -> bool {
        j.as_object().is_some_and(|m| {
            req.iter().all(|k| m.contains_key(*k))
                && m.keys()
                    .all(|k| req.contains(&k.as_str()) || opt.contains(&k.as_str()))
        })
    }
    fn name(j: &Json, ns: &BTreeMap<String, String>) -> Result<Name> {
        if !keys(j, &["local"], &["namespace"]) {
            return Err(repr("invalid name"));
        }
        let local = j["local"]
            .as_str()
            .ok_or_else(|| repr("invalid name"))?
            .into();
        let namespace = if let Some(p) = j.get("namespace") {
            ns.get(p.as_str().ok_or_else(|| repr("invalid namespace"))?)
                .ok_or_else(|| repr("unknown namespace"))?
                .clone()
        } else {
            String::new()
        };
        Ok(Name { local, namespace })
    }
    fn entry(j: &Json, ns: &BTreeMap<String, String>, d: usize) -> Result<(Name, Value)> {
        if !keys(j, &["@name", "@value"], &[]) {
            return Err(repr("invalid entry"));
        }
        Ok((name(&j["@name"], ns)?, node(&j["@value"], ns, d + 1)?))
    }
    fn node(j: &Json, ns: &BTreeMap<String, String>, d: usize) -> Result<Value> {
        if d > crate::limits::current().nesting {
            return Err(fail("KIVO_RESOURCE", "convert", "envelope depth"));
        }
        if !keys(j, &["@type"], &["@value", "@attributes"]) {
            return Err(repr("invalid node"));
        }
        let t = j["@type"].as_str().ok_or_else(|| repr("invalid type"))?;
        let val = j.get("@value");
        if (t == "null") != val.is_none() {
            return Err(repr("invalid value presence"));
        }
        let k = match t {
            "null" => Kind::Null,
            "string" => Kind::String(
                val.and_then(Json::as_str)
                    .ok_or_else(|| repr("invalid string"))?
                    .into(),
            ),
            "number" => {
                let s = val
                    .and_then(Json::as_str)
                    .ok_or_else(|| repr("invalid number"))?;
                if number(s).ok().as_deref() != Some(s) {
                    return Err(repr("noncanonical number"));
                }
                Kind::Number(s.into())
            }
            "boolean" => Kind::Boolean(
                val.and_then(Json::as_bool)
                    .ok_or_else(|| repr("invalid boolean"))?,
            ),
            "object" => {
                let a = val
                    .and_then(Json::as_array)
                    .ok_or_else(|| repr("invalid object"))?;
                let mut m = BTreeMap::new();
                for x in a {
                    let (n, v) = entry(x, ns, d)?;
                    if m.insert(n, v).is_some() {
                        return Err(repr("duplicate name"));
                    }
                }
                Kind::Object(m)
            }
            "array" => {
                let a = val
                    .and_then(Json::as_array)
                    .ok_or_else(|| repr("invalid array"))?;
                let mut out = vec![];
                for x in a {
                    if x.get("@name").is_some() {
                        let (n, v) = entry(x, ns, d)?;
                        out.push((Some(n), v))
                    } else {
                        out.push((None, node(x, ns, d + 1)?))
                    }
                }
                Kind::Array(out)
            }
            _ => return Err(repr("unknown type")),
        };
        let mut v = Value::new(k);
        if let Some(a) = j.get("@attributes") {
            let a = a
                .as_array()
                .filter(|a| !a.is_empty())
                .ok_or_else(|| repr("invalid attributes"))?;
            for x in a {
                let (n, y) = entry(x, ns, d)?;
                if v.attributes.insert(n, y).is_some() {
                    return Err(repr("duplicate attribute"));
                }
            }
        }
        Ok(v)
    }
    if !keys(j, &["@namespaces", "@value"], &[]) {
        return Err(repr("invalid envelope"));
    }
    let m = j["@namespaces"]
        .as_object()
        .ok_or_else(|| repr("invalid namespaces"))?;
    if m.len() > 4096 {
        return Err(fail("KIVO_RESOURCE", "convert", "namespace limit"));
    }
    let mut ns = BTreeMap::new();
    let mut uris = BTreeSet::new();
    for (p, u) in m {
        let u = u.as_str().ok_or_else(|| repr("invalid namespace"))?;
        if !crate::canonical::bare(p) || !crate::resolve::valid_uri(u) || !uris.insert(u) {
            return Err(repr("invalid namespace"));
        }
        ns.insert(p.clone(), u.to_owned());
    }
    node(&j["@value"], &ns, 0)
}
#[cfg(any(
    feature = "json",
    feature = "jsonld",
    feature = "yaml",
    feature = "toml"
))]
pub(crate) fn ordinary(j: &Json, o: &ConversionOptions, root: bool, depth: usize) -> Result<Value> {
    if depth > crate::limits::current().nesting {
        return Err(fail("KIVO_RESOURCE", "convert", "nesting limit"));
    }
    let k = match j {
        Json::Null => Kind::Null,
        Json::Bool(b) => Kind::Boolean(*b),
        Json::String(s) => Kind::String(s.clone()),
        Json::Number(n) => {
            let raw = n.to_string();
            crate::limits::check_number(&raw)?;
            Kind::Number(number(&raw).map_err(|_| repr("unsupported number"))?)
        }
        Json::Array(a) => {
            let mut out = vec![];
            for x in a {
                let mut name = None;
                let mut v = x;
                if o.named_elements
                    && x.as_object().is_some_and(|m| {
                        m.len() == 2 && m.contains_key("@name") && m.contains_key("@value")
                    })
                {
                    name = Some(Name::local(
                        x["@name"]
                            .as_str()
                            .ok_or_else(|| repr("invalid named element"))?,
                    ));
                    v = &x["@value"];
                }
                out.push((name, ordinary(v, o, false, depth + 1)?));
            }
            Kind::Array(out)
        }
        Json::Object(m) => {
            let mut m = m.clone();
            let mut ns = BTreeMap::new();
            if root && o.namespaces {
                if let Some(x) = m.remove("@namespaces") {
                    for (p, u) in x.as_object().ok_or_else(|| repr("invalid namespaces"))? {
                        let u = u
                            .as_str()
                            .filter(|s| crate::resolve::valid_uri(s))
                            .ok_or_else(|| repr("invalid namespace"))?;
                        ns.insert(p.clone(), u.to_owned());
                    }
                }
            }
            if root && o.namespace_wrapper && !ns.is_empty() {
                if m.len() != 1 {
                    return Err(repr("invalid namespace wrapper"));
                }
                return ordinary(
                    m.get("@value")
                        .ok_or_else(|| repr("invalid namespace wrapper"))?,
                    o,
                    false,
                    depth + 1,
                );
            }
            let name = |s: &str| -> Name {
                if let Some((p, l)) = s.split_once(':') {
                    if let Some(u) = ns.get(p) {
                        return Name {
                            namespace: u.clone(),
                            local: l.into(),
                        };
                    }
                }
                Name::local(s)
            };
            let mut attrs = BTreeMap::new();
            if let Some(a) = o.attributes.as_ref().filter(|a| a.enabled) {
                let container = if a.container.is_empty() {
                    "@attributes"
                } else {
                    &a.container
                };
                let val = if a.value.is_empty() {
                    "@value"
                } else {
                    &a.value
                };
                if let Some(x) = m.remove(container) {
                    for (k, v) in x.as_object().ok_or_else(|| repr("invalid attributes"))? {
                        attrs.insert(name(k), ordinary(v, o, false, depth + 1)?);
                    }
                    if let Some(x) = m.get(val) {
                        if m.len() != 1 {
                            return Err(repr("ambiguous attribute wrapper"));
                        }
                        let mut v = ordinary(x, o, false, depth + 1)?;
                        v.attributes = attrs;
                        return Ok(v);
                    }
                }
            }
            let mut props = BTreeMap::new();
            for (k, v) in m {
                if props
                    .insert(name(&k), ordinary(&v, o, false, depth + 1)?)
                    .is_some()
                {
                    return Err(repr("duplicate property"));
                }
            }
            return Ok(Value {
                kind: Kind::Object(props),
                attributes: attrs,
                namespaces: ns,
            });
        }
    };
    Ok(Value::new(k))
}
fn decimal_json(s: &str) -> Result<Json> {
    let t = if s.trim_start_matches('-').starts_with("0x") {
        crate::native::rational(s)
            .ok_or_else(|| repr("number"))?
            .to_integer()
            .to_string()
    } else {
        s.into()
    };
    Ok(Json::Number(t.parse().map_err(|_| repr("number"))?))
}
pub fn to_json(v: &Value, o: &ConversionOptions) -> Result<Json> {
    fn collect(v: &Value, ns: &mut BTreeSet<String>) {
        for (n, x) in &v.attributes {
            if !n.namespace.is_empty() {
                ns.insert(n.namespace.clone());
            }
            collect(x, ns)
        }
        match &v.kind {
            Kind::Object(m) => {
                for (n, x) in m {
                    if !n.namespace.is_empty() {
                        ns.insert(n.namespace.clone());
                    }
                    collect(x, ns)
                }
            }
            Kind::Array(a) => {
                for (n, x) in a {
                    if let Some(n) = n {
                        if !n.namespace.is_empty() {
                            ns.insert(n.namespace.clone());
                        }
                    }
                    collect(x, ns)
                }
            }
            _ => (),
        }
    }
    let mut set = BTreeSet::new();
    collect(v, &mut set);
    let ns: BTreeMap<_, _> = set
        .into_iter()
        .enumerate()
        .map(|(i, u)| (u, format!("ns{}", i + 1)))
        .collect();
    fn walk(
        v: &Value,
        o: &ConversionOptions,
        ns: &BTreeMap<String, String>,
        depth: usize,
    ) -> Result<Json> {
        if depth > crate::limits::current().nesting {
            return Err(fail("KIVO_RESOURCE", "convert", "nesting limit"));
        }
        let name = |n: &Name| {
            if n.namespace.is_empty() {
                n.local.clone()
            } else {
                format!("{}:{}", ns[&n.namespace], n.local)
            }
        };
        let mut x = match &v.kind {
            Kind::Null => Json::Null,
            Kind::Boolean(b) => json!(b),
            Kind::String(s) => json!(s),
            Kind::Number(s) => decimal_json(s)?,
            Kind::Object(m) => {
                let mut out = serde_json::Map::new();
                for (n, v) in m {
                    let k = name(n);
                    if n.namespace.is_empty()
                        && k.split_once(':')
                            .is_some_and(|(p, _)| ns.values().any(|v| v == p))
                    {
                        return Err(repr("ambiguous name"));
                    }
                    if out.insert(k, walk(v, o, ns, depth + 1)?).is_some() {
                        return Err(repr("duplicate name"));
                    }
                }
                Json::Object(out)
            }
            Kind::Array(a) => {
                let mut out = vec![];
                for (n, x) in a {
                    let x = walk(x, o, ns, depth + 1)?;
                    if let Some(n) = n {
                        if !o.named_elements {
                            return Err(repr("named elements require mapping"));
                        }
                        out.push(json!({"@name":name(n),"@value":x}));
                    } else {
                        out.push(x)
                    }
                }
                Json::Array(out)
            }
        };
        if !v.attributes.is_empty() && !o.omit_attributes {
            let default_attributes = AttributeMapping {
                enabled: true,
                ..Default::default()
            };
            let a = match o.attributes.as_ref() {
                Some(a) if a.enabled => a,
                None => &default_attributes,
                _ => return Err(repr("attributes require mapping")),
            };
            let container = if a.container.is_empty() {
                "@attributes"
            } else {
                &a.container
            };
            let val = if a.value.is_empty() {
                "@value"
            } else {
                &a.value
            };
            if container == val {
                return Err(repr("colliding metadata names"));
            }
            let mut attrs = serde_json::Map::new();
            for (n, y) in &v.attributes {
                if attrs.insert(name(n), walk(y, o, ns, depth + 1)?).is_some() {
                    return Err(repr("attribute collision"));
                }
            }
            let attrs = Json::Object(attrs);
            if let Json::Object(ref mut m) = x {
                if m.contains_key(container) {
                    return Err(repr("attribute collision"));
                }
                m.insert(container.into(), attrs);
            } else {
                x = json!({container:attrs,val:x})
            }
        }
        Ok(x)
    }
    let mut x = walk(v, o, &ns, 0)?;
    if o.namespaces && !ns.is_empty() {
        let reverse: BTreeMap<_, _> = ns.iter().map(|(u, p)| (p, u)).collect();
        if o.namespace_wrapper {
            x = json!({"@namespaces":reverse,"@value":x})
        } else if let Some(m) = x.as_object_mut() {
            if m.insert("@namespaces".into(), json!(reverse)).is_some() {
                return Err(repr("namespace collision"));
            }
        } else {
            return Err(repr("namespace requires object root"));
        }
    } else if !ns.is_empty() {
        return Err(repr("namespace requires mapping"));
    }
    Ok(x)
}
#[cfg(any(
    feature = "json",
    feature = "jsonld",
    feature = "xml",
    feature = "yaml",
    feature = "toml"
))]
fn has_attrs(v: &Value) -> bool {
    !v.attributes.is_empty()
        || match &v.kind {
            Kind::Object(m) => m.values().any(has_attrs),
            Kind::Array(a) => a.iter().any(|(_, v)| has_attrs(v)),
            _ => false,
        }
}
#[cfg(any(
    feature = "json",
    feature = "jsonld",
    feature = "xml",
    feature = "yaml",
    feature = "toml"
))]
fn has_array(v: &Value) -> bool {
    match &v.kind {
        Kind::Array(_) => true,
        Kind::Object(m) => m.values().any(has_array),
        _ => v.attributes.values().any(has_array),
    }
}

#[cfg(any(
    feature = "json",
    feature = "jsonld",
    feature = "xml",
    feature = "yaml",
    feature = "toml"
))]
pub fn decode_external(
    data: &[u8],
    format: &str,
    o: &ConversionOptions,
    _opts: &Options,
) -> Result<Value> {
    if data.len() > crate::limits::current().source_bytes {
        return Err(fail("KIVO_RESOURCE", "convert", "source limit"));
    }
    let _text = std::str::from_utf8(data).map_err(|_| repr("invalid UTF-8"))?;
    if !matches!(o.mode.as_str(), "" | "ordinary" | "lossless") {
        return Err(repr("unknown conversion mode"));
    }
    let v = match format {
        #[cfg(feature = "xml")]
        "xml" => crate::xml::decode(_text, o)?,
        #[cfg(feature = "jsonld")]
        "jsonld" => crate::ld::decode(data, o, _opts)?,
        #[cfg(any(feature = "json", feature = "yaml", feature = "toml"))]
        _ => {
            let j = match format {
                #[cfg(feature = "json")]
                "json" => json_input(data)?,
                #[cfg(feature = "yaml")]
                "yaml" => crate::external_syntax::yaml(_text)?,
                #[cfg(feature = "toml")]
                "toml" => crate::external_syntax::toml(_text)?,
                _ => return Err(repr("unknown format")),
            };
            if o.mode == "lossless" {
                decode_envelope(&j)?
            } else {
                ordinary(&j, o, true, 0)?
            }
        }
        #[cfg(not(any(feature = "json", feature = "yaml", feature = "toml")))]
        _ => return Err(repr("unknown format")),
    };
    crate::native::validate_value(&v)?;
    if o.mode == "lossless" && (o.omit_attributes && has_attrs(&v) || o.unordered && has_array(&v))
    {
        return Err(repr("lossy option"));
    }
    Ok(v)
}
#[cfg(any(
    feature = "json",
    feature = "jsonld",
    feature = "xml",
    feature = "yaml",
    feature = "toml"
))]
pub fn encode_external(v: &Value, format: &str, o: &ConversionOptions) -> Result<Vec<u8>> {
    crate::native::validate_value(v)?;
    if !matches!(o.mode.as_str(), "" | "ordinary" | "lossless") {
        return Err(repr("unknown conversion mode"));
    }
    if o.mode == "lossless" && (o.omit_attributes && has_attrs(v) || o.unordered && has_array(v)) {
        return Err(repr("lossy option"));
    }
    let special: Option<Vec<u8>> = match format {
        #[cfg(feature = "xml")]
        "xml" => Some(crate::xml::encode(v, o)?),
        #[cfg(feature = "jsonld")]
        "jsonld" => Some(crate::ld::encode(v, o)?),
        _ => None,
    };
    if let Some(b) = special {
        if b.len() > crate::limits::current().expansion_bytes {
            return Err(fail("KIVO_RESOURCE", "convert", "output limit"));
        }
        return Ok(b);
    }
    #[cfg(not(any(feature = "json", feature = "yaml", feature = "toml")))]
    {
        Err(repr("unknown format"))
    }
    #[cfg(any(feature = "json", feature = "yaml", feature = "toml"))]
    {
        let j = if o.mode == "lossless" {
            v.envelope()
        } else {
            to_json(v, o)?
        };
        let b = match format {
            #[cfg(feature = "json")]
            "json" => serde_json::to_vec(&j).map_err(|_| repr("JSON encoding"))?,
            #[cfg(feature = "yaml")]
            "yaml" => serde_json::to_vec(&j).map_err(|_| repr("YAML encoding"))?,
            #[cfg(feature = "toml")]
            "toml" => {
                fn toml_value(j: &Json) -> Result<toml::Value> {
                    use num_traits::ToPrimitive;
                    Ok(match j {
                        Json::String(s) => toml::Value::String(s.clone()),
                        Json::Bool(b) => toml::Value::Boolean(*b),
                        Json::Number(n) => {
                            let r = crate::native::rational(&n.to_string())
                                .ok_or_else(|| repr("invalid number"))?;
                            if r.is_integer() && r.to_integer().to_i64().is_some() {
                                toml::Value::Integer(r.to_integer().to_i64().unwrap())
                            } else {
                                let f = r.to_f64().ok_or_else(|| repr("TOML number range"))?;
                                if num_rational::BigRational::from_float(f).as_ref() != Some(&r) {
                                    return Err(repr("inexact TOML number"));
                                }
                                toml::Value::Float(f)
                            }
                        }
                        Json::Array(a) => {
                            toml::Value::Array(a.iter().map(toml_value).collect::<Result<_>>()?)
                        }
                        Json::Object(m) => toml::Value::Table(
                            m.iter()
                                .map(|(k, v)| Ok((k.clone(), toml_value(v)?)))
                                .collect::<Result<_>>()?,
                        ),
                        Json::Null => return Err(repr("TOML has no null")),
                    })
                }
                let t = toml_value(&j)?;
                let s = toml::to_string(&t).map_err(|_| repr("TOML representation"))?;
                s.into_bytes()
            }
            _ => return Err(repr("unknown format")),
        };
        if b.len() > 8388608 {
            return Err(fail("KIVO_RESOURCE", "convert", "output limit"));
        }
        Ok(b)
    }
}
#[cfg(feature = "xml")]
pub(crate) fn b64decode(s: &str) -> Result<String> {
    String::from_utf8(B64.decode(s).map_err(|_| repr("invalid base64"))?)
        .map_err(|_| repr("invalid UTF-8"))
}
#[cfg(feature = "xml")]
pub(crate) fn b64encode(s: &str) -> String {
    B64.encode(s.as_bytes())
}
