use num_bigint::BigInt;
use num_rational::BigRational;
use num_traits::{One, Zero};
use serde::{Deserialize, Serialize};
use serde_json::{Value as Json, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt,
};

pub const MAX_SOURCE: usize = 1 << 20;

#[derive(Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Name {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub namespace: String,
    pub local: String,
}
impl Name {
    pub fn local(s: impl Into<String>) -> Self {
        Self {
            namespace: String::new(),
            local: s.into(),
        }
    }
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Kind {
    Object(BTreeMap<Name, Value>),
    Array(Vec<(Option<Name>, Value)>),
    String(String),
    Number(String),
    Boolean(bool),
    Null,
}
#[derive(Clone, Debug)]
pub struct Value {
    pub kind: Kind,
    pub attributes: BTreeMap<Name, Value>,
    pub(crate) namespaces: BTreeMap<String, String>,
}
impl PartialEq for Value {
    fn eq(&self, other: &Self) -> bool {
        self.kind == other.kind && self.attributes == other.attributes
    }
}
impl Eq for Value {}
impl Value {
    pub fn new(kind: Kind) -> Self {
        Self {
            kind,
            attributes: BTreeMap::new(),
            namespaces: BTreeMap::new(),
        }
    }
    pub fn object() -> Self {
        Self::new(Kind::Object(BTreeMap::new()))
    }
    pub fn string(s: impl Into<String>) -> Self {
        Self::new(Kind::String(s.into()))
    }
    pub fn get(&self, key: &str) -> Option<&Value> {
        match &self.kind {
            Kind::Object(m) => m.get(&Name::local(key)),
            _ => None,
        }
    }
    pub fn text(&self) -> Option<&str> {
        match &self.kind {
            Kind::String(s) | Kind::Number(s) => Some(s),
            _ => None,
        }
    }
    pub fn envelope(&self) -> Json {
        fn collect(v: &Value, ns: &mut BTreeSet<String>) {
            for (n, x) in &v.attributes {
                if !n.namespace.is_empty() {
                    ns.insert(n.namespace.clone());
                }
                collect(x, ns);
            }
            match &v.kind {
                Kind::Object(m) => {
                    for (n, x) in m {
                        if !n.namespace.is_empty() {
                            ns.insert(n.namespace.clone());
                        }
                        collect(x, ns);
                    }
                }
                Kind::Array(a) => {
                    for (n, x) in a {
                        if let Some(n) = n {
                            if !n.namespace.is_empty() {
                                ns.insert(n.namespace.clone());
                            }
                        }
                        collect(x, ns);
                    }
                }
                _ => (),
            }
        }
        fn name(n: &Name, ns: &BTreeMap<String, String>) -> Json {
            let mut j = json!({"local":n.local});
            if let Some(p) = ns.get(&n.namespace) {
                j["namespace"] = json!(p);
            }
            j
        }
        fn node(v: &Value, ns: &BTreeMap<String, String>) -> Json {
            let (kind, val) = match &v.kind {
                Kind::Object(m) => (
                    "object",
                    json!(
                        m.iter()
                            .map(|(n, x)| json!({"@name":name(n,ns),"@value":node(x,ns)}))
                            .collect::<Vec<_>>()
                    ),
                ),
                Kind::Array(a) => (
                    "array",
                    json!(
                        a.iter()
                            .map(|(n, x)| match n {
                                Some(n) => json!({"@name":name(n,ns),"@value":node(x,ns)}),
                                None => node(x, ns),
                            })
                            .collect::<Vec<_>>()
                    ),
                ),
                Kind::String(s) => ("string", json!(s)),
                Kind::Number(s) => ("number", json!(s)),
                Kind::Boolean(b) => ("boolean", json!(b)),
                Kind::Null => ("null", Json::Null),
            };
            let mut j = json!({"@type":kind});
            if kind != "null" {
                j["@value"] = val;
            }
            if !v.attributes.is_empty() {
                j["@attributes"] = json!(
                    v.attributes
                        .iter()
                        .map(|(n, x)| json!({"@name":name(n,ns),"@value":node(x,ns)}))
                        .collect::<Vec<_>>()
                );
            }
            j
        }
        let mut set = BTreeSet::new();
        collect(self, &mut set);
        let ns: BTreeMap<_, _> = set
            .into_iter()
            .enumerate()
            .map(|(i, u)| (u, format!("ns{}", i + 1)))
            .collect();
        let reverse: BTreeMap<_, _> = ns.iter().map(|(u, p)| (p.clone(), u.clone())).collect();
        json!({"@namespaces":reverse,"@value":node(self,&ns)})
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Diagnostic {
    pub code: String,
    pub phase: String,
    pub path: Vec<Json>,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub span: Option<Span>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub constraint: Option<String>,
    #[serde(rename = "sourceFormat", skip_serializing_if = "Option::is_none")]
    pub source_format: Option<String>,
    #[serde(rename = "targetFormat", skip_serializing_if = "Option::is_none")]
    pub target_format: Option<String>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Span {
    pub start: usize,
    pub end: usize,
}
#[derive(Clone, Debug)]
pub struct Error(pub Vec<Diagnostic>);
impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Some(d) = self.0.first() {
            write!(f, "{}: {}", d.code, d.message)
        } else {
            f.write_str("Kivo error")
        }
    }
}
impl std::error::Error for Error {}
pub type Result<T> = std::result::Result<T, Error>;
pub fn fail(code: &str, phase: &str, msg: &str) -> Error {
    Error(vec![Diagnostic {
        code: code.into(),
        phase: phase.into(),
        path: vec![],
        message: msg.into(),
        source: None,
        span: None,
        constraint: None,
        source_format: None,
        target_format: None,
    }])
}
pub fn at(code: &str, phase: &str, msg: &str, start: usize, end: usize) -> Error {
    let mut e = fail(code, phase, msg);
    e.0[0].source = Some("<input>".into());
    e.0[0].span = Some(Span { start, end });
    e
}
pub fn rational(s: &str) -> Option<BigRational> {
    use num_bigint_rational::BigInt;
    let neg = s.starts_with('-');
    let s = s.trim_start_matches(['-', '+']);
    let (n, d) = if let Some(h) = s.strip_prefix("0x") {
        (BigInt::parse_bytes(h.as_bytes(), 16)?, BigInt::one())
    } else {
        let (m, e) = s.split_once('e').unwrap_or((s, "0"));
        let exp: i32 = e.parse().ok()?;
        if exp.unsigned_abs() > 20000 {
            return None;
        }
        let (a, b) = m.split_once('.').unwrap_or((m, ""));
        let n = BigInt::parse_bytes(format!("{a}{b}").as_bytes(), 10)?;
        let p = exp - b.len() as i32;
        if p >= 0 {
            (n * BigInt::from(10u8).pow(p as u32), BigInt::one())
        } else {
            (n, BigInt::from(10u8).pow((-p) as u32))
        }
    };
    Some(BigRational::new(if neg { -n } else { n }, d))
}
pub(crate) fn canonical_integer(raw: &str) -> bool {
    let digits = raw.strip_prefix('-').unwrap_or(raw);
    !digits.is_empty()
        && digits.len() <= 4096
        && digits.bytes().all(|b| b.is_ascii_digit())
        && (digits.as_bytes()[0] != b'0' || raw == "0")
}

pub fn number(raw: &str) -> Result<String> {
    if canonical_integer(raw) {
        return Ok(raw.to_owned());
    }
    use regex::Regex;
    use std::sync::OnceLock;
    static RE: OnceLock<Regex> = OnceLock::new();
    let re=RE.get_or_init(||Regex::new(r"^[+-]?(?:0[xX][0-9a-fA-F](?:_?[0-9a-fA-F])*|0[bB][01](?:_?[01])*|0[oO][0-7](?:_?[0-7])*|(?:0|[1-9](?:_?[0-9])*)(?:\.[0-9](?:_?[0-9])*)?(?:[eE][+-]?[0-9](?:_?[0-9])*)?)$").unwrap());
    if !re.is_match(raw) {
        return Err(fail("KIVO_SYNTAX", "lex", "invalid numeric literal"));
    }
    let s = raw.replace('_', "").to_ascii_lowercase();
    let neg = s.starts_with('-');
    let u = s.trim_start_matches(['+', '-']);
    let radix = if u.starts_with("0x") {
        16
    } else if u.starts_with("0b") {
        2
    } else if u.starts_with("0o") {
        8
    } else {
        10
    };
    let (mut digits, mut power) = if radix != 10 {
        if u.len() - 2 > 4096 {
            return Err(fail("KIVO_RESOURCE", "lex", "digit limit"));
        }
        (
            BigInt::parse_bytes(&u.as_bytes()[2..], radix)
                .unwrap()
                .to_str_radix(10),
            0i32,
        )
    } else {
        let has_exp = u.contains('e');
        let (m, e) = u.split_once('e').unwrap_or((u, "0"));
        let exp: i32 = e
            .parse()
            .map_err(|_| fail("KIVO_RESOURCE", "lex", "exponent limit"))?;
        let (a, b) = m.split_once('.').unwrap_or((m, ""));
        if exp.unsigned_abs() > 10000
            || a.len()
                + b.len()
                + if has_exp {
                    e.trim_start_matches(['+', '-']).len()
                } else {
                    0
                }
                > 4096
        {
            return Err(fail("KIVO_RESOURCE", "lex", "numeric limit"));
        }
        (format!("{a}{b}"), exp - b.len() as i32)
    };
    digits = digits.trim_start_matches('0').into();
    if digits.is_empty() {
        return Ok("0".into());
    }
    let trimmed = digits.trim_end_matches('0').to_owned();
    power += (digits.len() - trimmed.len()) as i32;
    digits = trimmed;
    let count = |p: i32| -> usize {
        if p >= 0 {
            digits.len() + p as usize
        } else if digits.len() as i32 + p > 0 {
            digits.len()
        } else {
            (1 - p) as usize
        }
    };
    let plain = |p: i32| -> String {
        if p >= 0 {
            format!("{}{}", digits, "0".repeat(p as usize))
        } else {
            let split = digits.len() as i32 + p;
            if split > 0 {
                format!(
                    "{}.{}",
                    &digits[..split as usize],
                    &digits[split as usize..]
                )
            } else {
                format!("0.{}{}", "0".repeat((-split) as usize), digits)
            }
        }
    };
    let sign = if neg { "-" } else { "" };
    if count(power) <= 4096 {
        return Ok(format!("{sign}{}", plain(power)));
    }
    let mut best: Option<(usize, i32, i32)> = None;
    for (lo, hi) in [
        (-10000, -10000),
        (-9999, -1000),
        (-999, -100),
        (-99, -10),
        (-9, -1),
        (0, 0),
        (1, 9),
        (10, 99),
        (100, 999),
        (1000, 9999),
        (10000, 10000),
    ] {
        for e in [
            power.clamp(lo, hi),
            (power + digits.len() as i32 - 1).clamp(lo, hi),
            0.clamp(lo, hi),
        ] {
            let c = count(power - e) + e.abs().to_string().len();
            let candidate = (c, e.abs(), e);
            if c <= 4096 && best.is_none_or(|b| candidate < b) {
                best = Some(candidate)
            }
        }
    }
    if let Some((_, _, e)) = best {
        return Ok(format!("{sign}{}e{e}", plain(power - e)));
    }
    if power >= 0 {
        let n = BigInt::parse_bytes(digits.as_bytes(), 10).unwrap()
            * BigInt::from(10u8).pow(power as u32);
        let h = n.to_str_radix(16);
        if h.len() <= 4096 {
            return Ok(format!("{sign}0x{h}"));
        }
    }
    Err(fail(
        "KIVO_RESOURCE",
        "lex",
        "number outside canonical profile",
    ))
}

pub fn is_integer(s: &str) -> bool {
    rational(s).is_some_and(|r| r.denom().is_one() || r.is_zero())
}

/// Parse a numeric literal into its exact canonical representation.
pub fn parse_number(raw: &str) -> Result<Value> {
    Ok(Value::new(Kind::Number(number(raw)?)))
}

/// Check invariants on a value constructed through the public API.
pub fn validate_value(v: &Value) -> Result<()> {
    fn name(n: &Name) -> Result<()> {
        if !n.namespace.is_empty() && !crate::resolve::valid_uri(&n.namespace) {
            return Err(fail("KIVO_NAMESPACE", "validate", "invalid namespace URI"));
        }
        Ok(())
    }
    fn walk(v: &Value, depth: usize, nodes: &mut usize, limits: &crate::Limits) -> Result<()> {
        *nodes += 1;
        if depth > limits.nesting || *nodes > limits.visits {
            return Err(fail("KIVO_RESOURCE", "validate", "native value limit"));
        }
        for (n, x) in &v.attributes {
            name(n)?;
            walk(x, depth + 1, nodes, limits)?
        }
        match &v.kind {
            Kind::Number(s) if !canonical_integer(s) && number(s).ok().as_ref() != Some(s) => {
                return Err(fail(
                    "KIVO_REPRESENTATION",
                    "validate",
                    "number must be canonical",
                ));
            }
            Kind::Object(m) => {
                for (n, x) in m {
                    name(n)?;
                    walk(x, depth + 1, nodes, limits)?
                }
            }
            Kind::Array(a) => {
                for (n, x) in a {
                    if let Some(n) = n {
                        name(n)?
                    }
                    walk(x, depth + 1, nodes, limits)?
                }
            }
            _ => (),
        }
        Ok(())
    }
    walk(v, 0, &mut 0, &crate::limits::current())
}

#[cfg(test)]
mod integer_tests {
    use super::*;

    #[test]
    fn canonical_integer_fast_path_preserves_number_rules() {
        for s in ["0", "1", "-1", "8000", "-12345678901234567890"] {
            assert!(canonical_integer(s));
            assert_eq!(number(s).unwrap(), s);
            validate_value(&Value::new(Kind::Number(s.into()))).unwrap();
        }
        for (raw, expected) in [
            ("-0", "0"),
            ("+12", "12"),
            ("1_000", "1000"),
            ("0xff", "255"),
        ] {
            assert!(!canonical_integer(raw));
            assert_eq!(number(raw).unwrap(), expected);
            assert!(validate_value(&Value::new(Kind::Number(raw.into()))).is_err());
        }
        for raw in ["", "00", "-01", "12x", "--1"] {
            assert!(!canonical_integer(raw));
            assert!(number(raw).is_err());
        }
        let max = "1".repeat(4096);
        assert!(canonical_integer(&max));
        assert_eq!(number(&max).unwrap(), max);
        assert!(!canonical_integer(&"1".repeat(4097)));
    }
}
