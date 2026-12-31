//! Incremental I/O for independent root Kivo fields and array elements.
use super::*;
use std::collections::VecDeque;
use std::io::{BufReader, BufWriter};

fn io_error(e: std::io::Error) -> crate::Error {
    error(&e.to_string())
}

// Count lexical tokens without allocating the general lexer's token objects.
// The ordinary parser still validates each part before it is delivered.
fn token_count(bytes: &[u8]) -> usize {
    let mut i = 0;
    let mut count = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if b.is_ascii_whitespace() {
            i += 1;
            continue;
        }
        if b == b'#' || bytes[i..].starts_with(b"//") {
            while i < bytes.len() && !matches!(bytes[i], b'\n' | b'\r') {
                i += 1;
            }
            continue;
        }
        if bytes[i..].starts_with(b"/*") {
            i += 2;
            let mut depth = 1;
            while i < bytes.len() && depth != 0 {
                if bytes[i..].starts_with(b"/*") {
                    depth += 1;
                    i += 2;
                } else if bytes[i..].starts_with(b"*/") {
                    depth -= 1;
                    i += 2;
                } else {
                    i += 1;
                }
            }
            continue;
        }
        count += 1;
        if matches!(b, b'"' | b'\'') {
            let triple = bytes.get(i..i + 3).is_some_and(|s| s == [b, b, b]);
            i += if triple { 3 } else { 1 };
            while i < bytes.len() {
                if b == b'"' && bytes[i] == b'\\' {
                    i = (i + 2).min(bytes.len());
                } else if bytes[i] == b
                    && (!triple || bytes.get(i..i + 3).is_some_and(|s| s == [b, b, b]))
                {
                    i += if triple { 3 } else { 1 };
                    break;
                } else {
                    i += 1;
                }
            }
        } else if bytes[i..].starts_with(b"...") {
            i += 3;
        } else if b.is_ascii_alphabetic() || b == b'_' || !b.is_ascii() {
            i += 1;
            while i < bytes.len()
                && (bytes[i].is_ascii_alphanumeric()
                    || matches!(bytes[i], b'_' | b'-')
                    || !bytes[i].is_ascii())
            {
                i += 1;
            }
        } else if b.is_ascii_digit() || matches!(b, b'+' | b'-') {
            i += 1;
            while i < bytes.len()
                && (bytes[i].is_ascii_alphanumeric() || b"_.+-".contains(&bytes[i]))
            {
                i += 1;
            }
        } else {
            i += 1;
        }
    }
    count
}
/// Write independent values as a compact root array, buffering only one
/// element at a time. An I/O or serialization error can leave partial output.
pub fn write_sequence<W, I>(writer: W, values: I) -> Result<()>
where
    W: Write,
    I: IntoIterator,
    I::Item: Serialize,
{
    budgeted(|| {
        let mut writer = BufWriter::new(writer);
        let limit = crate::limits::current().expansion_bytes;
        if limit < 3 {
            return Err(fail("KIVO_RESOURCE", "format", "output limit"));
        }
        let mut written = 1usize;
        writer.write_all(b"[").map_err(io_error)?;
        for (index, value) in values.into_iter().enumerate() {
            // The array wrapper gives scalar and object elements the same
            // spelling they have inside a document.
            let text = to_compact_string(&[value])?;
            let element = text
                .strip_prefix('[')
                .and_then(|s| s.strip_suffix("]\n"))
                .ok_or_else(|| error("element requires document-wide formatting"))?;
            written = written.saturating_add(element.len() + usize::from(index != 0));
            if written.saturating_add(2) > limit {
                return Err(fail("KIVO_RESOURCE", "format", "output limit"));
            }
            if index != 0 {
                writer.write_all(b",").map_err(io_error)?;
            }
            writer.write_all(element.as_bytes()).map_err(io_error)?;
        }
        writer.write_all(b"]\n").map_err(io_error)?;
        writer.flush().map_err(io_error)
    })
}

