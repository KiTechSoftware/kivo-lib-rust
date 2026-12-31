use crate::{
    lexer::{scan, Token},
    native::{at, number, Kind, Result, Value},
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
    pub loc: Token,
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
pub struct Parser {
    ts: Vec<Token>,
    i: usize,
    depth: usize,
}
impl Parser {
    fn peek(&mut self) -> Token {
        while self.ts[self.i].kind == "comment" {
            self.i += 1
        }
        self.ts[self.i].clone()
    }
    fn take(&mut self) -> Token {
        let t = self.peek();
        if t.kind != "eof" {
            self.i += 1
        }
        t
    }
    fn is(&mut self, k: &str) -> bool {
        self.peek().kind == k
    }
    fn word(&mut self, w: &str) -> bool {
        let t = self.peek();
        t.kind == "id" && t.text == w
    }
    fn accept(&mut self, k: &str) -> bool {
        if self.is(k) {
            self.take();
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
                        return self.ts[i].kind == "id" && self.ts[i].text == "from";
                    }
                }
                _ => (),
            }
            i += 1;
        }
        false
    }
    fn name(&mut self) -> Result<NameRef> {
        let t = self.take();
        if !matches!(t.kind, "id" | "str") {
            return Err(at("KIVO_SYNTAX", "parse", "expected name", t.start, t.end));
        }
        if t.kind == "id" && self.accept(":") {
            let u = self.take();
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
                prefix: t.text,
                local: u.text,
                site: (t.start, u.end),
            })
        } else {
            Ok(NameRef {
                prefix: String::new(),
                local: t.text,
                site: (t.start, t.end),
            })
        }
    }
    fn reference(&mut self, start: Token) -> Result<Reference> {
        let t = self.take();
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
            name: t.text,
            steps: vec![],
            site: (t.start, t.end),
        };
        let mut end = t.end;
        if self.is(":") && self.peek().start == end {
            self.take();
            let u = self.take();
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
            r.name = u.text;
            end = u.end;
            r.site.1 = u.end;
        }
        loop {
            let t = self.peek();
            if t.start != end || !matches!(t.kind, "." | "[") {
                break;
            }
            self.take();
            if t.kind == "." {
                let attr = self.accept("@");
                let u = self.take();
                if u.kind != "id" {
                    return Err(at(
                        "KIVO_SYNTAX",
                        "parse",
                        "invalid selector",
                        t.start,
                        u.end,
                    ));
                }
                let mut n = NameRef {
                    prefix: String::new(),
                    local: u.text,
                    site: (u.start, u.end),
                };
                end = u.end;
                if self.is(":") && self.peek().start == end {
                    self.take();
                    let v = self.take();
                    if !matches!(v.kind, "id" | "str") || v.start != end + 1 {
                        return Err(at(
                            "KIVO_SYNTAX",
                            "parse",
                            "invalid selector",
                            t.start,
                            v.end,
                        ));
                    }
                    n = NameRef {
                        prefix: n.local,
                        local: v.text,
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
                let u = self.take();
                if u.start != t.end + usize::from(attr) {
                    return Err(at(
                        "KIVO_SYNTAX",
                        "parse",
                        "selector must be contiguous",
                        t.start,
                        u.end,
                    ));
                }
                let step =
                    if attr && u.kind == "str" {
                        Step::Attribute(NameRef {
                            prefix: String::new(),
                            local: u.text,
                            site: (u.start, u.end),
                        })
                    } else if !attr && u.kind == "str" {
                        Step::Property(NameRef {
                            prefix: String::new(),
                            local: u.text,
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
                        t.start,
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
            self.take();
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
        self.take();
        self.depth -= 1;
        Ok(out)
    }
    fn value(&mut self) -> Result<Expr> {
        let attrs = if self.is("(") { self.attrs()? } else { vec![] };
        let t = self.take();
        let loc = t.clone();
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
                self.take();
                self.depth -= 1;
                ExprKind::Array(items)
            }
            "$" => ExprKind::Ref(self.reference(t)?),
            "str" | "multi" => ExprKind::Scalar(Value::string(t.text)),
            "num" => ExprKind::Scalar(Value::new(Kind::Number(number(&t.raw)?))),
            "id" => ExprKind::Scalar(Value::new(match t.text.as_str() {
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
            let next = self.ts[self.next(self.i + 1)].clone();
            let mut public = false;
            if root
                && self.word("pub")
                && next.kind == "id"
                && matches!(next.text.as_str(), "define" | "import")
            {
                self.take();
                public = true;
            }
            let t = self.peek();
            let next = self.ts[self.next(self.i + 1)].clone();
            let st = if self.word("define") && next.kind == "id" {
                self.take();
                let name_token = self.take();
                let site = (name_token.start, name_token.end);
                let name = name_token.text;
                if !self.accept("=") && !self.is("{") {
                    return Err(self.error("expected definition value"));
                }
                Statement::Define {
                    name,
                    value: self.value()?,
                    public,
                    site,
                }
            } else if self.word("namespace") && next.kind == "id" {
                self.take();
                let name_token = self.take();
                let site = (name_token.start, name_token.end);
                let name = name_token.text;
                self.need("=")?;
                let u = self.take();
                if u.kind != "str" {
                    return Err(at("KIVO_SYNTAX", "parse", "expected URI", u.start, u.end));
                }
                Statement::Namespace {
                    name,
                    uri: u.text,
                    site,
                }
            } else if self.word("import")
                && (next.kind == "str" || next.kind == "{" && self.selective())
            {
                self.take();
                let mut names = vec![];
                let mut sites = vec![];
                if self.accept("{") {
                    loop {
                        let n = self.take();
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
                        names.push(n.text);
                        if !self.accept(",") {
                            break;
                        }
                    }
                    self.need("}")?;
                    if !self.word("from") {
                        return Err(self.error("expected from"));
                    }
                    self.take();
                }
                let p = self.take();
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
                    self.take();
                    let a = self.take();
                    if a.kind != "id" {
                        return Err(at("KIVO_SYNTAX", "parse", "expected alias", a.start, a.end));
                    }
                    sites.push((a.start, a.end));
                    Some(a.text)
                } else {
                    None
                };
                Statement::Import {
                    path: p.text,
                    alias,
                    names,
                    public,
                    sites,
                }
            } else if root && self.word("schema") && matches!(next.kind, "{" | "str") {
                self.take();
                if self.is("str") {
                    Statement::Schema {
                        path: Some(self.take().text),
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
            } else if self.word("override") && matches!(next.kind, "id" | "str") {
                self.take();
                let name = self.name()?;
                self.need("=")?;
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
                    t.start,
                    t.end,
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
        ts: ts.clone(),
        i: 0,
        depth: 0,
    };
    let ss = p.statements("eof", true)?;
    Ok((ts, ss))
}
