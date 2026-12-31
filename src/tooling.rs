use crate::parser::{Expr, ExprKind, Item, NameRef, Reference, Statement, Step};
use std::collections::BTreeMap;

/// Half-open UTF-8 byte offsets in the original source.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ByteSpan {
    pub start: usize,
    pub end: usize,
}
impl From<(usize, usize)> for ByteSpan {
    fn from((start, end): (usize, usize)) -> Self {
        Self { start, end }
    }
}
impl ByteSpan {
    pub fn contains(self, offset: usize) -> bool {
        self.start <= offset && offset < self.end
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SymbolKind {
    Definition,
    Property,
    Attribute,
    Namespace,
    Import,
    ImportAlias,
}
#[derive(Clone, Debug)]
pub struct ImportTarget {
    pub path: String,
    pub name: Option<String>,
}
/// A source-level composition operation. Spans identify the spread head or
/// replacement key in the original UTF-8 source.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CompositionKind {
    Spread,
    Override,
}
#[derive(Clone, Copy, Debug)]
pub struct CompositionSite {
    pub kind: CompositionKind,
    pub span: ByteSpan,
}

pub(crate) fn composition_sites(statements: &[Statement]) -> Vec<CompositionSite> {
    fn spread(r: &Reference, out: &mut Vec<CompositionSite>) {
        out.push(CompositionSite {
            kind: CompositionKind::Spread,
            span: r.site.into(),
        });
    }
    fn expr(e: &Expr, out: &mut Vec<CompositionSite>) {
        for (_, value) in &e.attrs {
            expr(value, out);
        }
        match &e.kind {
            ExprKind::Object(stmts) => visit(stmts, out),
            ExprKind::Array(items) => {
                for item in items {
                    match item {
                        Item::Value(_, value) => expr(value, out),
                        Item::Spread(r) => spread(r, out),
                    }
                }
            }
            _ => (),
        }
    }
    fn visit(stmts: &[Statement], out: &mut Vec<CompositionSite>) {
        for stmt in stmts {
            match stmt {
                Statement::Spread(r) => spread(r, out),
                Statement::Property {
                    name,
                    value,
                    replace,
                } => {
                    if *replace {
                        out.push(CompositionSite {
                            kind: CompositionKind::Override,
                            span: name.site.into(),
                        });
                    }
                    expr(value, out);
                }
                Statement::Define { value, .. }
                | Statement::Attribute { value, .. }
                | Statement::Root(value)
                | Statement::Schema {
                    value: Some(value), ..
                } => expr(value, out),
                _ => (),
            }
        }
    }
    let mut out = Vec::new();
    visit(statements, &mut out);
    out
}
#[derive(Clone, Debug)]
pub struct Symbol {
    pub name: String,
    pub kind: SymbolKind,
    pub span: ByteSpan,
    pub scope: usize,
    pub parent: Option<usize>,
    pub public: bool,
    pub import: Option<ImportTarget>,
}
#[derive(Clone, Debug)]
pub struct Occurrence {
    pub span: ByteSpan,
    pub target: Option<usize>,
    pub member: Option<String>,
}
#[derive(Clone, Debug)]
struct Scope {
    parent: Option<usize>,
    span: ByteSpan,
    owner: Option<usize>,
    bindings: BTreeMap<String, usize>,
    aliases: BTreeMap<String, usize>,
    namespaces: BTreeMap<String, usize>,
    members: BTreeMap<(bool, String, String), usize>,
}
#[derive(Clone, Debug)]
pub struct Analysis {
    pub symbols: Vec<Symbol>,
    pub occurrences: Vec<Occurrence>,
    scopes: Vec<Scope>,
    value_scopes: BTreeMap<usize, usize>,
    namespaces: BTreeMap<usize, String>,
    attached: BTreeMap<(usize, String, String), usize>,
}
impl Analysis {
    /// Find a declaration or reference at a byte offset.
    pub fn occurrence_at(&self, offset: usize) -> Option<Occurrence> {
        let symbol = self
            .symbols
            .iter()
            .enumerate()
            .filter(|(_, s)| s.span.contains(offset))
            .min_by_key(|(_, s)| s.span.end - s.span.start)
            .map(|(id, s)| Occurrence {
                span: s.span,
                target: Some(id),
                member: None,
            });
        self.occurrences
            .iter()
            .filter(|o| o.span.contains(offset))
            .cloned()
            .chain(symbol)
            .min_by_key(|o| o.span.end - o.span.start)
    }
    /// Lexically visible bindings and namespace prefixes at an offset.
    pub fn visible(&self, offset: usize) -> Vec<usize> {
        let mut scope = self
            .scopes
            .iter()
            .enumerate()
            .filter(|(_, s)| s.span.start <= offset && offset <= s.span.end)
            .max_by_key(|(i, _)| *i)
            .map(|(i, _)| i);
        let mut result = BTreeMap::new();
        while let Some(i) = scope {
            for (name, id) in self.scopes[i]
                .bindings
                .iter()
                .chain(self.scopes[i].aliases.iter())
                .chain(self.scopes[i].namespaces.iter())
            {
                result.entry(name.clone()).or_insert(*id);
            }
            scope = self.scopes[i].parent;
        }
        result.into_values().collect()
    }
    /// Whether a scalar can continue a Kivo identifier under Unicode 18.0.0.
    pub fn identifier_continue(c: char) -> bool {
        crate::unicode18::continue_(c)
    }
    /// Members of the object represented by a declaration, when statically known.
    pub fn members_of(&self, symbol: usize) -> Vec<usize> {
        self.value_scopes
            .get(&symbol)
            .map(|scope| self.scopes[*scope].members.values().copied().collect())
            .unwrap_or_default()
    }
    /// Attributes attached to a declaration or contained in its object value.
    pub fn attributes_of(&self, symbol: usize) -> Vec<usize> {
        let mut ids: Vec<_> = self
            .attached
            .iter()
            .filter(|((owner, _, _), _)| *owner == symbol)
            .map(|(_, id)| *id)
            .collect();
        if let Some(scope) = self.value_scopes.get(&symbol) {
            ids.extend(
                self.scopes[*scope]
                    .members
                    .iter()
                    .filter(|((attribute, _, _), _)| *attribute)
                    .map(|(_, id)| *id),
            );
        }
        ids
    }
    /// Members of the innermost object containing an offset.
    pub fn members_at(&self, offset: usize) -> Vec<usize> {
        self.scopes
            .iter()
            .rfind(|s| s.span.start <= offset && offset <= s.span.end)
            .map(|s| s.members.values().copied().collect())
            .unwrap_or_default()
    }
    fn lookup(&self, mut scope: usize, name: &str, namespace: bool) -> Option<usize> {
        loop {
            let s = &self.scopes[scope];
            if let Some(id) = (if namespace {
                &s.namespaces
            } else {
                &s.bindings
            })
            .get(name)
            {
                return Some(*id);
            }
            scope = s.parent?;
        }
    }
    fn alias(&self, mut scope: usize, name: &str) -> Option<usize> {
        loop {
            let s = &self.scopes[scope];
            if let Some(id) = s.aliases.get(name) {
                return Some(*id);
            }
            scope = s.parent?;
        }
    }
}
struct Builder {
    analysis: Analysis,
    pending: Vec<(usize, Reference)>,
    qualified: Vec<(usize, NameRef)>,
    values: BTreeMap<usize, usize>,
    members: Vec<(usize, NameRef, bool, usize)>,
    attachments: Vec<(usize, NameRef, usize, usize)>,
}
impl Builder {
    fn scope(&mut self, parent: Option<usize>, span: ByteSpan, owner: Option<usize>) -> usize {
        let id = self.analysis.scopes.len();
        self.analysis.scopes.push(Scope {
            parent,
            span,
            owner,
            bindings: BTreeMap::new(),
            aliases: BTreeMap::new(),
            namespaces: BTreeMap::new(),
            members: BTreeMap::new(),
        });
        id
    }
    fn symbol(
        &mut self,
        scope: usize,
        name: String,
        kind: SymbolKind,
        site: (usize, usize),
        public: bool,
        import: Option<ImportTarget>,
    ) -> usize {
        let id = self.analysis.symbols.len();
        self.analysis.symbols.push(Symbol {
            name: name.clone(),
            kind,
            span: site.into(),
            scope,
            parent: self.analysis.scopes[scope].owner,
            public,
            import,
        });
        let s = &mut self.analysis.scopes[scope];
        match kind {
            SymbolKind::Definition | SymbolKind::Import => {
                s.bindings.insert(name, id);
            }
            SymbolKind::ImportAlias => {
                s.aliases.insert(name, id);
            }
            SymbolKind::Namespace => {
                s.namespaces.insert(name, id);
            }
            SymbolKind::Property | SymbolKind::Attribute => {}
        }
        id
    }
    fn name(&mut self, scope: usize, name: &NameRef) {
        if !name.prefix.is_empty() {
            self.qualified.push((scope, name.clone()));
        }
    }
    fn expr(&mut self, scope: usize, expr: &Expr, owner: Option<usize>) {
        for (name, value) in &expr.attrs {
            self.name(scope, name);
            let id = self.symbol(
                scope,
                name.local.clone(),
                SymbolKind::Attribute,
                name.site,
                false,
                None,
            );
            if let Some(owner) = owner {
                self.attachments.push((scope, name.clone(), owner, id));
            }
            self.expr(scope, value, Some(id));
        }
        match &expr.kind {
            ExprKind::Object(stmts) => {
                let child = self.scope(
                    Some(scope),
                    ByteSpan {
                        start: expr.loc.start,
                        end: expr.end,
                    },
                    owner,
                );
                if let Some(id) = owner {
                    self.values.insert(id, child);
                }
                self.statements(child, stmts);
            }
            ExprKind::Array(items) => {
                for item in items {
                    match item {
                        Item::Value(name, value) => {
                            let id = name.as_ref().map(|n| {
                                self.name(scope, n);
                                self.symbol(
                                    scope,
                                    n.local.clone(),
                                    SymbolKind::Property,
                                    n.site,
                                    false,
                                    None,
                                )
                            });
                            self.expr(scope, value, id);
                        }
                        Item::Spread(r) => self.pending.push((scope, r.clone())),
                    }
                }
            }
            ExprKind::Ref(r) => self.pending.push((scope, r.clone())),
            ExprKind::Scalar(_) => (),
        }
    }
    fn statements(&mut self, scope: usize, statements: &[Statement]) {
        for st in statements {
            match st {
                Statement::Define {
                    name,
                    value,
                    public,
                    site,
                } => {
                    let id = self.symbol(
                        scope,
                        name.clone(),
                        SymbolKind::Definition,
                        *site,
                        *public,
                        None,
                    );
                    self.expr(scope, value, Some(id));
                }
                Statement::Namespace { name, site, uri } => {
                    let id = self.symbol(
                        scope,
                        name.clone(),
                        SymbolKind::Namespace,
                        *site,
                        false,
                        None,
                    );
                    self.analysis.namespaces.insert(id, uri.clone());
                }
                Statement::Import {
                    path,
                    alias,
                    names,
                    sites,
                    public,
                } => {
                    if let Some(alias) = alias {
                        self.symbol(
                            scope,
                            alias.clone(),
                            SymbolKind::ImportAlias,
                            sites[0],
                            *public,
                            Some(ImportTarget {
                                path: path.clone(),
                                name: None,
                            }),
                        );
                    } else {
                        for (name, site) in names.iter().zip(sites) {
                            self.symbol(
                                scope,
                                name.clone(),
                                SymbolKind::Import,
                                *site,
                                *public,
                                Some(ImportTarget {
                                    path: path.clone(),
                                    name: Some(name.clone()),
                                }),
                            );
                        }
                    }
                }
                Statement::Property { name, value, .. } | Statement::Attribute { name, value } => {
                    self.name(scope, name);
                    let kind = if matches!(st, Statement::Attribute { .. }) {
                        SymbolKind::Attribute
                    } else {
                        SymbolKind::Property
                    };
                    let id = self.symbol(scope, name.local.clone(), kind, name.site, false, None);
                    self.members
                        .push((scope, name.clone(), kind == SymbolKind::Attribute, id));
                    self.expr(scope, value, Some(id));
                }
                Statement::Spread(r) => self.pending.push((scope, r.clone())),
                Statement::Root(v) | Statement::Schema { value: Some(v), .. } => {
                    self.expr(scope, v, None)
                }
                Statement::Schema { .. } => (),
            }
        }
    }
    fn namespace(&self, scope: usize, prefix: &str) -> Option<String> {
        if prefix.is_empty() {
            return Some(String::new());
        }
        let id = self.analysis.lookup(scope, prefix, true)?;
        self.analysis.namespaces.get(&id).cloned()
    }
    fn finish(mut self) -> Analysis {
        for (scope, name, attr, id) in std::mem::take(&mut self.members) {
            if let Some(ns) = self.namespace(scope, &name.prefix) {
                self.analysis.scopes[scope]
                    .members
                    .insert((attr, ns, name.local), id);
            }
        }
        for (scope, name, owner, id) in std::mem::take(&mut self.attachments) {
            if let Some(ns) = self.namespace(scope, &name.prefix) {
                self.analysis.attached.insert((owner, ns, name.local), id);
            }
        }
        for (scope, name) in std::mem::take(&mut self.qualified) {
            let target = self.analysis.lookup(scope, &name.prefix, true);
            self.analysis.occurrences.push(Occurrence {
                span: ByteSpan {
                    start: name.site.0,
                    end: name.site.0 + name.prefix.len(),
                },
                target,
                member: None,
            });
        }
        for (scope, reference) in std::mem::take(&mut self.pending) {
            let base = if reference.alias.is_empty() {
                &reference.name
            } else {
                &reference.alias
            };
            let mut target = if reference.alias.is_empty() {
                self.analysis.lookup(scope, base, false)
            } else {
                self.analysis.alias(scope, base)
            };
            let member = (!reference.alias.is_empty()).then(|| reference.name.clone());
            self.analysis.occurrences.push(Occurrence {
                span: reference.site.into(),
                target,
                member,
            });
            for step in reference.steps {
                let (name, attr) = match step {
                    Step::Property(n) => (n, false),
                    Step::Attribute(n) => (n, true),
                    Step::Index(_) => {
                        target = None;
                        continue;
                    }
                };
                if !name.prefix.is_empty() {
                    self.analysis.occurrences.push(Occurrence {
                        span: ByteSpan {
                            start: name.site.0,
                            end: name.site.0 + name.prefix.len(),
                        },
                        target: self.analysis.lookup(scope, &name.prefix, true),
                        member: None,
                    });
                }
                let ns = self.namespace(scope, &name.prefix);
                target = target.and_then(|id| {
                    let ns = ns.as_ref()?;
                    if attr {
                        if let Some(a) =
                            self.analysis
                                .attached
                                .get(&(id, ns.clone(), name.local.clone()))
                        {
                            return Some(*a);
                        }
                    }
                    let scope = self.values.get(&id)?;
                    self.analysis.scopes[*scope]
                        .members
                        .get(&(attr, ns.clone(), name.local.clone()))
                        .copied()
                });
                self.analysis.occurrences.push(Occurrence {
                    span: name.site.into(),
                    target,
                    member: None,
                });
            }
        }
        self.analysis.value_scopes = self.values;
        self.analysis
    }
}
pub(crate) fn analyse(statements: &[Statement], length: usize) -> Analysis {
    let mut b = Builder {
        analysis: Analysis {
            symbols: vec![],
            occurrences: vec![],
            scopes: vec![],
            value_scopes: BTreeMap::new(),
            namespaces: BTreeMap::new(),
            attached: BTreeMap::new(),
        },
        pending: vec![],
        qualified: vec![],
        values: BTreeMap::new(),
        members: vec![],
        attachments: vec![],
    };
    let root = b.scope(
        None,
        ByteSpan {
            start: 0,
            end: length,
        },
        None,
    );
    b.statements(root, statements);
    b.finish()
}
