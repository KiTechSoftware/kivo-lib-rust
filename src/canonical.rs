use crate::{
    native::{fail, Kind, Name, Result, Value},
    unicode18,
};
use std::collections::{BTreeMap, BTreeSet};

pub fn bare(s: &str) -> bool {
    let mut c = s.chars();
    c.next().is_some_and(unicode18::start) && c.all(unicode18::continue_)
}
pub fn quote(s: &str) -> String {
    serde_json::to_string(s).unwrap()
}
pub fn canonical(v: &Value) -> Result<String> {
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
        out: String,
        ns: BTreeMap<String, String>,
    }
    impl Printer {
        fn put(&mut self, s: &str) {
            if self.out.len() <= crate::limits::current().expansion_bytes {
                self.out.push_str(s)
            }
        }
        fn indent(&mut self, d: usize) {
            self.put(&"    ".repeat(d))
        }
        fn name(&self, n: &Name) -> String {
            let local = if bare(&n.local) {
                n.local.clone()
            } else {
                quote(&n.local)
            };
            if n.namespace.is_empty() {
                local
            } else {
                format!("{}:{local}", self.ns[&n.namespace])
            }
        }
        fn attrs(&mut self, v: &Value, d: usize) {
            self.put("(\n");
            for (i, (n, x)) in v.attributes.iter().enumerate() {
                self.indent(d + 1);
                self.put("@");
                self.put(&self.name(n));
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
            self.put(&self.name(n));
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
                Kind::String(s) => self.put(&quote(s)),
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
        out: String::new(),
        ns,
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
    if p.out.len() > crate::limits::current().expansion_bytes {
        return Err(fail("KIVO_RESOURCE", "format", "output limit"));
    }
    Ok(p.out)
}
