use crate::{
    lexer::{ident_continue, ident_start},
    native::{fail, Kind, Name, Result, Value},
};
use std::collections::{BTreeMap, BTreeSet};

#[inline]
pub fn bare(s: &str) -> bool {
    if s.is_ascii() {
        let mut bytes = s.bytes();
        return bytes
            .next()
            .is_some_and(|b| b.is_ascii_alphabetic() || b == b'_')
            && bytes.all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-');
    }
    let mut c = s.chars();
    c.next().is_some_and(ident_start) && c.all(ident_continue)
}
pub fn quote(s: &str) -> String {
    serde_json::to_string(s).unwrap()
}
pub(crate) const SPACES: &str = concat!(
    "                                                                ",
    "                                                                ",
    "                                                                ",
    "                                                                ",
    "                                                                ",
    "                                                                ",
    "                                                                ",
    "                                                                ",
);
pub fn canonical(v: &Value) -> Result<String> {
    Ok(render(v, true)?.1.unwrap())
}

// Resolution charges the exact canonical byte count against its budget.
// Use the same printer without allocating the resulting source.
pub(crate) fn canonical_len(v: &Value) -> Result<usize> {
    Ok(render(v, false)?.0)
}

fn render(v: &Value, emit: bool) -> Result<(usize, Option<String>)> {
    crate::native::validate_value(v)?;
    fn collect(v: &Value, s: &mut BTreeSet<String>) {
        for (n, x) in &v.attributes {
            if !n.namespace.is_empty() {
                s.insert(n.namespace.clone());
            }
            collect(x, s)
        }
        match &v.kind {
            Kind::Object(m) => {
                for (n, x) in m {
                    if !n.namespace.is_empty() {
                        s.insert(n.namespace.clone());
                    }
                    collect(x, s)
                }
            }
            Kind::Array(a) => {
                for (n, x) in a {
                    if let Some(n) = n {
                        if !n.namespace.is_empty() {
                            s.insert(n.namespace.clone());
                        }
                    }
                    collect(x, s)
                }
            }
            _ => (),
        }
    }
    struct Printer {
        out: Option<String>,
        len: usize,
        ns: BTreeMap<String, String>,
        limit: usize,
    }
    impl Printer {
        fn put(&mut self, s: &str) {
            if self.len <= self.limit {
                self.len = self.len.saturating_add(s.len());
                if let Some(out) = &mut self.out {
                    out.push_str(s);
                }
            }
        }
        fn indent(&mut self, d: usize) {
            if let Some(spaces) = SPACES.get(..d * 4) {
                self.put(spaces);
            } else {
                self.put(&"    ".repeat(d));
            }
        }
        fn quoted(&mut self, s: &str) {
            if s.bytes().all(|b| b >= 0x20 && b != b'"' && b != b'\\') {
                self.put("\"");
                self.put(s);
                self.put("\"");
            } else {
                self.put(&quote(s));
            }
        }
        fn name(&mut self, n: &Name) {
            if !n.namespace.is_empty() {
                let prefix = self.ns[&n.namespace].clone();
                self.put(&prefix);
                self.put(":");
            }
            if bare(&n.local) {
                self.put(&n.local);
            } else {
                self.quoted(&n.local);
            }
        }
        fn attrs(&mut self, v: &Value, d: usize) {
            self.put("(\n");
            for (i, (n, x)) in v.attributes.iter().enumerate() {
                self.indent(d + 1);
                self.put("@");
                self.name(n);
                self.named_tail(x, d + 1, false);
                if i + 1 < v.attributes.len() {
                    self.put(",")
                }
                self.put("\n");
            }
            self.indent(d);
            self.put(")");
        }
        fn named_tail(&mut self, v: &Value, d: usize, root_schema: bool) {
            if !v.attributes.is_empty() {
                self.put(" ");
                self.attrs(v, d)
            }
            if matches!(v.kind, Kind::Object(_)) && !root_schema {
                self.put(" ")
            } else {
                self.put(" = ")
            }
            self.value(v, d, true);
        }
        fn named(&mut self, n: &Name, v: &Value, d: usize, root: bool) {
            self.name(n);
            self.named_tail(v, d, root && n.namespace.is_empty() && n.local == "schema");
        }
        fn value(&mut self, v: &Value, d: usize, omit: bool) {
            if !omit && !v.attributes.is_empty() {
                self.attrs(v, d);
                self.put(" ")
            }
            match &v.kind {
                Kind::Null => self.put("null"),
                Kind::Boolean(b) => self.put(if *b { "true" } else { "false" }),
                Kind::String(s) => self.quoted(s),
                Kind::Number(s) => self.put(s),
                Kind::Object(m) => {
                    if m.is_empty() {
                        self.put("{}");
                        return;
                    }
                    self.put("{\n");
                    for (i, (n, x)) in m.iter().enumerate() {
                        self.indent(d + 1);
                        self.named(n, x, d + 1, false);
                        if i + 1 < m.len() {
                            self.put(",")
                        }
                        self.put("\n")
                    }
                    self.indent(d);
                    self.put("}");
                }
                Kind::Array(a) => {
                    if a.is_empty() {
                        self.put("[]");
                        return;
                    }
                    self.put("[\n");
                    for (i, (n, x)) in a.iter().enumerate() {
                        self.indent(d + 1);
                        if let Some(n) = n {
                            self.named(n, x, d + 1, false)
                        } else {
                            self.value(x, d + 1, false)
                        }
                        if i + 1 < a.len() {
                            self.put(",")
                        }
                        self.put("\n")
                    }
                    self.indent(d);
                    self.put("]");
                }
            }
        }
    }
    let mut set = BTreeSet::new();
    collect(v, &mut set);
    let ns: BTreeMap<_, _> = set
        .into_iter()
        .enumerate()
        .map(|(i, s)| (s, format!("ns{}", i + 1)))
        .collect();
    let mut p = Printer {
        out: emit.then(String::new),
        len: 0,
        ns,
        limit: crate::limits::current().expansion_bytes,
    };
    for (uri, prefix) in p.ns.clone() {
        p.put(&format!("namespace {prefix} = {}\n", quote(&uri)))
    }
    match &v.kind {
        Kind::Object(m) if !m.is_empty() && v.attributes.is_empty() => {
            for (n, x) in m {
                p.named(n, x, 0, true);
                p.put("\n")
            }
        }
        _ => {
            p.value(v, 0, false);
            p.put("\n")
        }
    }
    if p.len > p.limit {
        return Err(fail("KIVO_RESOURCE", "format", "output limit"));
    }
    Ok((p.len, p.out))
}
