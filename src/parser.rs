use crate::{
    lexer::{Token, scan},
    native::{Kind, Result, Span, Value, at, number},
};

#[derive(Clone, Debug, Default)]
pub struct NameRef {
    pub prefix: String,
    pub local: String,
    pub site: (usize, usize),
}
#[derive(Clone, Debug)]
pub enum Step {
    Property(NameRef),
    Attribute(NameRef),
    Index(usize),
}
#[derive(Clone, Debug)]
pub struct Reference {
    pub alias: String,
    pub name: String,
    pub steps: Vec<Step>,
    pub site: (usize, usize),
}
#[derive(Clone, Debug)]
pub struct Expr {
    pub kind: ExprKind,
    pub attrs: Vec<(NameRef, Expr)>,
    pub loc: Span,
    pub end: usize,
}
#[derive(Clone, Debug)]
pub enum ExprKind {
    Scalar(Value),
    Object(Vec<Statement>),
    Array(Vec<Item>),
    Ref(Reference),
}
#[derive(Clone, Debug)]
pub enum Item {
    Value(Option<NameRef>, Expr),
    Spread(Reference),
}
#[derive(Clone, Debug)]
pub enum Statement {
    Define {
        name: String,
        value: Expr,
        public: bool,
        site: (usize, usize),
    },
    Namespace {
        name: String,
        uri: String,
        site: (usize, usize),
    },
    Import {
        path: String,
        alias: Option<String>,
        names: Vec<String>,
        public: bool,
        sites: Vec<(usize, usize)>,
    },
    Schema {
        path: Option<String>,
        value: Option<Expr>,
    },
    Property {
        name: NameRef,
        value: Expr,
        replace: bool,
    },
    Attribute {
        name: NameRef,
        value: Expr,
    },
    Spread(Reference),
    Root(Expr),
}
pub struct Parser<'a> {
    ts: &'a [Token],
    i: usize,
    depth: usize,
}
impl Parser<'_> {
    fn peek(&mut self) -> &Token {
        while self.ts[self.i].kind == "comment" {
            self.i += 1
        }
        &self.ts[self.i]
    }
    fn take(&mut self) -> Token {
        let t = self.peek().clone();
        if t.kind != "eof" {
            self.i += 1
        }
        t
    }
    fn advance(&mut self) {
        if self.peek().kind != "eof" {
            self.i += 1;
        }
    }
    fn is(&mut self, k: &str) -> bool {
        self.peek().kind == k
    }
    fn word(&mut self, w: &str) -> bool {
        let t = self.peek();
        t.kind == "id" && t.text() == w
    }
    fn accept(&mut self, k: &str) -> bool {
        if self.is(k) {
            if k != "eof" {
                self.i += 1;
            }
            true
        } else {
            false
        }
    }
    fn error(&mut self, msg: &str) -> crate::native::Error {
        let t = self.peek();
        at("KIVO_SYNTAX", "parse", msg, t.start, t.end)
    }
    fn need(&mut self, k: &str) -> Result<()> {
        if self.accept(k) {
            Ok(())
        } else {
            Err(self.error("expected token"))
        }
    }
    fn lines(&mut self) {
        while self.accept("nl") {}
    }
    fn enter(&mut self) -> Result<()> {
        self.depth += 1;
        if self.depth > crate::limits::current().nesting {
            let t = self.peek();
            return Err(at(
                "KIVO_RESOURCE",
                "parse",
                "nesting limit",
                t.start,
                t.end,
            ));
        }
        Ok(())
    }
    fn next(&self, mut i: usize) -> usize {
        while self.ts[i].kind == "comment" {
            i += 1
        }
        i
    }
    fn replacement_ahead(&mut self) -> bool {
        self.peek();
        let mut i = self.i;
        if !matches!(self.ts[i].kind, "id" | "str") {
            return false;
        }
        let qualified = self.ts[i].kind == "id";
        i = self.next(i + 1);
        if qualified && self.ts[i].kind == ":" {
            i = self.next(i + 1);
            if !matches!(self.ts[i].kind, "id" | "str") {
                return false;
            }
            i = self.next(i + 1);
        }
        self.ts[i].kind == ":="
    }
    fn named_ahead(&mut self) -> bool {
        self.peek();
        let mut i = self.i;
        if !matches!(self.ts[i].kind, "id" | "str") {
            return false;
        }
        i = self.next(i + 1);
        if self.ts[i].kind == ":" {
            i = self.next(i + 1);
            if !matches!(self.ts[i].kind, "id" | "str") {
                return false;
            }
            i = self.next(i + 1)
        }
        if self.ts[i].kind == "(" {
            let mut d = 0;
            while i < self.ts.len() - 1 {
                match self.ts[i].kind {
                    "(" => d += 1,
                    ")" => {
                        d -= 1;
                        if d == 0 {
                            i = self.next(i + 1);
                            break;
                        }
                    }
                    _ => (),
                }
                i += 1;
            }
        }
        matches!(self.ts[i].kind, "=" | "{")
    }
    fn selective(&mut self) -> bool {
        self.peek();
        let mut i = self.next(self.i + 1);
        if self.ts[i].kind != "{" {
            return false;
        }
        let mut d = 0;
        while i < self.ts.len() - 1 {
            match self.ts[i].kind {
                "{" => d += 1,
                "}" => {
                    d -= 1;
                    if d == 0 {
                        i = self.next(i + 1);
                        return self.ts[i].kind == "id" && self.ts[i].text() == "from";
                    }
                }
                _ => (),
            }
            i += 1;
        }
        false
    }
    fn name(&mut self) -> Result<NameRef> {
        let mut t = self.take();
        if !matches!(t.kind, "id" | "str") {
            return Err(at("KIVO_SYNTAX", "parse", "expected name", t.start, t.end));
        }
        if t.kind == "id" && self.accept(":") {
            let mut u = self.take();
            if !matches!(u.kind, "id" | "str") {
                return Err(at(
                    "KIVO_SYNTAX",
                    "parse",
                    "expected qualified name",
                    u.start,
                    u.end,
                ));
            }
            Ok(NameRef {
                prefix: t.take_text(),
                local: u.take_text(),
                site: (t.start, u.end),
            })
        } else {
            Ok(NameRef {
                prefix: String::new(),
                local: t.take_text(),
                site: (t.start, t.end),
            })
        }
    }
    fn reference(&mut self, start: Token) -> Result<Reference> {
        let mut t = self.take();
        if t.kind != "id" || t.start != start.end {
            return Err(at(
                "KIVO_SYNTAX",
                "parse",
                "reference must be contiguous",
                start.start,
                t.end,
            ));
        }
        let mut r = Reference {
            alias: String::new(),
            name: t.take_text(),
            steps: vec![],
            site: (t.start, t.end),
        };
        let mut end = t.end;
        if self.is(":") && self.peek().start == end {
            self.advance();
            let mut u = self.take();
            if u.kind != "id" || u.start != end + 1 {
                return Err(at(
                    "KIVO_SYNTAX",
                    "parse",
                    "invalid imported reference",
                    start.start,
                    u.end,
                ));
            }
            r.alias = r.name;
            r.name = u.take_text();
            end = u.end;
            r.site.1 = u.end;
        }
        loop {
            let t = self.peek();
            let (kind, start, stop) = (t.kind, t.start, t.end);
            if start != end || !matches!(kind, "." | "[") {
                break;
            }
            self.advance();
            if kind == "." {
                let attr = self.accept("@");
                let mut u = self.take();
                if u.kind != "id" {
                    return Err(at("KIVO_SYNTAX", "parse", "invalid selector", start, u.end));
                }
                let mut n = NameRef {
                    prefix: String::new(),
                    local: u.take_text(),
                    site: (u.start, u.end),
                };
                end = u.end;
                if self.is(":") && self.peek().start == end {
                    self.advance();
                    let mut v = self.take();
                    if !matches!(v.kind, "id" | "str") || v.start != end + 1 {
                        return Err(at("KIVO_SYNTAX", "parse", "invalid selector", start, v.end));
                    }
                    n = NameRef {
                        prefix: n.local,
                        local: v.take_text(),
                        site: (u.start, v.end),
                    };
                    end = v.end;
                }
                r.steps.push(if attr {
                    Step::Attribute(n)
                } else {
                    Step::Property(n)
                });
            } else {
                let attr = self.accept("@");
                let mut u = self.take();
                if u.start != stop + usize::from(attr) {
                    return Err(at(
                        "KIVO_SYNTAX",
                        "parse",
                        "selector must be contiguous",
                        start,
                        u.end,
                    ));
                }
                let step =
                    if attr && u.kind == "str" {
                        Step::Attribute(NameRef {
                            prefix: String::new(),
                            local: u.take_text(),
                            site: (u.start, u.end),
                        })
                    } else if !attr && u.kind == "str" {
                        Step::Property(NameRef {
                            prefix: String::new(),
                            local: u.take_text(),
                            site: (u.start, u.end),
                        })
                    } else if !attr
                        && u.kind == "num"
                        && (u.raw == "0" || !u.raw.starts_with('0'))
                        && u.raw.bytes().all(|b| b.is_ascii_digit())
                    {
                        Step::Index(u.raw.parse().map_err(|_| {
                            at("KIVO_SYNTAX", "parse", "index limit", u.start, u.end)
                        })?)
                    } else {
                        return Err(at(
                            "KIVO_SYNTAX",
                            "parse",
                            "invalid selector",
                            u.start,
                            u.end,
                        ));
                    };
                let close = self.take();
                if close.kind != "]" || close.start != u.end {
                    return Err(at(
                        "KIVO_SYNTAX",
                        "parse",
                        "invalid selector closing",
                        start,
                        close.end,
                    ));
                }
                end = close.end;
                r.steps.push(step);
            }
        }
        Ok(r)
    }
    fn boundary(&mut self, ends: &str) -> Result<()> {
        let mut had = false;
        while self.accept("nl") {
            had = true
        }
        let t = self.peek();
        if t.kind.len() == 1 && ends.contains(t.kind) {
            self.advance();
            had = true;
            self.lines()
        }
        if had {
            Ok(())
        } else {
            Err(self.error("expected separator"))
        }
    }
    fn attrs(&mut self) -> Result<Vec<(NameRef, Expr)>> {
        self.need("(")?;
        self.enter()?;
        self.lines();
        let mut out = vec![];
        while !self.is(")") {
            self.need("@")?;
            let n = self.name()?;
            let nested = if self.is("(") { self.attrs()? } else { vec![] };
            self.need("=")?;
            let mut v = self.value()?;
            v.attrs.splice(0..0, nested);
            out.push((n, v));
            if !self.is(")") {
                self.boundary(",")?
            }
        }
        if out.is_empty() {
            return Err(self.error("empty attribute list"));
        }
        self.advance();
        self.depth -= 1;
        Ok(out)
    }
    fn value(&mut self) -> Result<Expr> {
        let attrs = if self.is("(") { self.attrs()? } else { vec![] };
        let mut t = self.take();
        let loc = Span {
            start: t.start,
            end: t.end,
        };
        let kind = match t.kind {
            "{" => {
                self.enter()?;
                let ss = self.statements("}", false)?;
                self.need("}")?;
                self.depth -= 1;
                ExprKind::Object(ss)
            }
            "[" => {
                self.enter()?;
                self.lines();
                let mut items = vec![];
                while !self.is("]") {
                    if self.is("...") {
                        let u = self.take();
                        items.push(Item::Spread(self.reference(u)?));
                    } else if self.named_ahead() {
                        let n = self.name()?;
                        let a = if self.is("(") { self.attrs()? } else { vec![] };
                        self.accept("=");
                        let mut v = self.value()?;
                        v.attrs.splice(0..0, a);
                        items.push(Item::Value(Some(n), v));
                    } else {
                        items.push(Item::Value(None, self.value()?))
                    }
                    if !self.is("]") {
                        self.boundary(",")?
                    }
                }
                self.advance();
                self.depth -= 1;
                ExprKind::Array(items)
            }
            "$" => ExprKind::Ref(self.reference(t)?),
            "str" | "multi" => ExprKind::Scalar(Value::string(t.take_text())),
            "num" => ExprKind::Scalar(Value::new(Kind::Number(number(&t.raw)?))),
            "id" => ExprKind::Scalar(Value::new(match t.text() {
                "true" => Kind::Boolean(true),
                "false" => Kind::Boolean(false),
                "null" => Kind::Null,
                _ => return Err(at("KIVO_SYNTAX", "parse", "expected value", t.start, t.end)),
            })),
            _ => return Err(at("KIVO_SYNTAX", "parse", "expected value", t.start, t.end)),
        };
        let end = self.ts[self.i.saturating_sub(1)].end;
        Ok(Expr {
            kind,
            attrs,
            loc,
            end,
        })
    }
    fn statements(&mut self, end: &str, root: bool) -> Result<Vec<Statement>> {
        let mut out = vec![];
        self.lines();
        let mut output = false;
        while !self.is(end) {
            let t = self.peek();
            if t.kind == "eof" {
                return Err(self.error("unexpected end"));
            }
            let next = &self.ts[self.next(self.i + 1)];
            let public_declaration =
                next.kind == "id" && matches!(next.text(), "define" | "import");
            let mut public = false;
            if root && self.word("pub") && public_declaration {
                self.advance();
                public = true;
            }
            let t = self.peek();
            let (start, stop) = (t.start, t.end);
            let next = self.ts[self.next(self.i + 1)].kind;
            let st = if self.word("define") && next == "id" {
                self.advance();
                let mut name_token = self.take();
                let site = (name_token.start, name_token.end);
                let name = name_token.take_text();
                if !self.accept("=") && !self.is("{") {
                    return Err(self.error("expected definition value"));
                }
                Statement::Define {
                    name,
                    value: self.value()?,
                    public,
                    site,
                }
            } else if self.word("namespace") && next == "id" {
                self.advance();
                let mut name_token = self.take();
                let site = (name_token.start, name_token.end);
                let name = name_token.take_text();
                self.need("=")?;
                let mut u = self.take();
                if u.kind != "str" {
                    return Err(at("KIVO_SYNTAX", "parse", "expected URI", u.start, u.end));
                }
                Statement::Namespace {
                    name,
                    uri: u.take_text(),
                    site,
                }
            } else if self.word("import") && (next == "str" || next == "{" && self.selective()) {
                self.advance();
                let mut names = vec![];
                let mut sites = vec![];
                if self.accept("{") {
                    loop {
                        let mut n = self.take();
                        if n.kind != "id" {
                            return Err(at(
                                "KIVO_SYNTAX",
                                "parse",
                                "expected imported name",
                                n.start,
                                n.end,
                            ));
                        }
                        sites.push((n.start, n.end));
                        names.push(n.take_text());
                        if !self.accept(",") {
                            break;
                        }
                    }
                    self.need("}")?;
                    if !self.word("from") {
                        return Err(self.error("expected from"));
                    }
                    self.advance();
                }
                let mut p = self.take();
                if p.kind != "str" {
                    return Err(at(
                        "KIVO_SYNTAX",
                        "parse",
                        "expected import path",
                        p.start,
                        p.end,
                    ));
                }
                let alias = if names.is_empty() {
                    if public || !self.word("as") {
                        return Err(self.error("expected selective export or alias"));
                    }
                    self.advance();
                    let mut a = self.take();
                    if a.kind != "id" {
                        return Err(at("KIVO_SYNTAX", "parse", "expected alias", a.start, a.end));
                    }
                    sites.push((a.start, a.end));
                    Some(a.take_text())
                } else {
                    None
                };
                Statement::Import {
                    path: p.take_text(),
                    alias,
                    names,
                    public,
                    sites,
                }
            } else if root && self.word("schema") && matches!(next, "{" | "str") {
                self.advance();
                if self.is("str") {
                    Statement::Schema {
                        path: Some(self.take().take_text()),
                        value: None,
                    }
                } else {
                    Statement::Schema {
                        path: None,
                        value: Some(self.value()?),
                    }
                }
            } else if self.is("...") {
                let u = self.take();
                Statement::Spread(self.reference(u)?)
            } else if !root && self.accept("@") {
                let name = self.name()?;
                let a = if self.is("(") { self.attrs()? } else { vec![] };
                self.need("=")?;
                let mut value = self.value()?;
                value.attrs.splice(0..0, a);
                Statement::Attribute { name, value }
            } else if self.word("override") && matches!(next, "id" | "str") {
                self.advance();
                let name = self.name()?;
                self.need("=")?;
                output = true;
                Statement::Property {
                    name,
                    value: self.value()?,
                    replace: true,
                }
            } else if self.replacement_ahead() {
                let name = self.name()?;
                self.need(":=")?;
                output = true;
                Statement::Property {
                    name,
                    value: self.value()?,
                    replace: true,
                }
            } else if self.named_ahead() {
                let name = self.name()?;
                let a = if self.is("(") { self.attrs()? } else { vec![] };
                self.accept("=");
                let mut value = self.value()?;
                value.attrs.splice(0..0, a);
                output = true;
                Statement::Property {
                    name,
                    value,
                    replace: false,
                }
            } else if root && !output && out.iter().all(|s| !matches!(s, Statement::Spread(_))) {
                let value = self.value()?;
                self.lines();
                if !self.is(end) {
                    return Err(self.error("unexpected root content"));
                }
                out.push(Statement::Root(value));
                break;
            } else {
                return Err(at(
                    "KIVO_SYNTAX",
                    "parse",
                    "expected declaration",
                    start,
                    stop,
                ));
            };
            if matches!(st, Statement::Spread(_)) {
                output = true
            }
            out.push(st);
            if !self.is(end) {
                self.boundary(if root { ";" } else { ",;" })?
            }
        }
        Ok(out)
    }
}
pub fn parse(bytes: &[u8]) -> Result<(Vec<Token>, Vec<Statement>)> {
    let ts = scan(bytes)?;
    let mut p = Parser {
        ts: &ts,
        i: 0,
        depth: 0,
    };
    let ss = p.statements("eof", true)?;
    Ok((ts, ss))
}