struct Input<R> {
    reader: BufReader<R>,
    look: VecDeque<u8>,
    count: usize,
    limit: usize,
}
impl<R: Read> Input<R> {
    fn peek(&mut self, offset: usize) -> Result<Option<u8>> {
        while self.look.len() <= offset {
            let mut byte = [0];
            match self.reader.read(&mut byte) {
                Ok(0) => return Ok(None),
                Ok(_) => self.look.push_back(byte[0]),
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(io_error(e)),
            }
        }
        Ok(self.look.get(offset).copied())
    }
    fn take(&mut self) -> Result<Option<u8>> {
        let b = self.peek(0)?;
        if b.is_some() {
            self.look.pop_front();
            self.count += 1;
            if self.count > self.limit {
                return Err(fail("KIVO_RESOURCE", "lex", "source limit"));
            }
        }
        Ok(b)
    }
    fn append(&mut self, out: &mut Vec<u8>) -> Result<()> {
        out.push(
            self.take()?
                .ok_or_else(|| error("unexpected end of array"))?,
        );
        Ok(())
    }
}

#[derive(Clone, Copy)]
enum Mode {
    Normal,
    String { quote: u8, triple: bool },
    Line,
    Block(usize),
}

/// Read a root array incrementally and call `consume` for each element.
/// Elements must resolve independently. The callback may have run before a
/// later syntax, resource or I/O error is discovered.
pub fn read_sequence<R, T, F>(reader: R, mut consume: F) -> Result<()>
where
    R: Read,
    T: DeserializeOwned,
    F: FnMut(T) -> Result<()>,
{
    read_parts(reader, true, |part| {
        if part.iter().any(|b| matches!(b, 0x0b | 0x0c | b'\r')) {
            let mut wrapped = b"[".to_vec();
            wrapped.extend_from_slice(part);
            wrapped.extend_from_slice(b"\n]");
            let values: Vec<T> = from_slice(&wrapped)?;
            let empty = values.is_empty();
            for value in values {
                consume(value)?;
            }
            return Ok(empty);
        }
        let original = part;
        let part = part.trim_ascii();
        if part.is_empty() {
            crate::lexer::scan(original)?;
            return Ok(true);
        }
        // Parse ordinary values as roots. Named elements and comments retain
        // the general array parser's behavior.
        let scalar = matches!(part[0], b'{' | b'[' | b'"' | b'\'' | b'-' | b'0'..=b'9')
            || matches!(part, b"true" | b"false" | b"null");
        if scalar && !part.contains(&b'#') && !part.contains(&b'/') {
            let mut source = part.to_vec();
            if crate::limits::current() == crate::Limits::default() {
                source.push(b'\n');
            }
            consume(from_slice(&source)?)?;
            return Ok(false);
        }
        let mut wrapped = Vec::with_capacity(part.len() + 3);
        wrapped.push(b'[');
        wrapped.extend_from_slice(part);
        if part.contains(&b'#') || part.windows(2).any(|s| s == b"//") {
            wrapped.push(b'\n');
        }
        wrapped.push(b']');
        let values: Vec<T> = from_slice(&wrapped)?;
        let empty = values.is_empty();
        for value in values {
            consume(value)?;
        }
        Ok(empty)
    })
}

/// Write independent root properties in iterator order. Duplicate names are
/// rejected. A failure can leave partial output.
pub fn write_fields<W, I, K, V>(writer: W, fields: I) -> Result<()>
where
    W: Write,
    I: IntoIterator<Item = (K, V)>,
    K: AsRef<str>,
    V: Serialize,
{
    struct Field<'a, V>(&'a str, &'a V);
    impl<V: Serialize> Serialize for Field<'_, V> {
        fn serialize<S: ser::Serializer>(
            &self,
            serializer: S,
        ) -> std::result::Result<S::Ok, S::Error> {
            let mut map = serializer.serialize_map(Some(1))?;
            map.serialize_entry(self.0, self.1)?;
            map.end()
        }
    }
    budgeted(|| {
        let mut writer = BufWriter::new(writer);
        let mut names = std::collections::HashSet::new();
        let mut written = 0usize;
        let limit = crate::limits::current().expansion_bytes;
        for (key, value) in fields {
            if !names.insert(key.as_ref().to_owned()) {
                return Err(error("duplicate map key"));
            }
            let text = to_compact_string(&Field(key.as_ref(), &value))?;
            written = written.saturating_add(text.len());
            if written > limit {
                return Err(fail("KIVO_RESOURCE", "format", "output limit"));
            }
            writer.write_all(text.as_bytes()).map_err(io_error)?;
        }
        if written == 0 {
            if limit < 3 {
                return Err(fail("KIVO_RESOURCE", "format", "output limit"));
            }
            writer.write_all(b"{}\n").map_err(io_error)?;
        }
        writer.flush().map_err(io_error)
    })
}

