use crate::{
    native::{fail, is_integer, rational, Diagnostic, Error, Kind, Name, Result, Value},
    resolve::{Association, Document},
    unicode18,
};
use regex::Regex;
use serde_json::{json, Value as Json};
use std::collections::{BTreeSet, HashMap};

fn schema_error() -> Error {
    fail("KIVO_SCHEMA", "schema", "invalid schema")
}
fn bool_prop(v: &Value, k: &str, default: bool) -> bool {
    match v.get(k).map(|x| &x.kind) {
        Some(Kind::Boolean(b)) => *b,
        _ => default,
    }
}
fn types(v: &Value) -> Option<Vec<String>> {
    match &v.kind {
        Kind::String(s) => Some(vec![s.clone()]),
        Kind::Array(a) => a
            .iter()
            .map(|(n, x)| match (&x.kind, n) {
                (Kind::String(s), None) => Some(s.clone()),
                _ => None,
            })
            .collect(),
        _ => None,
    }
}
fn matches_type(t: &str, v: &Value) -> bool {
    match (&v.kind, t) {
        (Kind::Number(_), "number") => true,
        (Kind::Number(s), "integer") => is_integer(s),
        (Kind::Number(s), "decimal") => !is_integer(s),
        (Kind::Object(_), "object")
        | (Kind::Array(_), "array")
        | (Kind::String(_), "string")
        | (Kind::Boolean(_), "boolean")
        | (Kind::Null, "null") => true,
        _ => false,
    }
}
fn dependency(s: &str, schema: &Value) -> Result<Name> {
    if let Some((p, l)) = s.split_once(':') {
        let u = schema.namespaces.get(p).ok_or_else(schema_error)?;
        let mut chars = p.chars();
        if !chars.next().is_some_and(unicode18::start) || !chars.all(unicode18::continue_) {
            return Err(schema_error());
        }
        Ok(Name {
            namespace: u.clone(),
            local: l.into(),
        })
    } else {
        Ok(Name::local(s))
    }
}
// Translate the portable expression subset into the linear-time regex engine.
pub struct PortablePattern {
    fast: Option<Regex>,
    hir: Option<regex_syntax::hir::Hir>,
}
impl PortablePattern {
    fn compile(s: &str) -> Result<Self> {
        match Regex::new(s) {
            Ok(r) => Ok(Self {
                fast: Some(r),
                hir: None,
            }),
            Err(_) => Ok(Self {
                fast: None,
                hir: Some(
                    regex_syntax::Parser::new()
                        .parse(s)
                        .map_err(|_| schema_error())?,
                ),
            }),
        }
    }
    fn is_match(&self, text: &str) -> bool {
        if let Some(r) = &self.fast {
            return r.is_match(text);
        }
        use regex_syntax::hir::{Class, Hir, HirKind, Look};
        type Positions = BTreeSet<usize>;
        fn ends(
            h: &Hir,
            pos: usize,
            text: &str,
            memo: &mut HashMap<(usize, usize), Positions>,
        ) -> Positions {
            let key = (h as *const Hir as usize, pos);
            if let Some(v) = memo.get(&key) {
                return v.clone();
            }
            let mut out = Positions::new();
            match h.kind() {
                HirKind::Empty => {
                    out.insert(pos);
                }
                HirKind::Literal(l) => {
                    if text.as_bytes()[pos..].starts_with(&l.0) {
                        out.insert(pos + l.0.len());
                    }
                }
                HirKind::Class(Class::Unicode(c)) => {
                    if let Some(ch) = text[pos..].chars().next() {
                        if c.iter().any(|r| r.start() <= ch && ch <= r.end()) {
                            out.insert(pos + ch.len_utf8());
                        }
                    }
                }
                HirKind::Class(Class::Bytes(c)) => {
                    if let Some(&b) = text.as_bytes().get(pos) {
                        if b.is_ascii() && c.iter().any(|r| r.start() <= b && b <= r.end()) {
                            out.insert(pos + 1);
                        }
                    }
                }
                HirKind::Look(l) => {
                    if (*l == Look::Start && pos == 0) || (*l == Look::End && pos == text.len()) {
                        out.insert(pos);
                    }
                }
                HirKind::Capture(c) => {
                    out = ends(&c.sub, pos, text, memo);
                }
                HirKind::Alternation(a) => {
                    for sub in a {
                        out.extend(ends(sub, pos, text, memo));
                    }
                }
                HirKind::Concat(a) => {
                    out.insert(pos);
                    for sub in a {
                        out = out.iter().flat_map(|&p| ends(sub, p, text, memo)).collect();
                        if out.is_empty() {
                            break;
                        }
                    }
                }
                HirKind::Repetition(r) => {
                    out.insert(pos);
                    let mut n = 0;
                    while n < r.min && !out.is_empty() {
                        let next: Positions = out
                            .iter()
                            .flat_map(|&p| ends(&r.sub, p, text, memo))
                            .collect();
                        n += 1;
                        if next == out {
                            break;
                        }
                        out = next;
                    }
                    let mut frontier = out.clone();
                    while n < r.max.unwrap_or(u32::MAX) && !frontier.is_empty() {
                        let next: Positions = frontier
                            .iter()
                            .flat_map(|&p| ends(&r.sub, p, text, memo))
                            .filter(|p| !out.contains(p))
                            .collect();
                        out.extend(next.iter().copied());
                        frontier = next;
                        n += 1;
                    }
                }
            }
            memo.insert(key, out.clone());
            out
        }
        let h = self.hir.as_ref().unwrap();
        let mut memo = HashMap::new();
        text.char_indices()
            .map(|(p, _)| p)
            .chain(std::iter::once(text.len()))
            .any(|p| !ends(h, p, text, &mut memo).is_empty())
    }
}
pub fn pattern(s: &str) -> Result<PortablePattern> {
    if s.chars().count() > crate::limits::current().pattern_length {
        return Err(fail("KIVO_RESOURCE", "schema", "pattern size"));
    }
    if s.is_empty() {
        return PortablePattern::compile("");
    }
    struct P {
        c: Vec<char>,
        i: usize,
        depth: usize,
        exceeded: bool,
    }
    impl P {
        fn peek(&self) -> char {
            self.c.get(self.i).copied().unwrap_or('\0')
        }
        fn take(&mut self) -> char {
            let c = self.peek();
            if self.i < self.c.len() {
                self.i += 1
            }
            c
        }
        fn lit(&mut self) -> Option<char> {
            let c = self.take();
            if c == '\0' {
                return None;
            }
            if c == '\\' {
                let n = self.take();
                if !"\\.[](){}?*+|^$-".contains(n) {
                    return None;
                }
                Some(n)
            } else {
                Some(c)
            }
        }
        fn expr(&mut self) -> Option<String> {
            let mut out = String::new();
            loop {
                let mut count = 0;
                while !matches!(self.peek(), '\0' | '|' | ')') {
                    let c = self.peek();
                    let mut anchor = false;
                    let mut atom = match c {
                        '(' => {
                            self.take();
                            self.depth += 1;
                            if self.depth > crate::limits::current().nesting {
                                self.exceeded = true;
                                return None;
                            }
                            let x = self.expr()?;
                            self.depth -= 1;
                            if self.take() != ')' {
                                return None;
                            }
                            format!("(?:{x})")
                        }
                        '[' => {
                            self.take();
                            let neg = self.peek() == '^';
                            if neg {
                                self.take();
                            }
                            let mut cls = if neg { "[^".to_owned() } else { "[".to_owned() };
                            let mut n = 0;
                            while !matches!(self.peek(), ']' | '\0') {
                                if self.peek() == '-' {
                                    return None;
                                }
                                let a = self.lit()?;
                                cls += &format!("\\x{{{:x}}}", a as u32);
                                n += 1;
                                if self.peek() == '-' {
                                    self.take();
                                    let b = self.lit()?;
                                    if b < a || b == ']' {
                                        return None;
                                    }
                                    cls += &format!("-\\x{{{:x}}}", b as u32)
                                }
                            }
                            if n == 0 || self.take() != ']' {
                                return None;
                            }
                            cls.push(']');
                            cls
                        }
                        '.' => {
                            self.take();
                            "[^\\n]".into()
                        }
                        '^' | '$' => {
                            self.take();
                            anchor = true;
                            if c == '^' {
                                "\\A".into()
                            } else {
                                "\\z".into()
                            }
                        }
                        _ => {
                            if "\\.[](){}?*+|^$-".contains(c) && c != '\\' {
                                return None;
                            }
                            let x = self.lit()?;
                            format!("\\x{{{:x}}}", x as u32)
                        }
                    };
                    if matches!(self.peek(), '?' | '*' | '+' | '{') {
                        if anchor {
                            return None;
                        }
                        let q = self.take();
                        if q != '{' {
                            atom.push(q)
                        } else {
                            let digits = |p: &mut P| -> Option<u32> {
                                let mut n = 0;
                                let mut any = false;
                                while p.peek().is_ascii_digit() {
                                    any = true;
                                    n = n * 10 + p.take().to_digit(10)?;
                                    if n as usize > crate::limits::current().pattern_repetition {
                                        p.exceeded = true;
                                        return None;
                                    }
                                }
                                any.then_some(n)
                            };
                            let a = digits(self)?;
                            let mut q = format!("{{{a}");
                            if self.peek() == ',' {
                                self.take();
                                q.push(',');
                                if self.peek() != '}' {
                                    let b = digits(self)?;
                                    if b < a {
                                        return None;
                                    }
                                    q += &b.to_string()
                                }
                            }
                            if self.take() != '}' {
                                return None;
                            }
                            q.push('}');
                            atom += &q;
                        }
                    }
                    out += &atom;
                    count += 1;
                }
                if count == 0 {
                    return None;
                }
                if self.peek() != '|' {
                    return Some(out);
                }
                self.take();
                out.push('|');
            }
        }
    }
    let mut p = P {
        c: s.chars().collect(),
        i: 0,
        depth: 0,
        exceeded: false,
    };
    let parsed = p.expr().filter(|_| p.i == p.c.len());
    if p.exceeded {
        return Err(fail("KIVO_RESOURCE", "schema", "pattern limit"));
    }
    let translated = parsed.ok_or_else(schema_error)?;
    PortablePattern::compile(&translated)
}
fn type_set() -> BTreeSet<&'static str> {
    [
        "object", "array", "string", "number", "integer", "decimal", "boolean", "null",
    ]
    .into_iter()
    .collect()
}
fn applies(k: &str) -> Option<&'static [&'static str]> {
    Some(match k {
        "properties" | "additionalProperties" | "dependentRequired" => &["object"],
        "minimum" | "maximum" | "exclusiveMinimum" | "exclusiveMaximum" => &["number"],
        "minLength" | "maxLength" | "pattern" => &["string"],
        "minItems"
        | "maxItems"
        | "uniqueItems"
        | "items"
        | "elementNames"
        | "additionalElementNames" => &["array"],
        "type" | "attributes" | "additionalAttributes" | "required" | "enum" | "default" => &[],
        _ => return None,
    })
}
fn numeric(v: &Value) -> Option<num_rational::BigRational> {
    if let Kind::Number(s) = &v.kind {
        rational(s)
    } else {
        None
    }
}
fn check(s: &Value, child: bool, depth: usize, budget: &mut usize) -> Result<()> {
    if depth > crate::limits::current().nesting {
        return Err(fail("KIVO_RESOURCE", "schema", "schema depth"));
    }
    let Kind::Object(m) = &s.kind else {
        return Err(schema_error());
    };
    let ts = if let Some(v) = s.get("type") {
        let ts = types(v)
            .filter(|x| !x.is_empty())
            .ok_or_else(schema_error)?;
        let mut seen = BTreeSet::new();
        for t in &ts {
            if !type_set().contains(t.as_str()) || !seen.insert(t) {
                return Err(schema_error());
            }
        }
        ts
    } else {
        vec![]
    };
    for (n, v) in m {
        if !n.namespace.is_empty() {
            return Err(schema_error());
        }
        let k = n.local.as_str();
        let ks = applies(k).ok_or_else(schema_error)?;
        if !ts.is_empty()
            && !ks.is_empty()
            && !ts.iter().any(|t| {
                ks.iter().any(|a| {
                    *a == t || *a == "number" && matches!(t.as_str(), "integer" | "decimal")
                })
            })
        {
            return Err(schema_error());
        }
        match k {
            "type" | "default" => (),
            "required" => {
                if !child || !matches!(v.kind, Kind::Boolean(_)) {
                    return Err(schema_error());
                }
            }
            "additionalProperties"
            | "additionalAttributes"
            | "additionalElementNames"
            | "uniqueItems" => {
                if !matches!(v.kind, Kind::Boolean(_)) {
                    return Err(schema_error());
                }
            }
            "minimum" | "maximum" | "exclusiveMinimum" | "exclusiveMaximum" => {
                if numeric(v).is_none() {
                    return Err(schema_error());
                }
            }
            "minLength" | "maxLength" | "minItems" | "maxItems" => {
                let Kind::Number(n) = &v.kind else {
                    return Err(schema_error());
                };
                if !is_integer(n)
                    || numeric(v)
                        .is_none_or(|x| x < num_rational::BigRational::from_integer(0.into()))
                {
                    return Err(schema_error());
                }
            }
            "pattern" => {
                let Kind::String(p) = &v.kind else {
                    return Err(schema_error());
                };
                pattern(p)?;
            }
            "properties" | "attributes" | "elementNames" => {
                let Kind::Object(m) = &v.kind else {
                    return Err(schema_error());
                };
                for x in m.values() {
                    check(x, k != "elementNames", depth + 1, budget)?
                }
            }
            "items" => check(v, false, depth + 1, budget)?,
            "enum" => {
                let Kind::Array(a) = &v.kind else {
                    return Err(schema_error());
                };
                if a.is_empty() {
                    return Err(schema_error());
                }
                for (i, (n, x)) in a.iter().enumerate() {
                    if n.is_some() || a[..i].iter().any(|(_, y)| x == y) {
                        return Err(schema_error());
                    }
                }
            }
            "dependentRequired" => {
                let Kind::Object(m) = &v.kind else {
                    return Err(schema_error());
                };
                for x in m.values() {
                    let Kind::Array(a) = &x.kind else {
                        return Err(schema_error());
                    };
                    let mut seen = BTreeSet::new();
                    for (_, z) in a {
                        let Kind::String(t) = &z.kind else {
                            return Err(schema_error());
                        };
                        if !seen.insert(dependency(t, s)?) {
                            return Err(schema_error());
                        }
                    }
                }
            }
            _ => return Err(schema_error()),
        }
    }
    for (a, b) in [
        ("minLength", "maxLength"),
        ("minItems", "maxItems"),
        ("minimum", "maximum"),
        ("exclusiveMinimum", "maximum"),
        ("minimum", "exclusiveMaximum"),
        ("exclusiveMinimum", "exclusiveMaximum"),
    ] {
        if let (Some(x), Some(y)) = (s.get(a), s.get(b)) {
            let (x, y) = (
                numeric(x).ok_or_else(schema_error)?,
                numeric(y).ok_or_else(schema_error)?,
            );
            if x > y || x == y && (a.starts_with("exclusive") || b.starts_with("exclusive")) {
                return Err(schema_error());
            }
        }
    }
    if let Some(d) = s.get("default") {
        let mut ds = vec![];
        validate_value(d, s, &[], budget, &mut ds)?;
        if !ds.is_empty() {
            return Err(schema_error());
        }
    }
    Ok(())
}
fn path(p: &[Json], kind: &str, n: &Name) -> Vec<Json> {
    let mut p = p.to_vec();
    p.push(json!({"kind":kind,"name":n}));
    p
}
fn violation(ds: &mut Vec<Diagnostic>, p: &[Json], k: &str) {
    ds.push(Diagnostic {
        code: "KIVO_VALIDATION".into(),
        phase: "validate".into(),
        path: p.to_vec(),
        message: format!("constraint failed: {k}"),
        source: None,
        span: None,
        constraint: Some(k.into()),
        source_format: None,
        target_format: None,
    })
}
fn validate_value(
    v: &Value,
    s: &Value,
    p: &[Json],
    budget: &mut usize,
    ds: &mut Vec<Diagnostic>,
) -> Result<()> {
    if let Some(t) = s.get("type") {
        if !types(t)
            .unwrap_or_default()
            .iter()
            .any(|t| matches_type(t, v))
        {
            violation(ds, p, "type")
        }
    }
    if let Some(e) = s.get("enum") {
        if let Kind::Array(a) = &e.kind {
            if !a.iter().any(|(_, x)| x == v) {
                violation(ds, p, "enum")
            }
        }
    }
    for k in ["minimum", "maximum", "exclusiveMinimum", "exclusiveMaximum"] {
        if let (Some(a), Some(b)) = (numeric(v), s.get(k).and_then(numeric)) {
            let bad = match k {
                "minimum" => a < b,
                "maximum" => a > b,
                "exclusiveMinimum" => a <= b,
                _ => a >= b,
            };
            if bad {
                violation(ds, p, k)
            }
        }
    }
    for k in ["minLength", "maxLength", "minItems", "maxItems"] {
        if let Some(b) = s.get(k).and_then(numeric) {
            let n = match &v.kind {
                Kind::String(t) if k.ends_with("Length") => Some(t.chars().count()),
                Kind::Array(a) if k.ends_with("Items") => Some(a.len()),
                _ => None,
            };
            if let Some(n) = n {
                let n = num_rational::BigRational::from_integer(n.into());
                if k.starts_with("min") && n < b || k.starts_with("max") && n > b {
                    violation(ds, p, k)
                }
            }
        }
    }
    if let (Some(pat), Kind::String(t)) = (s.get("pattern"), &v.kind) {
        if let Kind::String(re) = &pat.kind {
            *budget = budget
                .saturating_add((re.chars().count() + 1).saturating_mul(t.chars().count() + 1));
            if *budget > crate::limits::current().pattern_work {
                return Err(fail("KIVO_RESOURCE", "validate", "pattern budget"));
            }
            if !pattern(re)?.is_match(t) {
                violation(ds, p, "pattern")
            }
        }
    }
    if let Kind::Array(a) = &v.kind {
        if bool_prop(s, "uniqueItems", false) {
            for (i, x) in a.iter().enumerate() {
                if a[..i].contains(x) {
                    violation(ds, p, "uniqueItems");
                    break;
                }
            }
        }
        for (i, (n, x)) in a.iter().enumerate() {
            let mut q = p.to_vec();
            q.push(json!({"kind":"index","index":i}));
            if let Some(items) = s.get("items") {
                validate_value(x, items, &q, budget, ds)?
            }
            if let Some(n) = n {
                let names = s.get("elementNames").and_then(|v| match &v.kind {
                    Kind::Object(m) => m.get(n),
                    _ => None,
                });
                if let Some(sub) = names {
                    validate_value(x, sub, &q, budget, ds)?
                } else if !bool_prop(s, "additionalElementNames", true) {
                    violation(ds, &q, "additionalElementNames")
                }
            }
        }
    }
    for (key, kind, additional, actual) in [
        (
            "properties",
            "property",
            "additionalProperties",
            match &v.kind {
                Kind::Object(m) => Some(m),
                _ => None,
            },
        ),
        (
            "attributes",
            "attribute",
            "additionalAttributes",
            Some(&v.attributes),
        ),
    ] {
        let Some(actual) = actual else { continue };
        let declared = s.get(key).and_then(|v| match &v.kind {
            Kind::Object(m) => Some(m),
            _ => None,
        });
        if let Some(m) = declared {
            for (n, sub) in m {
                let q = path(p, kind, n);
                if let Some(x) = actual.get(n) {
                    validate_value(x, sub, &q, budget, ds)?
                } else if bool_prop(sub, "required", false) {
                    violation(ds, &q, "required")
                }
            }
        }
        if !bool_prop(s, additional, true) {
            for n in actual.keys() {
                if declared.is_none_or(|m| !m.contains_key(n)) {
                    violation(ds, &path(p, kind, n), additional)
                }
            }
        }
    }
    if let (Kind::Object(m), Some(deps)) = (&v.kind, s.get("dependentRequired")) {
        if let Kind::Object(d) = &deps.kind {
            for (n, items) in d {
                if m.contains_key(n) {
                    if let Kind::Array(a) = &items.kind {
                        for (_, x) in a {
                            if let Kind::String(t) = &x.kind {
                                let n = dependency(t, s)?;
                                if !m.contains_key(&n) {
                                    violation(ds, &path(p, "property", &n), "dependentRequired")
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    Ok(())
}
fn sort(ds: &mut [Diagnostic]) {
    fn key(d: &Diagnostic) -> String {
        let mut s = String::new();
        for p in &d.path {
            s += p["kind"].as_str().unwrap_or("");
            if let Some(n) = p.get("name") {
                s += n["namespace"].as_str().unwrap_or("");
                s.push('\0');
                s += n["local"].as_str().unwrap_or("")
            }
            if let Some(i) = p["index"].as_u64() {
                s += &format!("{i:012}")
            }
            s.push('\0');
        }
        s
    }
    ds.sort_by_key(|d| (key(d), d.constraint.clone()));
}
pub fn validate(doc: &Document, associations: &[Association], profile: &str) -> Result<()> {
    crate::with_limits(doc.limits, || validate_inner(doc, associations, profile))
}
fn validate_inner(doc: &Document, associations: &[Association], profile: &str) -> Result<()> {
    let mut budget = 0;
    let mut json_budget_left = crate::limits::current().schema_applications;
    let mut ds = vec![];
    for a in doc.schemas.iter().chain(associations) {
        let mut native = a.native.clone();
        let mut json_schema = a.json.clone();
        let mut schema_identity = a.location.clone();
        if native.is_none() && json_schema.is_none() {
            let resolver = doc
                .options
                .resolver
                .as_ref()
                .ok_or_else(|| fail("KIVO_AUTHORITY", "schema", "schema access denied"))?;
            let snap = resolver.resolve(
                &doc.options.identity,
                &a.location,
                crate::resolve::ResourceKind::Schema,
            )?;
            if a.format == "kivo" || a.format.is_empty() {
                let mut opts = doc.options.clone();
                opts.identity = snap.identity;
                native = Some(crate::resolve::read_document(&snap.content, opts)?.root)
            } else if a.format == "json" {
                if snap.content.len() > crate::limits::current().source_bytes {
                    return Err(fail("KIVO_RESOURCE", "schema", "schema source limit"));
                }
                schema_identity = snap.identity;
                json_schema = Some(
                    crate::interchange::json_input(&snap.content).map_err(|_| schema_error())?,
                )
            } else {
                return Err(schema_error());
            }
        }
        if let Some(s) = native {
            check(&s, false, 0, &mut budget)?;
            validate_value(&doc.root, &s, &[], &mut budget, &mut ds)?;
        } else if let Some(s) = json_schema {
            if profile != "json-compatible" {
                return Err(fail(
                    "KIVO_REPRESENTATION",
                    "validate",
                    "explicit JSON mapping required",
                ));
            }
            validate_json(doc, &s, &schema_identity, &mut ds, &mut json_budget_left)?;
        } else {
            return Err(schema_error());
        }
    }
    if budget > crate::limits::current().pattern_work {
        return Err(fail("KIVO_RESOURCE", "validate", "pattern budget"));
    }
    sort(&mut ds);
    if ds.is_empty() {
        Ok(())
    } else {
        Err(Error(ds))
    }
}

#[derive(Clone)]
struct SchemaResources {
    options: crate::resolve::Options,
    documents: std::sync::Arc<std::sync::Mutex<std::collections::BTreeMap<String, (String, Json)>>>,
    error: std::sync::Arc<std::sync::Mutex<Option<Error>>>,
}
// Visit only schema-valued keywords, never instance data such as const or enum.
fn subschemas(s: &Json) -> Vec<&Json> {
    let mut out = Vec::new();
    for k in [
        "$defs",
        "definitions",
        "properties",
        "patternProperties",
        "dependentSchemas",
    ] {
        if let Some(m) = s.get(k).and_then(Json::as_object) {
            out.extend(m.values());
        }
    }
    for k in ["allOf", "anyOf", "oneOf", "prefixItems"] {
        if let Some(a) = s.get(k).and_then(Json::as_array) {
            out.extend(a);
        }
    }
    for k in [
        "not",
        "if",
        "then",
        "else",
        "items",
        "contains",
        "additionalProperties",
        "propertyNames",
        "unevaluatedProperties",
        "unevaluatedItems",
        "contentSchema",
    ] {
        if let Some(v) = s.get(k) {
            out.push(v);
        }
    }
    out
}
fn anchor<'a>(s: &'a Json, name: &str, dynamic_only: bool, root: bool) -> Option<&'a Json> {
    if !root && s.get("$id").is_some() {
        return None;
    }
    if s.get("$dynamicAnchor").and_then(Json::as_str) == Some(name)
        || (!dynamic_only && s.get("$anchor").and_then(Json::as_str) == Some(name))
    {
        return Some(s);
    }
    subschemas(s)
        .into_iter()
        .find_map(|sub| anchor(sub, name, dynamic_only, false))
}
fn register_ids(s: &Json, base: &str, res: &SchemaResources) -> Result<()> {
    let base = if let Some(id) = s.get("$id").and_then(Json::as_str) {
        let uri = url::Url::parse(base)
            .and_then(|u| u.join(id))
            .map_err(|_| schema_error())?
            .to_string();
        res.documents
            .lock()
            .unwrap()
            .entry(uri.clone())
            .or_insert_with(|| (uri.clone(), s.clone()));
        uri
    } else {
        base.to_owned()
    };
    for sub in subschemas(s) {
        register_ids(sub, &base, res)?;
    }
    Ok(())
}
impl SchemaResources {
    fn load(&self, uri: &str) -> Result<(String, Json)> {
        if let Some(v) = self.documents.lock().unwrap().get(uri).cloned() {
            return Ok(v);
        }
        let base = self
            .documents
            .lock()
            .unwrap()
            .iter()
            .filter(|(u, _)| {
                uri.starts_with(u.rsplit_once('/').map_or("", |(p, _)| p)) && u.as_str() != ""
            })
            .max_by_key(|(u, _)| u.len())
            .map(|(_, v)| v.0.clone())
            .unwrap_or_else(|| self.options.identity.clone());
        let path = if let Ok(u) = url::Url::parse(uri) {
            if u.scheme() == "file" {
                u.to_file_path()
                    .map_err(|_| schema_error())?
                    .to_string_lossy()
                    .into_owned()
            } else if let Some(p) = uri.strip_prefix("https://kivo.invalid/") {
                p.to_owned()
            } else {
                uri.to_owned()
            }
        } else {
            uri.to_owned()
        };
        let resolver = self
            .options
            .resolver
            .as_ref()
            .ok_or_else(|| fail("KIVO_AUTHORITY", "schema", "schema access denied"))?;
        let snap = resolver.resolve(&base, &path, crate::resolve::ResourceKind::Schema)?;
        if snap.content.len() > crate::limits::current().source_bytes {
            return Err(fail("KIVO_RESOURCE", "schema", "schema source limit"));
        }
        let value = crate::interchange::json_input(&snap.content).map_err(|_| schema_error())?;
        let pair = (snap.identity, value);
        self.documents
            .lock()
            .unwrap()
            .insert(uri.into(), pair.clone());
        register_ids(&pair.1, uri, self)?;
        Ok(pair)
    }
}
impl jsonschema::Retrieve for SchemaResources {
    fn retrieve(
        &self,
        uri: &jsonschema::Uri<String>,
    ) -> std::result::Result<Json, Box<dyn std::error::Error + Send + Sync>> {
        self.load(uri.as_str()).map(|(_, v)| v).map_err(|e| {
            *self.error.lock().unwrap() = Some(e);
            "schema retrieval denied".into()
        })
    }
}
// Charge each application, including references and boolean schemas, before
// invoking the validator. The same counter is shared by all associations.
#[derive(Default)]
struct Evaluated {
    properties: BTreeSet<String>,
    items: BTreeSet<usize>,
}
impl Evaluated {
    fn is_empty(&self) -> bool {
        self.properties.is_empty() && self.items.is_empty()
    }
    fn merge(&mut self, other: Self) {
        self.properties.extend(other.properties);
        self.items.extend(other.items);
    }
}
fn json_valid(s: &Json, v: &Json, base: &str, res: &SchemaResources) -> Result<bool> {
    if let Some(b) = s.as_bool() {
        return Ok(b);
    }
    // Compile a reference into the original resource. Compiling the subschema
    // as a new document would change the meaning of its local references.
    fn pointer(root: &Json, target: &Json, path: &mut String) -> bool {
        if root == target {
            return true;
        }
        match root {
            Json::Object(m) => {
                for (k, value) in m {
                    let len = path.len();
                    path.push('/');
                    path.push_str(&k.replace('~', "~0").replace('/', "~1"));
                    if pointer(value, target, path) {
                        return true;
                    }
                    path.truncate(len);
                }
            }
            Json::Array(a) => {
                for (i, value) in a.iter().enumerate() {
                    let len = path.len();
                    path.push_str(&format!("/{i}"));
                    if pointer(value, target, path) {
                        return true;
                    }
                    path.truncate(len);
                }
            }
            _ => (),
        }
        false
    }
    let (_, root) = res.load(base)?;
    let mut path = String::new();
    let (schema, validation_base) = if pointer(&root, s, &mut path) {
        let mut uri = url::Url::parse(base).map_err(|_| schema_error())?;
        uri.set_fragment(Some(&path));
        (
            json!({"$ref": uri.as_str()}),
            "urn:kivo:internal:validation".to_owned(),
        )
    } else {
        (s.clone(), base.to_owned())
    };
    let validator = jsonschema::draft202012::options()
        .with_retriever(res.clone())
        .with_base_uri(validation_base)
        .build(&schema)
        .map_err(|_| schema_error())?;
    Ok(validator.is_valid(v))
}
fn json_budget(
    s: &Json,
    v: &Json,
    base: &str,
    res: &SchemaResources,
    left: &mut usize,
    depth: usize,
    scope: &[String],
) -> Result<Evaluated> {
    let resolved = if let Some(id) = s.get("$id").and_then(Json::as_str) {
        url::Url::parse(base)
            .and_then(|u| u.join(id))
            .map_err(|_| schema_error())?
            .to_string()
    } else {
        base.to_owned()
    };
    let mut next_scope;
    let scope = if scope.last().is_none_or(|u| u != &resolved) {
        next_scope = scope.to_vec();
        next_scope.push(resolved.clone());
        &next_scope[..]
    } else {
        scope
    };
    json_budget_inner(s, v, &resolved, res, left, depth, scope)
}
fn json_budget_inner(
    s: &Json,
    v: &Json,
    base: &str,
    res: &SchemaResources,
    left: &mut usize,
    depth: usize,
    scope: &[String],
) -> Result<Evaluated> {
    if *left == 0 || depth > 256 {
        return Err(fail(
            "KIVO_RESOURCE",
            "validate",
            "JSON Schema application budget exceeded",
        ));
    }
    *left -= 1;
    let Some(m) = s.as_object() else {
        return Ok(Evaluated::default());
    };
    let mut evaluated = Evaluated::default();
    let base = base.to_owned();
    for keyword in ["$ref", "$dynamicRef"] {
        if let Some(r) = m.get(keyword).and_then(Json::as_str) {
            let target = url::Url::parse(&base)
                .and_then(|u| u.join(r))
                .map_err(|_| schema_error())?;
            let fragment = target.fragment().unwrap_or("").to_owned();
            let mut doc_uri = target.clone();
            doc_uri.set_fragment(None);
            let (_, doc) = res.load(doc_uri.as_str())?;
            let sub = if fragment.is_empty() {
                &doc
            } else if fragment.starts_with('/') {
                doc.pointer(&fragment).ok_or_else(schema_error)?
            } else {
                anchor(&doc, &fragment, false, true).ok_or_else(schema_error)?
            };
            if keyword == "$dynamicRef"
                && !fragment.is_empty()
                && !fragment.starts_with('/')
                && sub.get("$dynamicAnchor").and_then(Json::as_str) == Some(fragment.as_str())
            {
                let mut selected = None;
                for uri in scope {
                    let (_, resource) = res.load(uri)?;
                    if let Some(found) = anchor(&resource, &fragment, true, true) {
                        selected = Some((uri.clone(), found.clone()));
                        break;
                    }
                }
                if let Some((uri, found)) = selected {
                    let result = json_budget(&found, v, &uri, res, left, depth + 1, scope)?;
                    if !result.is_empty() && json_valid(&found, v, &uri, res)? {
                        evaluated.merge(result);
                    }
                    continue;
                }
            }
            let result = json_budget(sub, v, doc_uri.as_str(), res, left, depth + 1, scope)?;
            if !result.is_empty() && json_valid(sub, v, doc_uri.as_str(), res)? {
                evaluated.merge(result);
            }
        }
    }
    for k in ["allOf", "anyOf", "oneOf"] {
        if let Some(a) = m.get(k).and_then(Json::as_array) {
            for sub in a {
                let result = json_budget(sub, v, &base, res, left, depth + 1, scope)?;
                if !result.is_empty() && json_valid(sub, v, &base, res)? {
                    evaluated.merge(result);
                }
            }
        }
    }
    if let Some(sub) = m.get("not") {
        json_budget(sub, v, &base, res, left, depth + 1, scope)?;
    }
    if let Some(cond) = m.get("if") {
        let result = json_budget(cond, v, &base, res, left, depth + 1, scope)?;
        let matches = json_valid(cond, v, &base, res)?;
        if matches {
            evaluated.merge(result);
        }
        if let Some(sub) = m.get(if matches { "then" } else { "else" }) {
            let result = json_budget(sub, v, &base, res, left, depth + 1, scope)?;
            if !result.is_empty() && json_valid(sub, v, &base, res)? {
                evaluated.merge(result);
            }
        }
    }
    if let Some(a) = v.as_array() {
        let prefix = m.get("prefixItems").and_then(Json::as_array);
        for (i, item) in a.iter().enumerate() {
            if let Some(sub) = prefix.and_then(|p| p.get(i)).or_else(|| {
                m.get("items")
                    .filter(|_| prefix.is_none_or(|p| i >= p.len()))
            }) {
                json_budget(sub, item, &base, res, left, depth + 1, scope)?;
                evaluated.items.insert(i);
            }
            if let Some(sub) = m.get("contains") {
                json_budget(sub, item, &base, res, left, depth + 1, scope)?;
                if json_valid(sub, item, &base, res)? {
                    evaluated.items.insert(i);
                }
            }
        }
    }
    if let Some(obj) = v.as_object() {
        let props = m.get("properties").and_then(Json::as_object);
        let patterns = m.get("patternProperties").and_then(Json::as_object);
        for (key, item) in obj {
            let mut matched = false;
            if let Some(sub) = props.and_then(|p| p.get(key)) {
                matched = true;
                json_budget(sub, item, &base, res, left, depth + 1, scope)?;
            }
            if let Some(p) = patterns {
                for (pat, sub) in p {
                    if regex::Regex::new(pat)
                        .map_err(|_| schema_error())?
                        .is_match(key)
                    {
                        matched = true;
                        json_budget(sub, item, &base, res, left, depth + 1, scope)?;
                    }
                }
            }
            if !matched {
                if let Some(sub) = m.get("additionalProperties") {
                    json_budget(sub, item, &base, res, left, depth + 1, scope)?;
                    matched = true;
                }
            }
            if let Some(sub) = m.get("propertyNames") {
                json_budget(sub, &json!(key), &base, res, left, depth + 1, scope)?;
            }
            if matched {
                evaluated.properties.insert(key.clone());
            }
        }
        if let Some(d) = m.get("dependentSchemas").and_then(Json::as_object) {
            for (key, sub) in d {
                if obj.contains_key(key) {
                    let result = json_budget(sub, v, &base, res, left, depth + 1, scope)?;
                    if !result.is_empty() && json_valid(sub, v, &base, res)? {
                        evaluated.merge(result);
                    }
                }
            }
        }
    }
    if let (Some(a), Some(sub)) = (v.as_array(), m.get("unevaluatedItems")) {
        for (i, item) in a.iter().enumerate() {
            if !evaluated.items.contains(&i) {
                json_budget(sub, item, &base, res, left, depth + 1, scope)?;
                evaluated.items.insert(i);
            }
        }
    }
    if let (Some(obj), Some(sub)) = (v.as_object(), m.get("unevaluatedProperties")) {
        for (key, item) in obj {
            if !evaluated.properties.contains(key) {
                json_budget(sub, item, &base, res, left, depth + 1, scope)?;
                evaluated.properties.insert(key.clone());
            }
        }
    }
    Ok(evaluated)
}
fn validate_json(
    doc: &Document,
    s: &Json,
    location: &str,
    ds: &mut Vec<Diagnostic>,
    budget: &mut usize,
) -> Result<()> {
    fn compatible(v: &Value) -> Result<()> {
        if !v.attributes.is_empty() {
            return Err(crate::interchange::repr("attributes require a mapping"));
        }
        match &v.kind {
            Kind::Object(m) => {
                for (n, x) in m {
                    if !n.namespace.is_empty() {
                        return Err(crate::interchange::repr("namespace requires a mapping"));
                    }
                    compatible(x)?;
                }
            }
            Kind::Array(a) => {
                for (n, x) in a {
                    if n.is_some() {
                        return Err(crate::interchange::repr("named element requires a mapping"));
                    }
                    compatible(x)?;
                }
            }
            _ => (),
        }
        Ok(())
    }
    compatible(&doc.root)?;
    let instance = crate::interchange::to_json(&doc.root, &Default::default())?;
    let location = if location.is_empty() {
        "inline.json".to_owned()
    } else {
        location.to_owned()
    };
    let base = if let Ok(u) = url::Url::parse(&location) {
        u
    } else if std::path::Path::new(&location).is_absolute() {
        url::Url::from_file_path(&location).map_err(|_| schema_error())?
    } else {
        url::Url::parse("https://kivo.invalid/")
            .unwrap()
            .join(&location)
            .map_err(|_| schema_error())?
    }
    .to_string();
    let identity = location;
    let res = SchemaResources {
        options: doc.options.clone(),
        documents: Default::default(),
        error: Default::default(),
    };
    res.documents
        .lock()
        .unwrap()
        .insert(base.clone(), (identity, s.clone()));
    register_ids(s, &base, &res)?;
    let built = jsonschema::draft202012::options()
        .with_base_uri(base.clone())
        .with_retriever(res.clone())
        .build(s);
    if let Some(e) = res.error.lock().unwrap().take() {
        return Err(e);
    }
    let validator = built.map_err(|_| schema_error())?;
    json_budget(s, &instance, &base, &res, budget, 0, &[])?;
    for e in validator.iter_errors(&instance) {
        let mut p = vec![];
        for part in e.instance_path().iter() {
            match part {
                jsonschema::paths::LocationSegment::Index(i) => {
                    p.push(json!({"kind":"index","index":i}))
                }
                jsonschema::paths::LocationSegment::Property(k) => {
                    p.push(json!({"kind":"property","name":{"local":k}}))
                }
            }
        }
        if let jsonschema::error::ValidationErrorKind::Required { property } = e.kind() {
            if let Some(k) = property.as_str() {
                p.push(json!({"kind":"property","name":{"local":k}}))
            }
        }
        violation(ds, &p, e.kind().keyword());
    }
    Ok(())
}
