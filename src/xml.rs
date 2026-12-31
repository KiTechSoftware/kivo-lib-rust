use crate::{
    interchange::{ConversionOptions, b64decode, b64encode, decode_envelope, repr},
    native::{Kind, Name, Result, Value, fail},
};
use roxmltree::Node;
use serde_json::{Value as Json, json};
use std::collections::BTreeMap;

const NS: &str = "urn:kivo:lossless:1";

// The common unqualified XML subset can be decoded without building a
// second XML document tree. Anything requiring XML normalization, entities,
// attributes or namespaces goes through the full reader.
fn simple_xml(source: &str) -> Option<Value> {
    use quick_xml::{Reader, events::Event};
    if source.contains(['&', '=', ':', '\r'])
        || source.contains("<!")
        || source.contains("<?")
        || source.contains("]]>")
        || source
            .bytes()
            .any(|b| b < 32 && !matches!(b, b'\n' | b'\t'))
        || (!source.is_ascii() && source.chars().any(|c| matches!(c as u32, 0xfffe | 0xffff)))
    {
        return None;
    }
    struct Frame {
        name: Name,
        children: Vec<(Option<Name>, Value)>,
        text: String,
    }
    impl Frame {
        fn finish(mut self) -> (Name, Value) {
            let kind = if self.children.is_empty() {
                Kind::String(self.text)
            } else {
                if !self.text.is_empty() {
                    self.children.push((None, Value::string(self.text)));
                }
                if self.children.len() == 1 && self.children[0].0.is_some() {
                    let (name, value) = self.children.pop().unwrap();
                    Kind::Object(BTreeMap::from([(name.unwrap(), value)]))
                } else {
                    Kind::Array(self.children)
                }
            };
            (self.name, Value::new(kind))
        }
        fn child(&mut self, child: (Name, Value)) {
            if !self.text.is_empty() {
                self.children
                    .push((None, Value::string(std::mem::take(&mut self.text))));
            }
            self.children.push((Some(child.0), child.1));
        }
    }
    let limits = crate::limits::current();
    let mut reader = Reader::from_str(source);
    let mut stack: Vec<Frame> = Vec::new();
    let mut root = None;
    let mut count = 0usize;
    loop {
        match reader.read_event().ok()? {
            event @ (Event::Start(_) | Event::Empty(_)) => {
                let empty = matches!(event, Event::Empty(_));
                let e = match event {
                    Event::Start(e) | Event::Empty(e) => e,
                    _ => unreachable!(),
                };
                if stack.len() > limits.nesting
                    || count >= limits.visits
                    || e.attributes().next().is_some()
                {
                    return None;
                }
                count += 1;
                let name = e.name();
                let name = std::str::from_utf8(name.as_ref()).ok()?;
                if !name.is_ascii() || !xml_name(name) {
                    return None;
                }
                let frame = Frame {
                    name: Name::local(name),
                    children: Vec::new(),
                    text: String::new(),
                };
                if empty {
                    let child = frame.finish();
                    if let Some(parent) = stack.last_mut() {
                        parent.child(child);
                    } else if root.replace(child).is_some() {
                        return None;
                    }
                } else {
                    if stack.is_empty() && root.is_some() {
                        return None;
                    }
                    stack.push(frame);
                }
            }
            Event::End(_) => {
                let child = stack.pop()?.finish();
                if let Some(parent) = stack.last_mut() {
                    parent.child(child);
                } else if root.replace(child).is_some() {
                    return None;
                }
            }
            Event::Text(text) => {
                let text = std::str::from_utf8(text.as_ref()).ok()?;
                if let Some(frame) = stack.last_mut() {
                    frame.text.push_str(text);
                } else if !text.bytes().all(|b| matches!(b, b' ' | b'\t' | b'\n')) {
                    return None;
                }
            }
            Event::Eof => break,
            _ => return None,
        }
    }
    if !stack.is_empty() {
        return None;
    }
    let (name, value) = root?;
    Some(Value::new(Kind::Object(BTreeMap::from([(name, value)]))))
}