/// Read independent root properties incrementally. Document-wide declarations
/// and references across properties require the ordinary document reader.
pub fn read_fields<R, T, F>(reader: R, mut consume: F) -> Result<()>
where
    R: Read,
    T: DeserializeOwned,
    F: FnMut(String, T) -> Result<()>,
{
    let mut names = std::collections::HashSet::new();
    read_parts(reader, false, |part| {
        if token_count(part) == 0 {
            crate::lexer::scan(part)?;
            return Ok(true);
        }
        let fields: BTreeMap<String, T> = from_slice(part)?;
        if fields.is_empty() && std::str::from_utf8(part).is_ok_and(|s| s.trim() == "{}") {
            return Ok(true);
        }
        if fields.len() != 1 {
            return Err(error("expected one independent root property"));
        }
        let (name, value) = fields.into_iter().next().unwrap();
        if !names.insert(name.clone()) {
            return Err(error("duplicate map key"));
        }
        consume(name, value)?;
        Ok(false)
    })
}

fn read_parts<R, F>(reader: R, array: bool, mut consume: F) -> Result<()>
where
    R: Read,
    F: FnMut(&[u8]) -> Result<bool>,
{
    budgeted(|| {
        let limits = crate::limits::current();
        let mut input = Input {
            reader: BufReader::new(reader),
            look: VecDeque::new(),
            count: 0,
            limit: limits.source_bytes.min(limits.aggregate_bytes),
        };
        if array {
            let mut prefix = Vec::new();
            if input.peek(0)? == Some(0xef)
                && input.peek(1)? == Some(0xbb)
                && input.peek(2)? == Some(0xbf)
            {
                for _ in 0..3 {
                    input.append(&mut prefix)?;
                }
            }
            let mut trivia = Mode::Normal;
            while let Some(b) = input.peek(0)? {
                match trivia {
                    Mode::Normal if matches!(b, b' ' | b'\t' | b'\n' | b'\r') => {
                        input.append(&mut prefix)?
                    }
                    Mode::Normal if b == b'#' || (b == b'/' && input.peek(1)? == Some(b'/')) => {
                        input.append(&mut prefix)?;
                        trivia = Mode::Line;
                    }
                    Mode::Normal if b == b'/' && input.peek(1)? == Some(b'*') => {
                        input.append(&mut prefix)?;
                        input.append(&mut prefix)?;
                        trivia = Mode::Block(1);
                    }
                    Mode::Line => {
                        input.append(&mut prefix)?;
                        if matches!(b, b'\n' | b'\r') {
                            trivia = Mode::Normal;
                        }
                    }
                    Mode::Block(depth) if b == b'/' && input.peek(1)? == Some(b'*') => {
                        if depth >= limits.comment_depth {
                            return Err(fail("KIVO_RESOURCE", "lex", "comment depth"));
                        }
                        input.append(&mut prefix)?;
                        input.append(&mut prefix)?;
                        trivia = Mode::Block(depth + 1);
                    }
                    Mode::Block(depth) if b == b'*' && input.peek(1)? == Some(b'/') => {
                        input.append(&mut prefix)?;
                        input.append(&mut prefix)?;
                        trivia = if depth == 1 {
                            Mode::Normal
                        } else {
                            Mode::Block(depth - 1)
                        };
                    }
                    Mode::Block(_) => input.append(&mut prefix)?,
                    _ => break,
                }
            }
            crate::lexer::scan(&prefix)?;
            if input.take()? != Some(b'[') {
                return Err(error("expected a root array"));
            }
        }
        let mut buf = Vec::new();
        let mut closers = Vec::new();
        let mut mode = Mode::Normal;
        let mut tokens = if array { 2usize } else { 0 };
        let mut after_array_value = false;
        loop {
            let Some(b) = input.peek(0)? else {
                if array || !matches!(mode, Mode::Normal | Mode::Line) {
                    return Err(error("unexpected end of document"));
                }
                if !buf.is_empty() {
                    std::str::from_utf8(&buf).map_err(|_| error("invalid UTF-8"))?;
                    tokens = tokens.saturating_add(token_count(&buf));
                    if tokens > limits.tokens || tokens > limits.aggregate_tokens {
                        return Err(fail("KIVO_RESOURCE", "lex", "token limit"));
                    }
                    consume(&buf)?;
                }
                return Ok(());
            };
            let delimiter = closers.is_empty()
                && if array {
                    matches!(b, b',' | b']' | b'\n')
                } else {
                    matches!(b, b'\n' | b';')
                };
            match mode {
                Mode::Normal if delimiter => {
                    input.take()?;
                    if b == b'\n' && buf.last() == Some(&b'\r') {
                        buf.pop();
                    }
                    std::str::from_utf8(&buf).map_err(|_| error("invalid UTF-8"))?;
                    tokens = tokens
                        .saturating_add(token_count(&buf))
                        .saturating_add(usize::from(matches!(b, b',' | b';')));
                    if tokens > limits.tokens || tokens > limits.aggregate_tokens {
                        return Err(fail("KIVO_RESOURCE", "lex", "token limit"));
                    }
                    let empty = consume(&buf)?;
                    if array && b == b',' && empty && !after_array_value {
                        return Err(error("empty array element"));
                    }
                    if array && !empty {
                        after_array_value = b == b'\n';
                    }
                    if b == b',' {
                        after_array_value = false;
                    }
                    buf.clear();
                    if array && b == b']' {
                        break;
                    }
                }
                Mode::Normal => {
                    if matches!(b, b'"' | b'\'') {
                        let triple = input.peek(1)? == Some(b) && input.peek(2)? == Some(b);
                        input.append(&mut buf)?;
                        if triple {
                            input.append(&mut buf)?;
                            input.append(&mut buf)?;
                        }
                        mode = Mode::String { quote: b, triple };
                    } else if b == b'#' || (b == b'/' && input.peek(1)? == Some(b'/')) {
                        input.append(&mut buf)?;
                        mode = Mode::Line;
                    } else if b == b'/' && input.peek(1)? == Some(b'*') {
                        input.append(&mut buf)?;
                        input.append(&mut buf)?;
                        mode = Mode::Block(1);
                    } else {
                        match b {
                            b'[' => closers.push(b']'),
                            b'{' => closers.push(b'}'),
                            b'(' => closers.push(b')'),
                            b']' | b'}' | b')' if closers.pop() != Some(b) => {
                                return Err(error("mismatched array delimiter"));
                            }
                            _ => (),
                        }
                        if closers.len() > limits.nesting {
                            return Err(fail("KIVO_RESOURCE", "parse", "nesting limit"));
                        }
                        input.append(&mut buf)?;
                    }
                }
                Mode::String { quote, triple } => {
                    if quote == b'"' && b == b'\\' {
                        input.append(&mut buf)?;
                        input.append(&mut buf)?;
                    } else if b == quote
                        && (!triple || (input.peek(1)? == Some(b) && input.peek(2)? == Some(b)))
                    {
                        input.append(&mut buf)?;
                        if triple {
                            input.append(&mut buf)?;
                            input.append(&mut buf)?;
                        }
                        mode = Mode::Normal;
                    } else {
                        input.append(&mut buf)?;
                    }
                }
                Mode::Line => {
                    if closers.is_empty() && b == b'\n' {
                        mode = Mode::Normal;
                        continue;
                    }
                    input.append(&mut buf)?;
                    if matches!(b, b'\n' | b'\r') {
                        mode = Mode::Normal;
                    }
                }
                Mode::Block(depth) => {
                    if b == b'/' && input.peek(1)? == Some(b'*') {
                        if depth >= limits.comment_depth {
                            return Err(fail("KIVO_RESOURCE", "lex", "comment depth"));
                        }
                        input.append(&mut buf)?;
                        input.append(&mut buf)?;
                        mode = Mode::Block(depth + 1);
                    } else if b == b'*' && input.peek(1)? == Some(b'/') {
                        input.append(&mut buf)?;
                        input.append(&mut buf)?;
                        mode = if depth == 1 {
                            Mode::Normal
                        } else {
                            Mode::Block(depth - 1)
                        };
                    } else {
                        input.append(&mut buf)?;
                    }
                }
            }
        }
        // Validate trailing whitespace and comments using the normal parser.
        let mut suffix = b"[]".to_vec();
        while let Some(b) = input.take()? {
            suffix.push(b);
        }
        let _: Vec<de::IgnoredAny> = from_slice(&suffix)?;
        Ok(())
    })
}
