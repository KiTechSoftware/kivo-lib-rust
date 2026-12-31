use crate::{
    canonical::canonical_len,
    native::{fail, Error, Kind, Name, Result, Value},
    parser::{parse, Expr, ExprKind, Item, NameRef, Reference, Statement, Step},
};
use std::{
    borrow::Cow,
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

/// Expand an import's optional source suffix. Empty paths remain invalid.
pub fn import_path(path: &str) -> Cow<'_, str> {
    if path.is_empty() || path.ends_with(".kivo") {
        Cow::Borrowed(path)
    } else {
        Cow::Owned(format!("{path}.kivo"))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum ResourceKind {
    Import,
    Schema,
    Context,
}
#[derive(Clone, Debug)]
pub struct Snapshot {
    pub identity: String,
    pub content: Vec<u8>,
}
/// Every request, including a cached request, requires explicit authority.
pub trait Resolver: Send + Sync {
    fn resolve(&self, from: &str, path: &str, kind: ResourceKind) -> Result<Snapshot>;
}
#[derive(Clone, Default)]
pub struct Options {
    pub version: String,
    pub identity: String,
    pub resolver: Option<Arc<dyn Resolver>>,
}
#[derive(Clone, Debug)]
pub struct Association {
    pub format: String,
    pub location: String,
    pub native: Option<Value>,
    pub json: Option<serde_json::Value>,
}
#[derive(Clone)]
pub struct Document {
    pub root: Value,
    pub schemas: Vec<Association>,
    pub options: Options,
    pub(crate) limits: crate::Limits,
}
impl std::fmt::Debug for Options {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Options")
            .field("version", &self.version)
            .field("identity", &self.identity)
            .finish_non_exhaustive()
    }
}
#[derive(Clone, Default)]
struct Scope {
    parent: Option<usize>,
    identity: String,
    import_depth: usize,
    defs: BTreeMap<String, usize>,
    ns: BTreeMap<String, String>,
    aliases: BTreeMap<String, BTreeMap<String, usize>>,
}
struct Binding {
    expr: Expr,
    scope: usize,
    state: u8,
    value: Option<Value>,
}
struct Operation {
    opts: Options,
    scopes: Vec<Scope>,
    bindings: Vec<Binding>,
    active: BTreeSet<String>,
    cache: BTreeMap<String, (BTreeMap<String, usize>, usize)>,
    schemas: Vec<Association>,
    visits: usize,
    bytes: usize,
    source_bytes: usize,
    tokens: usize,
}
pub fn valid_uri(s: &str) -> bool {
    let Some((scheme, _)) = s.split_once(':') else {
        return false;
    };
    if scheme.is_empty()
        || !scheme.as_bytes()[0].is_ascii_alphabetic()
        || !scheme
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"+.-".contains(&b))
    {
        return false;
    }
    if !s
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b"-._~!$&'()*+,;=:@%/?#[]".contains(&b))
    {
        return false;
    }
    let b = s.as_bytes();
    for i in 0..b.len() {
        if b[i] == b'%'
            && (i + 2 >= b.len() || !b[i + 1].is_ascii_hexdigit() || !b[i + 2].is_ascii_hexdigit())
        {
            return false;
        }
    }
    url::Url::parse(s).is_ok()
}
impl Operation {
    fn charge(&mut self, n: usize, b: usize) -> Result<()> {
        self.visits = self.visits.saturating_add(n);
        self.bytes = self.bytes.saturating_add(b);
        if self.visits > crate::limits::current().visits
            || self.bytes > crate::limits::current().expansion_bytes
        {
            Err(fail(
                "KIVO_RESOURCE",
                "resolve",
                "resolution budget exceeded",
            ))
        } else {
            Ok(())
        }
    }
    fn nodes(v: &Value) -> usize {
        1 + v.attributes.values().map(Self::nodes).sum::<usize>()
            + match &v.kind {
                Kind::Object(m) => m.values().map(Self::nodes).sum(),
                Kind::Array(a) => a.iter().map(|(_, x)| Self::nodes(x)).sum(),
                _ => 0,
            }
    }
    fn copied(&mut self, v: &Value) -> Result<()> {
        self.charge(Self::nodes(v), canonical_len(v)?)
    }
    fn ns(&self, mut s: usize) -> BTreeMap<String, String> {
        let mut out = BTreeMap::new();
        loop {
            for (k, v) in &self.scopes[s].ns {
                out.entry(k.clone()).or_insert_with(|| v.clone());
            }
            if let Some(p) = self.scopes[s].parent {
                s = p
            } else {
                break;
            }
        }
        out
    }
    fn name(&self, s: usize, n: &NameRef) -> Result<Name> {
        if n.prefix.is_empty() {
            return Ok(Name::local(&n.local));
        }
        let ns = self
            .ns(s)
            .remove(&n.prefix)
            .ok_or_else(|| fail("KIVO_NAMESPACE", "resolve", "unknown namespace"))?;
        Ok(Name {
            namespace: ns,
            local: n.local.clone(),
        })
    }
    fn lookup(&self, mut s: usize, r: &Reference) -> Option<usize> {
        loop {
            let scope = &self.scopes[s];
            if r.alias.is_empty() {
                if let Some(b) = scope.defs.get(&r.name) {
                    return Some(*b);
                }
            } else if let Some(m) = scope.aliases.get(&r.alias) {
                return m.get(&r.name).copied();
            }
            s = scope.parent?;
        }
    }
    fn binding(&mut self, id: usize) -> Result<Value> {
        match self.bindings[id].state {
            1 => return Err(fail("KIVO_CYCLE", "resolve", "circular reference")),
            2 => return Ok(self.bindings[id].value.clone().unwrap()),
            _ => (),
        }
        self.bindings[id].state = 1;
        let expr = self.bindings[id].expr.clone();
        let s = self.bindings[id].scope;
        let v = self.eval(&expr, s)?;
        self.bindings[id].state = 2;
        self.bindings[id].value = Some(v.clone());
        Ok(v)
    }
    fn reference(&mut self, r: &Reference, s: usize, spread: bool) -> Result<Value> {
        let id = self
            .lookup(s, r)
            .ok_or_else(|| fail("KIVO_REFERENCE", "resolve", "missing definition"))?;
        let mut v = self.binding(id)?;
        for step in &r.steps {
            v = match step {
                Step::Index(i) => match &v.kind {
                    Kind::Array(a) => a.get(*i).map(|x| x.1.clone()),
                    _ => None,
                },
                Step::Property(n) => {
                    let n = self.name(s, n)?;
                    match &v.kind {
                        Kind::Object(m) => m.get(&n).cloned(),
                        _ => None,
                    }
                }
                Step::Attribute(n) => v.attributes.get(&self.name(s, n)?).cloned(),
            }
            .ok_or_else(|| fail("KIVO_REFERENCE", "resolve", "invalid selector"))?;
        }
        if !spread {
            self.copied(&v)?
        } else {
            match &v.kind {
                Kind::Object(m) => {
                    for x in m.values() {
                        self.copied(x)?
                    }
                }
                Kind::Array(a) => {
                    for (_, x) in a {
                        self.copied(x)?
                    }
                }
                _ => (),
            }
        }
        Ok(v)
    }
    fn load(&self, from: &str, path: &str, kind: ResourceKind) -> Result<Snapshot> {
        let r = self
            .opts
            .resolver
            .as_ref()
            .ok_or_else(|| fail("KIVO_AUTHORITY", "resolve", "external access denied"))?;
        let snap = r.resolve(from, path, kind)?;
        if snap.identity.is_empty() {
            return Err(fail("KIVO_IMPORT", "resolve", "missing canonical identity"));
        }
        Ok(snap)
    }
    fn imported(
        &mut self,
        from: &str,
        path: &str,
        depth: usize,
    ) -> Result<(BTreeMap<String, usize>, usize)> {
        if path.is_empty() {
            return Err(fail("KIVO_AUTHORITY", "resolve", "empty import path"));
        }
        let path = import_path(path);
        let snap = self.load(from, &path, ResourceKind::Import)?;
        if depth > crate::limits::current().import_depth {
            return Err(fail("KIVO_RESOURCE", "resolve", "import depth"));
        }
        if self.active.contains(&snap.identity) {
            return Err(fail("KIVO_CYCLE", "resolve", "circular import"));
        }
        if let Some((p, h)) = self.cache.get(&snap.identity) {
            if depth + h > crate::limits::current().import_depth {
                return Err(fail("KIVO_RESOURCE", "resolve", "cached import depth"));
            }
            return Ok((p.clone(), *h));
        }
        if self.cache.len() + self.active.len() > crate::limits::current().imported_documents {
            return Err(fail("KIVO_RESOURCE", "resolve", "import count"));
        }
        let (ts, ss) = parse(&snap.content).map_err(|e| source_error(e, &snap.identity))?;
        self.source_bytes = self.source_bytes.saturating_add(snap.content.len());
        self.tokens = self.tokens.saturating_add(
            ts.iter()
                .filter(|t| !matches!(t.kind, "nl" | "comment" | "eof"))
                .count(),
        );
        if self.source_bytes > crate::limits::current().aggregate_bytes
            || self.tokens > crate::limits::current().aggregate_tokens
        {
            return Err(fail("KIVO_RESOURCE", "resolve", "aggregate source limit"));
        }
        self.active.insert(snap.identity.clone());
        let count = self.schemas.len();
        let (_, public, height) = self.document(&ss, &snap.identity, depth)?;
        self.schemas.truncate(count);
        self.active.remove(&snap.identity);
        self.cache.insert(snap.identity, (public.clone(), height));
        Ok((public, height))
    }
    fn scope(&mut self, parent: Option<usize>, id: &str) -> usize {
        let i = self.scopes.len();
        self.scopes.push(Scope {
            parent,
            import_depth: parent.map_or(0, |p| self.scopes[p].import_depth),
            identity: id.into(),
            ..Scope::default()
        });
        i
    }
    fn collect(&mut self, ss: &[Statement], s: usize, depth: usize) -> Result<usize> {
        for st in ss {
            match st {
                Statement::Namespace { name, uri, .. } => {
                    if self.scopes[s].ns.contains_key(name) {
                        return Err(fail("KIVO_DUPLICATE", "resolve", "duplicate namespace"));
                    }
                    if !valid_uri(uri) {
                        return Err(fail(
                            "KIVO_NAMESPACE",
                            "resolve",
                            "namespace requires absolute URI",
                        ));
                    }
                    self.scopes[s].ns.insert(name.clone(), uri.clone());
                }
                Statement::Define { name, value, .. } => {
                    if self.scopes[s].defs.contains_key(name) {
                        return Err(fail("KIVO_DUPLICATE", "resolve", "duplicate definition"));
                    }
                    let i = self.bindings.len();
                    self.bindings.push(Binding {
                        expr: value.clone(),
                        scope: s,
                        state: 0,
                        value: None,
                    });
                    self.scopes[s].defs.insert(name.clone(), i);
                }
                _ => (),
            }
        }
        let mut height = 0;
        for st in ss {
            if let Statement::Import {
                path, alias, names, ..
            } = st
            {
                let id = self.scopes[s].identity.clone();
                let (public, h) = self.imported(&id, path, depth + 1)?;
                height = height.max(h + 1);
                if let Some(a) = alias {
                    if self.scopes[s].aliases.contains_key(a) {
                        return Err(fail("KIVO_DUPLICATE", "resolve", "duplicate alias"));
                    }
                    self.scopes[s].aliases.insert(a.clone(), public.clone());
                }
                for n in names {
                    let b = *public.get(n).ok_or_else(|| {
                        fail("KIVO_IMPORT", "resolve", "definition is not public")
                    })?;
                    if self.scopes[s].defs.insert(n.clone(), b).is_some() {
                        return Err(fail("KIVO_DUPLICATE", "resolve", "import collision"));
                    }
                }
            }
        }
        Ok(height)
    }
    fn eval(&mut self, x: &Expr, s: usize) -> Result<Value> {
        self.eval_inner(x, s).map_err(|mut e| {
            for d in &mut e.0 {
                if d.span.is_none() {
                    d.source = Some(self.scopes[s].identity.clone());
                    d.span = Some(crate::native::Span {
                        start: x.loc.start,
                        end: x.loc.end,
                    });
                }
            }
            e
        })
    }
    fn eval_inner(&mut self, x: &Expr, s: usize) -> Result<Value> {
        self.charge(1, 0)?;
        let mut v = match &x.kind {
            ExprKind::Scalar(v) => v.clone(),
            ExprKind::Ref(r) => self.reference(r, s, false)?,
            ExprKind::Object(ss) => {
                let id = self.scopes[s].identity.clone();
                let depth = self.scopes[s].import_depth;
                let child = self.scope(Some(s), &id);
                self.collect(ss, child, depth)?;
                self.members(ss, child, false)?
            }
            ExprKind::Array(items) => {
                let mut a = vec![];
                for item in items {
                    match item {
                        Item::Spread(r) => {
                            self.charge(1, 0)?;
                            let v = self.reference(r, s, true)?;
                            if let Kind::Array(b) = v.kind {
                                a.extend(b)
                            } else {
                                return Err(fail(
                                    "KIVO_REFERENCE",
                                    "resolve",
                                    "spread requires array",
                                ));
                            }
                        }
                        Item::Value(n, x) => {
                            let v = self.eval(x, s)?;
                            let n = n.as_ref().map(|n| self.name(s, n)).transpose()?;
                            a.push((n, v))
                        }
                    }
                }
                Value::new(Kind::Array(a))
            }
        };
        for (n, x) in &x.attrs {
            let n = self.name(s, n)?;
            if v.attributes.contains_key(&n) {
                return Err(fail("KIVO_DUPLICATE", "resolve", "duplicate attribute"));
            }
            let val = self.eval(x, s)?;
            v.attributes.insert(n, val);
        }
        Ok(v)
    }
    fn members(&mut self, ss: &[Statement], s: usize, root: bool) -> Result<Value> {
        let mut v = Value::object();
        v.namespaces = self.ns(s);
        for st in ss {
            match st {
                Statement::Define { name, .. } => {
                    let i = self.scopes[s].defs[name];
                    self.binding(i)?;
                }
                Statement::Schema { path, value } => {
                    let native = value.as_ref().map(|x| self.eval(x, s)).transpose()?;
                    let format = if path.as_ref().is_some_and(|p| p.ends_with(".json")) {
                        "json"
                    } else if path.as_ref().is_none_or(|p| p.ends_with(".kivo")) {
                        "kivo"
                    } else {
                        "unspecified"
                    };
                    if root {
                        self.schemas.push(Association {
                            format: format.into(),
                            location: path.clone().unwrap_or_default(),
                            native,
                            json: None,
                        })
                    }
                }
                Statement::Root(x) => return self.eval(x, s),
                Statement::Property {
                    name,
                    value,
                    replace,
                } => {
                    let n = self.name(s, name)?;
                    let Kind::Object(m) = &v.kind else {
                        unreachable!()
                    };
                    if m.contains_key(&n) && !replace {
                        return Err(fail("KIVO_DUPLICATE", "resolve", "duplicate property"));
                    }
                    if !m.contains_key(&n) && *replace {
                        return Err(fail("KIVO_REFERENCE", "resolve", "override target missing"));
                    }
                    let x = self.eval(value, s)?;
                    if let Kind::Object(m) = &mut v.kind {
                        m.insert(n, x);
                    }
                }
                Statement::Attribute { name, value } => {
                    let n = self.name(s, name)?;
                    if v.attributes.contains_key(&n) {
                        return Err(fail("KIVO_DUPLICATE", "resolve", "duplicate attribute"));
                    }
                    let x = self.eval(value, s)?;
                    v.attributes.insert(n, x);
                }
                Statement::Spread(r) => {
                    self.charge(1, 0)?;
                    let x = self.reference(r, s, true)?;
                    let Kind::Object(m) = x.kind else {
                        return Err(fail("KIVO_REFERENCE", "resolve", "spread requires object"));
                    };
                    let Kind::Object(dst) = &mut v.kind else {
                        unreachable!()
                    };
                    for (n, x) in m {
                        if dst.insert(n, x).is_some() {
                            return Err(fail(
                                "KIVO_DUPLICATE",
                                "resolve",
                                "duplicate spread property",
                            ));
                        }
                    }
                }
                _ => (),
            }
        }
        Ok(v)
    }
    fn document(
        &mut self,
        ss: &[Statement],
        id: &str,
        depth: usize,
    ) -> Result<(Value, BTreeMap<String, usize>, usize)> {
        let s = self.scope(None, id);
        self.scopes[s].import_depth = depth;
        let h = self.collect(ss, s, depth)?;
        let v = self.members(ss, s, true)?;
        let mut public = BTreeMap::new();
        for st in ss {
            match st {
                Statement::Define {
                    name, public: true, ..
                } => {
                    public.insert(name.clone(), self.scopes[s].defs[name]);
                }
                Statement::Import {
                    names,
                    public: true,
                    ..
                } => {
                    for n in names {
                        public.insert(n.clone(), self.scopes[s].defs[n]);
                    }
                }
                _ => (),
            }
        }
        Ok((v, public, h))
    }
}
fn source_error(mut e: Error, id: &str) -> Error {
    for d in &mut e.0 {
        if d.source.as_deref() == Some("<input>") {
            d.source = Some(id.into())
        }
    }
    e
}
pub fn read_document(bytes: &[u8], opts: Options) -> Result<Document> {
    if !opts.version.is_empty() && opts.version != "1.0" {
        return Err(fail("KIVO_VERSION", "resolve", "unsupported version"));
    }
    if let Some(root) =
        crate::simple::canonical_document(bytes).or_else(|| crate::simple::relaxed_document(bytes))
    {
        return Ok(Document {
            root,
            schemas: Vec::new(),
            options: opts,
            limits: crate::limits::current(),
        });
    }
    let (ts, ss) = parse(bytes)?;
    resolve_parsed(bytes.len(), &ts, &ss, opts)
}
pub(crate) fn resolve_parsed(
    length: usize,
    ts: &[crate::lexer::Token],
    ss: &[Statement],
    opts: Options,
) -> Result<Document> {
    if !opts.version.is_empty() && opts.version != "1.0" {
        return Err(fail("KIVO_VERSION", "resolve", "unsupported version"));
    }
    let tokens = ts
        .iter()
        .filter(|t| !matches!(t.kind, "nl" | "comment" | "eof"))
        .count();
    if length > crate::limits::current().aggregate_bytes
        || tokens > crate::limits::current().aggregate_tokens
    {
        return Err(fail("KIVO_RESOURCE", "resolve", "aggregate source limit"));
    }
    let id = if opts.identity.is_empty() {
        "<input>".into()
    } else {
        opts.identity.clone()
    };
    let mut op = Operation {
        opts: opts.clone(),
        scopes: vec![],
        bindings: vec![],
        active: BTreeSet::from([id.clone()]),
        cache: BTreeMap::new(),
        schemas: vec![],
        visits: 0,
        bytes: 0,
        source_bytes: length,
        tokens,
    };
    let (v, _, _) = op.document(ss, &id, 0).map_err(|e| source_error(e, &id))?;
    op.charge(0, canonical_len(&v)?)?;
    Ok(Document {
        root: v,
        schemas: op.schemas,
        options: opts,
        limits: crate::limits::current(),
    })
}
