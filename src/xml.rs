use crate::{
    interchange::{b64decode, b64encode, decode_envelope, repr, ConversionOptions},
    native::{fail, Kind, Name, Result, Value},
};
use roxmltree::Node;
use serde_json::{json, Value as Json};
use std::collections::BTreeMap;

const NS: &str = "urn:kivo:lossless:1";
fn name(n: roxmltree::ExpandedName<'_, '_>) -> Name {
    Name {
        namespace: n.namespace().unwrap_or("").into(),
        local: n.name().into(),
    }
}
pub fn decode(s: &str, o: &ConversionOptions) -> Result<Value> {
    // DTD processing is never enabled, including for internal entities.
    if s.contains("<!DOCTYPE") {
        return Err(repr("DTD prohibited"));
    }
    let doc = roxmltree::Document::parse(s).map_err(|_| repr("invalid XML"))?;
    fn tree(n: Node<'_, '_>, expected: &str, d: usize) -> Result<Json> {
        if d > 1024 {
            return Err(fail("KIVO_RESOURCE", "convert", "XML depth"));
        }
        if n.tag_name().namespace() != Some(NS)
            || n.tag_name().name() != expected
            || n.attributes().len() != 0
        {
            return Err(repr("invalid lossless XML"));
        }
        let kids: Vec<_> = n.children().filter(|x| x.is_element()).collect();
        let text: String = n
            .children()
            .filter_map(|x| x.text().filter(|_| x.is_text()))
            .collect();
        if matches!(expected, "name" | "string" | "boolean") {
            if !kids.is_empty() {
                return Err(repr("invalid XML scalar"));
            }
            return if expected == "boolean" {
                match text.as_str() {
                    "true" => Ok(json!(true)),
                    "false" => Ok(json!(false)),
                    _ => Err(repr("invalid boolean")),
                }
            } else {
                Ok(json!(b64decode(&text)?))
            };
        }
        if !text.trim().is_empty() {
            return Err(repr("invalid XML text"));
        }
        match expected {
            "value" if kids.len() == 1 => {
                let k = kids[0].tag_name().name();
                if !matches!(k, "object" | "array" | "string" | "boolean") {
                    return Err(repr("invalid XML type"));
                }
                tree(kids[0], k, d + 1)
            }
            "object" => {
                let mut out = serde_json::Map::new();
                for c in kids {
                    if c.tag_name().namespace() != Some(NS)
                        || c.tag_name().name() != "member"
                        || c.attributes().len() != 0
                    {
                        return Err(repr("invalid member"));
                    }
                    let cs: Vec<_> = c.children().filter(|x| x.is_element()).collect();
                    if cs.len() != 2 {
                        return Err(repr("invalid member"));
                    }
                    let key = tree(cs[0], "name", d + 1)?
                        .as_str()
                        .ok_or_else(|| repr("invalid name"))?
                        .to_owned();
                    let val = tree(cs[1], "value", d + 1)?;
                    if out.insert(key, val).is_some() {
                        return Err(repr("duplicate member"));
                    }
                }
                Ok(Json::Object(out))
            }
            "array" => {
                let mut out = vec![];
                for c in kids {
                    if c.tag_name().namespace() != Some(NS)
                        || c.tag_name().name() != "item"
                        || c.attributes().len() != 0
                    {
                        return Err(repr("invalid item"));
                    }
                    let cs: Vec<_> = c.children().filter(|x| x.is_element()).collect();
                    if cs.len() != 1 {
                        return Err(repr("invalid item"));
                    }
                    out.push(tree(cs[0], "value", d + 1)?);
                }
                Ok(Json::Array(out))
            }
            _ => Err(repr("invalid XML tree")),
        }
    }
    if o.mode == "lossless" {
        return decode_envelope(&tree(doc.root_element(), "value", 0)?);
    }
    fn walk(n: Node<'_, '_>, d: usize) -> Result<Value> {
        if d > crate::limits::current().nesting {
            return Err(fail("KIVO_RESOURCE", "convert", "XML depth"));
        }
        let mut attrs = BTreeMap::new();
        for a in n.attributes() {
            attrs.insert(
                Name {
                    namespace: a.namespace().unwrap_or("").into(),
                    local: a.name().into(),
                },
                Value::string(a.value()),
            );
        }
        let children: Vec<_> = n.children().filter(|x| x.is_element()).collect();
        let text: String = n
            .children()
            .filter_map(|x| x.text().filter(|_| x.is_text()))
            .collect();
        let k = if children.is_empty() {
            Kind::String(text)
        } else if children.len() == 1 && text.is_empty() {
            let c = children[0];
            Kind::Object(BTreeMap::from([(name(c.tag_name()), walk(c, d + 1)?)]))
        } else {
            let mut a = vec![];
            let mut pending = String::new();
            for c in n.children() {
                if c.is_text() {
                    pending.push_str(c.text().unwrap_or(""))
                } else if c.is_element() {
                    if !pending.is_empty() {
                        a.push((None, Value::string(std::mem::take(&mut pending))))
                    }
                    a.push((Some(name(c.tag_name())), walk(c, d + 1)?));
                }
            }
            if !pending.is_empty() {
                a.push((None, Value::string(pending)))
            }
            Kind::Array(a)
        };
        let mut v = Value::new(k);
        v.attributes = attrs;
        Ok(v)
    }
    let root = doc.root_element();
    Ok(Value::new(Kind::Object(BTreeMap::from([(
        name(root.tag_name()),
        walk(root, 0)?,
    )]))))
}
fn xml_name(s: &str) -> bool {
    fn start(c: char) -> bool {
        let n = c as u32;
        c == '_'
            || c.is_alphabetic()
            || matches!(n,0xc0..=0xd6|0xd8..=0xf6|0xf8..=0x2ff|0x370..=0x37d|0x37f..=0x1fff|0x200c..=0x200d|0x2070..=0x218f|0x2c00..=0x2fef|0x3001..=0xd7ff|0xf900..=0xfdcf|0xfdf0..=0xfffd|0x10000..=0xeffff)
    }
    let mut c = s.chars();
    c.next().is_some_and(start)
        && c.all(|x| {
            start(x)
                || x.is_numeric()
                || matches!(x, '-' | '.' | '\u{b7}')
                || matches!(x as u32,0x300..=0x36f|0x203f..=0x2040)
        })
}
fn escape(s: &str) -> Result<String> {
    if s.chars()
        .any(|c| !matches!(c as u32,9|10|13|0x20..=0xd7ff|0xe000..=0xfffd|0x10000..=0x10ffff))
    {
        return Err(repr("invalid XML character"));
    }
    Ok(s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\r', "&#13;"))
}
pub fn encode(v: &Value, o: &ConversionOptions) -> Result<Vec<u8>> {
    if o.mode == "lossless" {
        fn tree(j: &Json, out: &mut String) {
            match j {
                Json::String(s) => {
                    out.push_str("<string>");
                    out.push_str(&b64encode(s));
                    out.push_str("</string>")
                }
                Json::Bool(b) => {
                    out.push_str("<boolean>");
                    out.push_str(if *b { "true" } else { "false" });
                    out.push_str("</boolean>")
                }
                Json::Array(a) => {
                    out.push_str("<array>");
                    for x in a {
                        out.push_str("<item><value>");
                        tree(x, out);
                        out.push_str("</value></item>")
                    }
                    out.push_str("</array>")
                }
                Json::Object(m) => {
                    out.push_str("<object>");
                    for (k, x) in m.iter().collect::<std::collections::BTreeMap<_, _>>() {
                        out.push_str("<member><name>");
                        out.push_str(&b64encode(k));
                        out.push_str("</name><value>");
                        tree(x, out);
                        out.push_str("</value></member>")
                    }
                    out.push_str("</object>")
                }
                _ => unreachable!(
                    "logical envelope contains only strings, booleans, arrays and objects"
                ),
            }
        }
        let mut s = format!("<value xmlns=\"{NS}\">");
        tree(&v.envelope(), &mut s);
        s.push_str("</value>");
        return Ok(s.into_bytes());
    }
    let Kind::Object(m) = &v.kind else {
        return Err(repr("XML requires object root"));
    };
    if m.len() != 1 || !v.attributes.is_empty() {
        return Err(repr("XML requires one root"));
    }
    fn collect(v: &Value, ns: &mut BTreeMap<String, String>) {
        for (n, x) in &v.attributes {
            if !n.namespace.is_empty() {
                ns.insert(n.namespace.clone(), String::new());
            }
            collect(x, ns)
        }
        match &v.kind {
            Kind::Object(m) => {
                for (n, x) in m {
                    if !n.namespace.is_empty() {
                        ns.insert(n.namespace.clone(), String::new());
                    }
                    collect(x, ns)
                }
            }
            Kind::Array(a) => {
                for (n, x) in a {
                    if let Some(n) = n {
                        if !n.namespace.is_empty() {
                            ns.insert(n.namespace.clone(), String::new());
                        }
                    }
                    collect(x, ns)
                }
            }
            _ => (),
        }
    }
    let mut ns = BTreeMap::new();
    collect(v, &mut ns);
    for (i, (u, p)) in ns.iter_mut().enumerate() {
        if u == "http://www.w3.org/2000/xmlns/" {
            return Err(repr("reserved namespace"));
        }
        *p = if u == "http://www.w3.org/XML/1998/namespace" {
            "xml".into()
        } else {
            format!("ns{}", i + 1)
        };
    }
    fn write(
        n: &Name,
        v: &Value,
        ns: &BTreeMap<String, String>,
        o: &ConversionOptions,
        out: &mut String,
        root: bool,
        d: usize,
    ) -> Result<()> {
        if d > crate::limits::current().nesting {
            return Err(fail("KIVO_RESOURCE", "convert", "XML depth"));
        }
        let name = |n: &Name| -> Result<String> {
            if !xml_name(&n.local) {
                return Err(repr("invalid XML name"));
            }
            if n.namespace.is_empty() {
                Ok(n.local.clone())
            } else {
                Ok(format!(
                    "{}:{}",
                    ns.get(&n.namespace).ok_or_else(|| repr("namespace"))?,
                    n.local
                ))
            }
        };
        let tag = name(n)?;
        out.push('<');
        out.push_str(&tag);
        if root {
            for (u, p) in ns {
                if p != "xml" {
                    out.push_str(&format!(" xmlns:{p}=\"{}\"", escape(u)?))
                }
            }
        }
        if !o.omit_attributes {
            for (n, x) in &v.attributes {
                if n.namespace.is_empty() && n.local == "xmlns" {
                    return Err(repr("reserved attribute"));
                }
                let Kind::String(s) = &x.kind else {
                    return Err(repr("XML attribute must be string"));
                };
                if !x.attributes.is_empty() {
                    return Err(repr("nested XML attribute"));
                }
                let value = escape(s)?.replace('\n', "&#10;").replace('\t', "&#9;");
                out.push_str(&format!(" {}=\"{}\"", name(n)?, value));
            }
        }
        out.push('>');
        match &v.kind {
            Kind::String(s) => out.push_str(&escape(s)?),
            Kind::Object(m) => {
                if m.len() != 1 {
                    return Err(repr("XML object order is ambiguous"));
                }
                for (n, x) in m {
                    write(n, x, ns, o, out, false, d + 1)?
                }
            }
            Kind::Array(a) => {
                let named = a.iter().filter(|(n, _)| n.is_some()).count();
                if named == 0 || named == 1 && a.len() == 1 {
                    return Err(repr("ambiguous XML array"));
                }
                for (n, x) in a {
                    if let Some(n) = n {
                        write(n, x, ns, o, out, false, d + 1)?
                    } else if let Kind::String(s) = &x.kind {
                        if !x.attributes.is_empty() {
                            return Err(repr("XML text attributes"));
                        }
                        out.push_str(&escape(s)?)
                    } else {
                        return Err(repr("XML text must be string"));
                    }
                }
            }
            _ => return Err(repr("XML scalar requires mapping")),
        }
        out.push_str(&format!("</{tag}>"));
        Ok(())
    }
    let (n, x) = m.iter().next().unwrap();
    let mut out = String::new();
    write(n, x, &ns, o, &mut out, true, 0)?;
    Ok(out.into_bytes())
}
