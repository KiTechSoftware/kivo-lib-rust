use crate::{
    interchange::{decode_envelope, json_input, repr, ConversionOptions, VocabularyEntry},
    native::{rational, Kind, Result, Value},
    resolve::{valid_uri, Options},
};
use serde_json::{json, Value as Json};
use std::collections::{BTreeMap, BTreeSet};

const PAYLOAD: &str = "urn:kivo:lossless:1:data";
fn vocabulary(o: &ConversionOptions) -> Result<()> {
    let mut names = BTreeSet::new();
    let mut iris = BTreeSet::new();
    for e in &o.vocabulary {
        if !valid_uri(&e.iri)
            || e.iri == PAYLOAD
            || !matches!(e.role.as_str(), "property" | "identifier" | "type")
            || !names.insert(e.name.clone())
            || !iris.insert((e.role.clone(), e.iri.clone()))
            || !e.language.is_empty() && !e.datatype.is_empty()
            || e.role != "property" && (!e.language.is_empty() || !e.datatype.is_empty())
            || !e.datatype.is_empty() && !valid_uri(&e.datatype)
        {
            return Err(repr("invalid vocabulary"));
        }
    }
    Ok(())
}
fn project(v: &Value, o: &ConversionOptions) -> Result<Json> {
    vocabulary(o)?;
    fn val(v: &Value, o: &ConversionOptions) -> Result<Json> {
        if !v.attributes.is_empty() {
            return Err(repr("unmapped JSON-LD attributes"));
        }
        Ok(match &v.kind {
            Kind::String(s) => json!({"@value":s}),
            Kind::Boolean(b) => json!({"@value":b}),
            Kind::Number(s) => {
                let r = rational(s).ok_or_else(|| repr("invalid number"))?;
                let f = num_traits::ToPrimitive::to_f64(&r).ok_or_else(|| repr("number range"))?;
                if num_rational::BigRational::from_float(f).as_ref() != Some(&r) {
                    return Err(repr("inexact JSON-LD number"));
                }
                json!({"@value":crate::interchange::to_json(v,&Default::default())?})
            }
            Kind::Object(_) => project(v, o)?,
            Kind::Array(a) => {
                let mut out = vec![];
                for (n, x) in a {
                    if n.is_some() {
                        return Err(repr("named JSON-LD element"));
                    }
                    out.push(val(x, o)?)
                }
                if o.unordered {
                    Json::Array(out)
                } else {
                    json!({"@list":out})
                }
            }
            Kind::Null => return Err(repr("unmapped null")),
        })
    }
    let Kind::Object(m) = &v.kind else {
        return Err(repr("JSON-LD requires object"));
    };
    if !v.attributes.is_empty() {
        return Err(repr("unmapped attributes"));
    }
    let mut out = serde_json::Map::new();
    for (n, x) in m {
        let e = o
            .vocabulary
            .iter()
            .find(|e| e.name == *n)
            .ok_or_else(|| repr("unmapped property"))?;
        match e.role.as_str() {
            "identifier" => {
                let Kind::String(s) = &x.kind else {
                    return Err(repr("invalid identifier"));
                };
                if !valid_uri(s)
                    || !x.attributes.is_empty()
                    || out.insert("@id".into(), json!(s)).is_some()
                {
                    return Err(repr("invalid identifier"));
                }
            }
            "type" => {
                let vals = match &x.kind {
                    Kind::String(s) => vec![s.clone()],
                    Kind::Array(a) => a
                        .iter()
                        .map(|(n, v)| match (&v.kind, n) {
                            (Kind::String(s), None) => Ok(s.clone()),
                            _ => Err(repr("invalid type")),
                        })
                        .collect::<Result<Vec<_>>>()?,
                    _ => return Err(repr("invalid type")),
                };
                if vals.iter().any(|s| !valid_uri(s))
                    || out.insert("@type".into(), json!(vals)).is_some()
                {
                    return Err(repr("invalid type"));
                }
            }
            _ => {
                let mut y = val(x, o)?;
                if !e.language.is_empty() || !e.datatype.is_empty() {
                    let m = y
                        .as_object_mut()
                        .filter(|m| m.contains_key("@value"))
                        .ok_or_else(|| repr("invalid literal mapping"))?;
                    if !e.language.is_empty() {
                        m.insert("@language".into(), json!(e.language));
                    } else {
                        m.insert("@type".into(), json!(e.datatype));
                    }
                }
                out.insert(e.iri.clone(), if y.is_array() { y } else { json!([y]) });
            }
        }
    }
    Ok(Json::Object(out))
}
pub fn encode(v: &Value, o: &ConversionOptions) -> Result<Vec<u8>> {
    vocabulary(o)?;
    let mut j = if o.mode == "lossless" && o.vocabulary.is_empty() {
        json!({})
    } else {
        project(v, o)?
    };
    if o.mode == "lossless" {
        j[PAYLOAD] = json!({"@type":"@json","@value":v.envelope()})
    }
    serde_json::to_vec(&j).map_err(|_| repr("JSON-LD encoding"))
}
pub fn decode(bytes: &[u8], o: &ConversionOptions, opts: &Options) -> Result<Value> {
    vocabulary(o)?;
    let expanded_bytes = crate::ld_processing::ld_expand(bytes, opts)?;
    let expanded = json_input(&expanded_bytes)?;
    let mut roots = if let Some(a) = expanded.as_array() {
        a.clone()
    } else {
        vec![expanded]
    };
    if !o.selected_node.is_empty() {
        fn select(x: &Json, id: &str, out: &mut Vec<Json>) {
            if let Some(m) = x.as_object() {
                if m.get("@id").and_then(Json::as_str) == Some(id) && m.len() > 1 {
                    out.push(x.clone())
                }
                for (k, v) in m {
                    if k != "@value" {
                        select(v, id, out)
                    }
                }
            } else if let Some(a) = x.as_array() {
                for v in a {
                    select(v, id, out)
                }
            }
        }
        let mut found = vec![];
        for x in &roots {
            select(x, &o.selected_node, &mut found)
        }
        roots = found;
    }
    if o.mode == "lossless" {
        fn visit(x: &Json, out: &mut Vec<Json>) {
            if let Some(m) = x.as_object() {
                if let Some(a) = m.get(PAYLOAD).and_then(Json::as_array) {
                    if a.len() == 1 && a[0].get("@type").and_then(Json::as_str) == Some("@json") {
                        out.push(a[0]["@value"].clone());
                    }
                }
                for (k, v) in m {
                    if k != PAYLOAD && k != "@value" {
                        visit(v, out)
                    }
                }
            } else if let Some(a) = x.as_array() {
                for v in a {
                    visit(v, out)
                }
            }
        }
        let mut found = vec![];
        for x in &roots {
            visit(x, &mut found)
        }
        if found.len() != 1 {
            return Err(repr("missing or ambiguous JSON-LD payload"));
        }
        let v = decode_envelope(&found[0])?;
        // Compare the complete semantic projection after removing the payload.
        if roots.len() != 1 {
            return Err(repr("ambiguous JSON-LD root"));
        }
        let mut actual = roots.remove(0);
        actual
            .as_object_mut()
            .ok_or_else(|| repr("invalid JSON-LD root"))?
            .remove(PAYLOAD);
        let expected = if o.vocabulary.is_empty() {
            json!({})
        } else {
            project(&v, o)?
        };
        let matches = if o.vocabulary.is_empty() {
            actual == expected
        } else {
            crate::ld_processing::same_graph(
                &serde_json::to_vec(&actual).map_err(|_| repr("invalid projection"))?,
                &serde_json::to_vec(&expected).map_err(|_| repr("invalid projection"))?,
                opts,
            )?
        };
        if !matches {
            return Err(repr("JSON-LD projection mismatch"));
        }
        return Ok(v);
    }
    if roots.len() != 1 {
        return Err(repr("ambiguous JSON-LD root"));
    }
    fn role<'a>(o: &'a ConversionOptions, r: &str) -> Result<&'a VocabularyEntry> {
        let mut it = o.vocabulary.iter().filter(|e| e.role == r);
        let e = it.next().ok_or_else(|| repr("unmapped role"))?;
        if it.next().is_some() {
            return Err(repr("ambiguous role"));
        }
        Ok(e)
    }
    fn read(x: &Json, o: &ConversionOptions) -> Result<Value> {
        let m = x.as_object().ok_or_else(|| repr("invalid JSON-LD node"))?;
        if let Some(v) = m.get("@value") {
            return crate::interchange::ordinary(v, &Default::default(), true, 0);
        }
        if let Some(a) = m.get("@list").and_then(Json::as_array) {
            return Ok(Value::new(Kind::Array(
                a.iter()
                    .map(|x| Ok((None, read(x, o)?)))
                    .collect::<Result<_>>()?,
            )));
        }
        let mut props = BTreeMap::new();
        for (k, v) in m {
            let (n, x) = if k == "@id" {
                let e = role(o, "identifier")?;
                let s = v
                    .as_str()
                    .filter(|s| valid_uri(s))
                    .ok_or_else(|| repr("invalid id"))?;
                (e.name.clone(), Value::string(s))
            } else if k == "@type" {
                let e = role(o, "type")?;
                let a = v.as_array().ok_or_else(|| repr("invalid type"))?;
                let mut vals = vec![];
                for t in a {
                    let s = t
                        .as_str()
                        .filter(|s| valid_uri(s))
                        .ok_or_else(|| repr("invalid type"))?;
                    vals.push((None, Value::string(s)))
                }
                let x = if vals.len() == 1 {
                    vals.remove(0).1
                } else {
                    Value::new(Kind::Array(vals))
                };
                (e.name.clone(), x)
            } else {
                let e = o
                    .vocabulary
                    .iter()
                    .find(|e| e.role == "property" && e.iri == *k)
                    .ok_or_else(|| repr("unmapped predicate"))?;
                let a = v
                    .as_array()
                    .filter(|a| !a.is_empty())
                    .ok_or_else(|| repr("invalid predicate"))?;
                if a.len() > 1 && !o.unordered {
                    return Err(repr("unordered values"));
                }
                for x in a {
                    let lang = x.get("@language").and_then(Json::as_str).unwrap_or("");
                    let typ = x.get("@type").and_then(Json::as_str).unwrap_or("");
                    if !lang.eq_ignore_ascii_case(&e.language) || typ != e.datatype {
                        return Err(repr("literal mapping mismatch"));
                    }
                }
                let x = if a.len() == 1 {
                    read(&a[0], o)?
                } else {
                    Value::new(Kind::Array(
                        a.iter()
                            .map(|x| Ok((None, read(x, o)?)))
                            .collect::<Result<_>>()?,
                    ))
                };
                (e.name.clone(), x)
            };
            if props.insert(n, x).is_some() {
                return Err(repr("duplicate mapping"));
            }
        }
        Ok(Value::new(Kind::Object(props)))
    }
    read(&roots[0], o)
}
