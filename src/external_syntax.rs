use crate::{
    interchange::repr,
    native::{fail, number, Result},
};
use serde_json::{json, Map, Value as Json};
#[cfg(feature = "yaml")]
use std::collections::BTreeMap;
#[cfg(feature = "yaml")]
use yaml_rust2::{
    parser::{Event, Parser, Tag},
    scanner::TScalarStyle,
};

#[cfg(any(feature = "yaml", feature = "toml"))]
fn numeric(s: &str) -> Result<Json> {
    let mut n = s.replace('_', "");
    if matches!(
        n.to_ascii_lowercase().as_str(),
        ".inf" | "+.inf" | "-.inf" | ".nan"
    ) {
        return Err(repr("non-finite number"));
    }
    if n.starts_with('.') {
        n.insert(0, '0')
    }
    if n.starts_with("+.") || n.starts_with("-.") {
        n.insert(1, '0')
    }
    if n.ends_with('.') {
        n.push('0')
    }
    crate::limits::check_number(&n)?;
    if n.starts_with("0o") || n.starts_with("0x") || n.starts_with("0b") {
        let c = number(&n).map_err(|_| repr("invalid number"))?;
        n = crate::native::rational(&c)
            .ok_or_else(|| repr("invalid number"))?
            .to_integer()
            .to_string();
    } else {
        let c = number(&n).map_err(|_| repr("invalid number"))?;
        n = c;
    }
    Ok(Json::Number(n.parse().map_err(|_| repr("invalid number"))?))
}
#[cfg(feature = "yaml")]
fn scalar(s: String, style: TScalarStyle, tag: Option<Tag>) -> Result<Json> {
    let explicit = tag.map(|t| format!("{}{}", t.handle, t.suffix));
    let typ = explicit.as_deref().unwrap_or("");
    if !typ.is_empty()
        && !matches!(
            typ,
            "tag:yaml.org,2002:str"
                | "tag:yaml.org,2002:null"
                | "tag:yaml.org,2002:bool"
                | "tag:yaml.org,2002:int"
                | "tag:yaml.org,2002:float"
        )
    {
        return Err(repr("unsupported YAML tag"));
    }
    if typ == "tag:yaml.org,2002:str" || style != TScalarStyle::Plain && typ.is_empty() {
        return Ok(json!(s));
    }
    match s.as_str() {
        "" | "~" | "null" | "Null" | "NULL" => return Ok(Json::Null),
        "true" | "True" | "TRUE" => return Ok(json!(true)),
        "false" | "False" | "FALSE" => return Ok(json!(false)),
        _ => (),
    }
    if s.to_ascii_lowercase().contains(".inf") || s.to_ascii_lowercase().contains(".nan") {
        return Err(repr("non-finite YAML number"));
    }
    static NUM: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let numeric_pattern=NUM.get_or_init(||regex::Regex::new(r"^[+-]?(?:0[xX][0-9a-fA-F_]+|0[oO][0-7_]+|0[bB][01_]+|(?:[0-9][0-9_]*(?:\.[0-9_]*)?|\.[0-9][0-9_]*)(?:[eE][+-]?[0-9][0-9_]*)?)$").unwrap());
    if numeric_pattern.is_match(&s) {
        let mut n = s.replace('_', "").to_ascii_lowercase();
        let sign = if n.starts_with(['+', '-']) {
            n.remove(0).to_string()
        } else {
            String::new()
        };
        if !n.starts_with("0x") && !n.starts_with("0o") && !n.starts_with("0b") {
            let zeroes = n.bytes().take_while(|c| *c == b'0').count();
            if zeroes > 0 && n.as_bytes().get(zeroes).is_some_and(u8::is_ascii_digit) {
                n.drain(..zeroes);
            }
        }
        return numeric(&format!("{sign}{n}"));
    }
    if !typ.is_empty() {
        return Err(repr("invalid YAML scalar tag"));
    }
    Ok(json!(s))
}
#[cfg(feature = "yaml")]
pub fn yaml(text: &str) -> Result<Json> {
    struct Reader<'a> {
        p: Parser<std::str::Chars<'a>>,
        anchors: BTreeMap<usize, (Json, usize)>,
        visits: usize,
    }
    impl Reader<'_> {
        fn next(&mut self) -> Result<Event> {
            self.p
                .next_token()
                .map(|(e, _)| e)
                .map_err(|_| repr("invalid YAML"))
        }
        fn value(&mut self, e: Event, d: usize) -> Result<(Json, usize)> {
            self.visits += 1;
            if d > crate::limits::current().nesting || self.visits > crate::limits::current().visits
            {
                return Err(fail("KIVO_RESOURCE", "convert", "YAML expansion limit"));
            }
            let (v, anchor, n) = match e {
                Event::Scalar(s, style, a, tag) => (scalar(s, style, tag)?, a, 1),
                Event::Alias(a) => {
                    let (v, n) = self
                        .anchors
                        .get(&a)
                        .cloned()
                        .ok_or_else(|| repr("cyclic or missing YAML alias"))?;
                    self.visits = self.visits.saturating_add(n);
                    if self.visits > crate::limits::current().visits {
                        return Err(fail("KIVO_RESOURCE", "convert", "YAML alias limit"));
                    }
                    return Ok((v, n));
                }
                Event::SequenceStart(a, tag) => {
                    if tag.is_some() {
                        return Err(repr("unsupported YAML tag"));
                    }
                    let mut out = vec![];
                    let mut count = 1;
                    loop {
                        let e = self.next()?;
                        if e == Event::SequenceEnd {
                            break;
                        }
                        let (v, n) = self.value(e, d + 1)?;
                        out.push(v);
                        count += n;
                    }
                    (Json::Array(out), a, count)
                }
                Event::MappingStart(a, tag) => {
                    if tag.is_some() {
                        return Err(repr("unsupported YAML tag"));
                    }
                    let mut out = Map::new();
                    let mut count = 1;
                    loop {
                        let e = self.next()?;
                        if e == Event::MappingEnd {
                            break;
                        }
                        let (k, _) = self.value(e, d + 1)?;
                        let k = k
                            .as_str()
                            .ok_or_else(|| repr("non-string YAML key"))?
                            .to_owned();
                        let e = self.next()?;
                        let (v, n) = self.value(e, d + 1)?;
                        count += n;
                        if out.insert(k, v).is_some() {
                            return Err(repr("duplicate YAML key"));
                        }
                    }
                    (Json::Object(out), a, count)
                }
                _ => return Err(repr("invalid YAML structure")),
            };
            if anchor != 0 {
                self.anchors.insert(anchor, (v.clone(), n));
            }
            Ok((v, n))
        }
    }
    let mut r = Reader {
        p: Parser::new(text.chars()),
        anchors: BTreeMap::new(),
        visits: 0,
    };
    if r.next()? != Event::StreamStart || r.next()? != Event::DocumentStart {
        return Err(repr("invalid YAML document"));
    }
    let e = r.next()?;
    let (v, _) = r.value(e, 0)?;
    if r.next()? != Event::DocumentEnd || r.next()? != Event::StreamEnd {
        return Err(repr("multiple YAML documents"));
    }
    Ok(v)
}
#[cfg(feature = "toml")]
pub fn toml(text: &str) -> Result<Json> {
    use toml_edit::{Item, Value as T};
    fn scalar(v: &T, d: usize) -> Result<Json> {
        if d > crate::limits::current().nesting {
            return Err(fail("KIVO_RESOURCE", "convert", "TOML depth"));
        }
        Ok(match v {
            T::String(s) => json!(s.value()),
            T::Integer(n) => json!(n.value()),
            T::Float(n) => numeric(&n.display_repr())?,
            T::Boolean(b) => json!(b.value()),
            T::Datetime(_) => return Err(repr("TOML date has no native mapping")),
            T::Array(a) => Json::Array(a.iter().map(|x| scalar(x, d + 1)).collect::<Result<_>>()?),
            T::InlineTable(m) => {
                let mut o = Map::new();
                for (k, v) in m.iter() {
                    o.insert(k.into(), scalar(v, d + 1)?);
                }
                Json::Object(o)
            }
        })
    }
    fn table(t: &toml_edit::Table, d: usize) -> Result<Json> {
        if d > crate::limits::current().nesting {
            return Err(fail("KIVO_RESOURCE", "convert", "TOML depth"));
        }
        let mut o = Map::new();
        for (k, v) in t.iter() {
            let x = match v {
                Item::Value(v) => scalar(v, d + 1)?,
                Item::Table(t) => table(t, d + 1)?,
                Item::ArrayOfTables(a) => {
                    Json::Array(a.iter().map(|t| table(t, d + 1)).collect::<Result<_>>()?)
                }
                Item::None => continue,
            };
            o.insert(k.into(), x);
        }
        Ok(Json::Object(o))
    }
    let doc: toml_edit::DocumentMut = text.parse().map_err(|_| repr("invalid TOML"))?;
    table(doc.as_table(), 0)
}
