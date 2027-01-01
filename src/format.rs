use crate::{
    lexer::Token,
    native::{Result, fail},
    parser::parse,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FormatMode {
    Standard,
    Inline,
    Compact,
}
fn open(k: &str) -> bool {
    matches!(k, "{" | "[" | "(")
}
fn close(k: &str) -> bool {
    matches!(k, "}" | "]" | ")")
}
fn line(t: &Token) -> bool {
    t.kind == "comment" && (t.raw.starts_with("//") || t.raw.starts_with('#'))
}
fn newline(s: &mut String, d: usize, n: usize) {
    s.push_str(&"\n".repeat(n));
    s.push_str(&"    ".repeat(d))
}
pub fn format(bytes: &[u8], mode: FormatMode) -> Result<String> {
    let (tokens, _) = parse(bytes)?;
    let data = std::str::from_utf8(bytes).unwrap();
    let ts: Vec<_> = tokens
        .iter()
        .enumerate()
        .filter(|(_, t)| !matches!(t.kind, "nl" | "eof" | "comment" | "," | ";"))
        .collect();
    let mut multi = vec![false; ts.len()];
    let mut selector = vec![false; ts.len()];
    let mut path = false;
    let mut opens = vec![];
    for (i, (idx, t)) in ts.iter().enumerate() {
        if i > 0 && ts[i - 1].1.end != t.start {
            path = false
        }
        if matches!(t.kind, "$" | "...") {
            path = true
        } else if path {
            match t.kind {
                "[" => selector[i] = true,
                "]" | "." | "@" | ":" | "id" | "str" | "num" => (),
                _ => path = false,
            }
        }
        if open(t.kind) {
            opens.push(i)
        }
        if close(t.kind) {
            if let Some(j) = opens.pop() {
                let begin = ts[j].0;
                // Selective import lists do not admit line separators.
                let import_list = ts[j].1.kind == "{"
                    && j > 0
                    && ts[j - 1].1.kind == "id"
                    && ts[j - 1].1.text() == "import"
                    && ts
                        .get(i + 1)
                        .is_some_and(|(_, next)| next.kind == "id" && next.text() == "from")
                    && ts.get(i + 2).is_some_and(|(_, next)| next.kind == "str");
                multi[j] = !selector[j]
                    && !import_list
                    && (mode == FormatMode::Standard
                        || mode == FormatMode::Inline
                            && tokens[begin + 1..*idx].iter().any(|x| {
                                x.kind == "multi"
                                    || line(x)
                                    || x.kind == "comment" && x.raw.contains('\n')
                            }));
            }
        }
    }
    #[allow(clippy::too_many_arguments)]
    fn comments(
        out: &mut String,
        data: &str,
        ts: &[Token],
        start: usize,
        end: usize,
        depth: usize,
        force: bool,
        mode: FormatMode,
    ) {
        let mut cursor = start;
        let mut wrote = false;
        for c in ts.iter().filter(|t| t.kind == "comment") {
            let gap = &data[cursor..c.start];
            let lines = gap.bytes().filter(|b| *b == b'\n').count();
            if lines > 0 {
                if cursor != start || !out.is_empty() {
                    newline(out, depth, lines)
                }
            } else if !out.is_empty() && (!gap.is_empty() || mode != FormatMode::Compact) {
                out.push(' ')
            }
            out.push_str(&c.raw);
            cursor = c.end;
            wrote = true;
        }
        if !wrote {
            return;
        }
        let lines = data[cursor..end].bytes().filter(|b| *b == b'\n').count();
        if lines > 0 || force {
            newline(out, depth, lines.max(1))
        } else if end < data.len() {
            out.push(' ')
        }
    }
    let mut out = String::new();
    if ts.is_empty() {
        comments(&mut out, data, &tokens, 0, data.len(), 0, false, mode);
        if !out.ends_with('\n') {
            out.push('\n')
        }
        return Ok(out);
    }
    comments(
        &mut out,
        data,
        &tokens[..ts[0].0],
        0,
        ts[0].1.start,
        0,
        false,
        mode,
    );
    let mut stack: Vec<bool> = vec![];
    for (i, (_, t)) in ts.iter().enumerate() {
        if i > 0 {
            let (pi, p) = ts[i - 1];
            let (ti, _) = ts[i];
            let gap = &tokens[pi + 1..ti];
            let boundary = gap.iter().any(|g| matches!(g.kind, "nl" | "," | ";"));
            let has_comments = gap.iter().any(|g| g.kind == "comment");
            let depth = stack.len() - usize::from(close(t.kind) && !stack.is_empty());
            let m = stack.last().copied().unwrap_or(false);
            let items = !open(p.kind) && !close(t.kind);
            if has_comments {
                if boundary && items {
                    if !stack.is_empty() {
                        out.push(',')
                    } else if mode == FormatMode::Compact && !gap.iter().any(line) {
                        out.push(';')
                    }
                }
                let force = m && (open(p.kind) || close(t.kind) || boundary)
                    || stack.is_empty() && boundary && mode != FormatMode::Compact;
                comments(&mut out, data, gap, p.end, t.start, depth, force, mode);
            } else if close(t.kind) {
                if !open(p.kind) && m {
                    newline(&mut out, depth, 1)
                }
            } else if open(p.kind) {
                if m {
                    newline(&mut out, depth, 1)
                }
            } else if boundary {
                if depth == 0 {
                    if mode == FormatMode::Compact {
                        out.push(';')
                    } else {
                        newline(&mut out, 0, 1)
                    }
                } else {
                    out.push(',');
                    if m {
                        newline(&mut out, depth, 1)
                    } else if mode != FormatMode::Compact {
                        out.push(' ')
                    }
                }
            } else {
                let space = if t.kind == "[" && selector[i] {
                    false
                } else if matches!(t.kind, "=" | ":=" | "(" | "{" | "[")
                    || matches!(p.kind, "=" | ":=")
                {
                    mode != FormatMode::Compact
                } else {
                    !matches!(t.kind, ":" | ".") && !matches!(p.kind, ":" | "." | "@" | "$" | "...")
                };
                if space {
                    out.push(' ')
                }
            }
        }
        if close(t.kind) {
            stack.pop();
        }
        out.push_str(&t.raw);
        if open(t.kind) {
            stack.push(multi[i])
        }
    }
    let (last, t) = ts[ts.len() - 1];
    comments(
        &mut out,
        data,
        &tokens[last + 1..],
        t.end,
        data.len(),
        0,
        false,
        mode,
    );
    if !out.ends_with('\n') {
        out.push('\n')
    }
    if out.len() > crate::limits::current().expansion_bytes {
        return Err(fail("KIVO_RESOURCE", "format", "output limit"));
    }
    Ok(out)
}