fn name(n: roxmltree::ExpandedName<'_, '_>) -> Name {
    Name {
        namespace: n.namespace().unwrap_or("").into(),
        local: n.name().into(),
    }
}
pub fn decode(s: &str, o: &ConversionOptions) -> Result<Value> {
    if o.mode != "lossless" {
        if let Some(value) = simple_xml(s) {
            return Ok(value);
        }
    }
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
    fn walk(n: Node<'_, '_>, d: usize, nesting: usize) -> Result<Value> {
        if d > nesting {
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
        // Text-only elements and single-element wrappers are common in XML
        // configuration files. Avoid collecting or rescanning their children.
        let mut direct = n.children();
        let first_child = direct.next();
        if direct.next().is_none() {
            let kind = match first_child {
                None => Some(Kind::String(String::new())),
                Some(c) if c.is_text() => Some(Kind::String(c.text().unwrap_or("").into())),
                Some(c) if c.is_element() => Some(Kind::Object(BTreeMap::from([(
                    name(c.tag_name()),
                    walk(c, d + 1, nesting)?,
                )]))),
                _ => None,
            };
            if let Some(kind) = kind {
                let mut v = Value::new(kind);
                v.attributes = attrs;
                return Ok(v);
            }
        }
        let mut elements = n.children().filter(|x| x.is_element());
        let first = elements.next();
        let second = elements.next();
        let has_text = n
            .children()
            .any(|x| x.is_text() && x.text().is_some_and(|s| !s.is_empty()));
        let k = if let Some(c) = first.filter(|_| second.is_none() && !has_text) {
            Kind::Object(BTreeMap::from([(
                name(c.tag_name()),
                walk(c, d + 1, nesting)?,
            )]))
        } else if first.is_none() {
            let text: String = n
                .children()
                .filter_map(|x| x.text().filter(|_| x.is_text()))
                .collect();
            Kind::String(text)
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
                    a.push((Some(name(c.tag_name())), walk(c, d + 1, nesting)?));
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
        walk(root, 0, crate::limits::current().nesting)?,
    )]))))
}
pub(crate) fn xml_name(s: &str) -> bool {
    if s.is_ascii() {
        let mut bytes = s.bytes();
        return bytes
            .next()
            .is_some_and(|b| b.is_ascii_alphabetic() || b == b'_')
            && bytes.all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'));
    }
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

fn escape_into(s: &str, out: &mut String, attribute: bool) -> Result<()> {
    if !s.is_ascii()
        && s.chars()
            .any(|c| !matches!(c as u32,9|10|13|0x20..=0xd7ff|0xe000..=0xfffd|0x10000..=0x10ffff))
    {
        return Err(repr("invalid XML character"));
    }
    let mut start = 0;
    for (i, b) in s.bytes().enumerate() {
        let replacement = match b {
            b'&' => "&amp;",
            b'<' => "&lt;",
            b'>' => "&gt;",
            b'"' => "&quot;",
            b'\r' => "&#13;",
            b'\n' if attribute => "&#10;",
            b'\t' if attribute => "&#9;",
            0..=8 | 11..=12 | 14..=31 => return Err(repr("invalid XML character")),
            _ => continue,
        };
        out.push_str(&s[start..i]);
        out.push_str(replacement);
        start = i + 1;
    }
    out.push_str(&s[start..]);
    Ok(())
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
    struct WriteContext<'a> {
        ns: &'a BTreeMap<String, String>,
        options: &'a ConversionOptions,
        nesting: usize,
    }
    fn write(
        n: &Name,
        v: &Value,
        context: &WriteContext<'_>,
        out: &mut String,
        root: bool,
        d: usize,
    ) -> Result<()> {
        let ns = context.ns;
        let o = context.options;
        if d > context.nesting {
            return Err(fail("KIVO_RESOURCE", "convert", "XML depth"));
        }
        fn name<'a>(
            n: &'a Name,
            ns: &BTreeMap<String, String>,
        ) -> Result<std::borrow::Cow<'a, str>> {
            if !xml_name(&n.local) {
                return Err(repr("invalid XML name"));
            }
            if n.namespace.is_empty() {
                Ok(std::borrow::Cow::Borrowed(&n.local))
            } else {
                Ok(std::borrow::Cow::Owned(format!(
                    "{}:{}",
                    ns.get(&n.namespace).ok_or_else(|| repr("namespace"))?,
                    n.local
                )))
            }
        }
        let tag = name(n, ns)?;
        out.push('<');
        out.push_str(&tag);
        if root {
            for (u, p) in ns {
                if p != "xml" {
                    out.push_str(" xmlns:");
                    out.push_str(p);
                    out.push_str("=\"");
                    escape_into(u, out, false)?;
                    out.push('"');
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
                out.push(' ');
                out.push_str(&name(n, ns)?);
                out.push_str("=\"");
                escape_into(s, out, true)?;
                out.push('"');
            }
        }
        out.push('>');
        match &v.kind {
            Kind::String(s) => escape_into(s, out, false)?,
            Kind::Object(m) => {
                if m.len() != 1 {
                    return Err(repr("XML object order is ambiguous"));
                }
                for (n, x) in m {
                    write(n, x, context, out, false, d + 1)?
                }
            }
            Kind::Array(a) => {
                let named = a.iter().filter(|(n, _)| n.is_some()).count();
                if named == 0 || named == 1 && a.len() == 1 {
                    return Err(repr("ambiguous XML array"));
                }
                for (n, x) in a {
                    if let Some(n) = n {
                        write(n, x, context, out, false, d + 1)?
                    } else if let Kind::String(s) = &x.kind {
                        if !x.attributes.is_empty() {
                            return Err(repr("XML text attributes"));
                        }
                        escape_into(s, out, false)?
                    } else {
                        return Err(repr("XML text must be string"));
                    }
                }
            }
            _ => return Err(repr("XML scalar requires mapping")),
        }
        out.push_str("</");
        out.push_str(&tag);
        out.push('>');
        Ok(())
    }
    let (n, x) = m.iter().next().unwrap();
    let mut out = String::new();
    let context = WriteContext {
        ns: &ns,
        options: o,
        nesting: crate::limits::current().nesting,
    };
    write(n, x, &context, &mut out, true, 0)?;
    Ok(out.into_bytes())
}

#[cfg(test)]
mod simple_xml_tests {
    use super::*;
    use proptest::prelude::*;

    proptest! {
        #[test]
        fn streaming_matches_full_xml(
            values in prop::collection::vec("[a-zA-Z0-9 ]{0,30}", 0..30),
            spaces in prop::sample::select(vec!["", " ", "\n  "])
        ) {
            let mut source = String::from("<root>");
            for value in values {
                source.push_str(spaces);
                source.push_str("<item><text>");
                source.push_str(&value);
                source.push_str("</text><empty/></item>");
            }
            source.push_str("</root>");
            let fast = simple_xml(&source).unwrap();
            let full = decode(&format!("<?xml version=\"1.0\"?>{source}"), &ConversionOptions::default()).unwrap();
            prop_assert_eq!(fast, full);
        }
    }
}
