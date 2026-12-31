//! Bounded typed XML deserialization.
use crate::{Result, native::fail};
use quick_xml::{
    Reader,
    events::{BytesStart, Event},
};
use serde::de::DeserializeOwned;

fn invalid(message: &str) -> crate::Error {
    fail("KIVO_REPRESENTATION", "convert", message)
}

// Validate the common unqualified, attribute-free subset without building
// an XML tree or running the full event reader twice.
fn simple_xml(source: &str, limits: &crate::Limits) -> bool {
    if source
        .bytes()
        .any(|b| matches!(b, b'&' | b'=' | b'?' | b':' | b'!' | 0..=8 | 11..=12 | 14..=31))
        || source.contains("]]>")
        || (!source.is_ascii() && source.chars().any(|c| matches!(c as u32, 0xfffe | 0xffff)))
    {
        return false;
    }
    let mut stack: Vec<(&str, bool, bool)> = Vec::new();
    let mut remaining = source;
    let mut roots = 0;
    let mut count = 0usize;
    loop {
        let Some(open) = remaining.find('<') else {
            return stack.is_empty()
                && roots == 1
                && remaining
                    .bytes()
                    .all(|b| matches!(b, b' ' | b'\t' | b'\n' | b'\r'));
        };
        let text = &remaining[..open];
        if !text
            .bytes()
            .all(|b| matches!(b, b' ' | b'\t' | b'\n' | b'\r'))
        {
            let Some(frame) = stack.last_mut() else {
                return false;
            };
            if frame.1 {
                return false;
            }
            frame.2 = true;
        }
        remaining = &remaining[open + 1..];
        let Some(close) = remaining.find('>') else {
            return false;
        };
        let tag = &remaining[..close];
        remaining = &remaining[close + 1..];
        if let Some(name) = tag.strip_prefix('/') {
            if stack.pop().is_none_or(|frame| frame.0 != name) {
                return false;
            }
        } else {
            let (name, empty) = tag.strip_suffix('/').map_or((tag, false), |n| (n, true));
            if !crate::xml::xml_name(name) || stack.len() > limits.nesting {
                return false;
            }
            count += 1;
            if count > limits.visits {
                return false;
            }
            if let Some(parent) = stack.last_mut() {
                if parent.2 {
                    return false;
                }
                parent.1 = true;
            } else {
                roots += 1;
                if roots > 1 {
                    return false;
                }
            }
            if !empty {
                stack.push((name, false, false));
            }
        }
    }
}

/// Deserialize unqualified XML directly into a Serde type.
///
/// Child elements become fields and adjacent elements with the same name
/// become sequences. Attributes use @name fields and leaf text with
/// attributes uses $text. Namespaces, mixed content and DTDs are rejected.
/// Use native XML conversion when those features are needed.
pub fn from_xml_str<T: DeserializeOwned>(source: &str) -> Result<T> {
    let limits = crate::limits::current();
    if source.len() > limits.source_bytes
        || source.len() > limits.aggregate_bytes
        || source.len() > limits.expansion_bytes
    {
        return Err(fail("KIVO_RESOURCE", "convert", "XML source limit"));
    }
    if simple_xml(source, &limits) {
        return quick_xml::de::from_str(source).map_err(|_| invalid("invalid typed XML"));
    }
    if source
        .bytes()
        .any(|b| b < 32 && !matches!(b, b'\t' | b'\r' | b'\n'))
        || (!source.is_ascii() && source.chars().any(|c| matches!(c as u32, 0xfffe | 0xffff)))
    {
        return Err(invalid("invalid XML character"));
    }
    #[derive(Clone, Copy, Default)]
    struct Frame {
        elements: bool,
        text: bool,
    }
    fn start(e: &BytesStart<'_>, count: &mut usize, limits: &crate::Limits) -> Result<()> {
        let name = e.name();
        let name = std::str::from_utf8(name.as_ref()).map_err(|_| invalid("invalid XML name"))?;
        if !crate::xml::xml_name(name) {
            return Err(invalid("invalid or namespaced XML name"));
        }
        *count = count.saturating_add(1);
        for attr in e.attributes() {
            let attr = attr.map_err(|_| invalid("invalid XML attribute"))?;
            let key = attr.key.as_ref();
            let name =
                std::str::from_utf8(key).map_err(|_| invalid("invalid XML attribute name"))?;
            if key == b"xmlns" || !crate::xml::xml_name(name) || attr.value.contains(&b'<') {
                return Err(invalid("namespaces require native XML conversion"));
            }
            attr.unescape_value()
                .map_err(|_| invalid("invalid XML attribute value"))?;
            *count = count.saturating_add(1);
        }
        if *count > limits.visits {
            return Err(fail("KIVO_RESOURCE", "convert", "XML structure limit"));
        }
        Ok(())
    }
    let mut reader = Reader::from_str(source);
    reader.config_mut().check_comments = true;
    let mut stack: Vec<Frame> = Vec::new();
    let mut roots = 0;
    let mut count = 0;
    let mut declaration = false;
    loop {
        match reader.read_event().map_err(|_| invalid("invalid XML"))? {
            event @ (Event::Start(_) | Event::Empty(_)) => {
                let empty = matches!(event, Event::Empty(_));
                let e = match event {
                    Event::Start(e) | Event::Empty(e) => e,
                    _ => unreachable!(),
                };
                if stack.len() > limits.nesting {
                    return Err(fail("KIVO_RESOURCE", "convert", "XML nesting limit"));
                }
                start(&e, &mut count, &limits)?;
                if let Some(parent) = stack.last_mut() {
                    if parent.text {
                        return Err(invalid("mixed XML content requires native XML conversion"));
                    }
                    parent.elements = true;
                } else {
                    roots += 1;
                    if roots > 1 {
                        return Err(invalid("multiple XML roots"));
                    }
                }
                if !empty {
                    stack.push(Frame::default());
                }
            }
            Event::End(_) => {
                stack.pop().ok_or_else(|| invalid("unexpected XML end"))?;
            }
            Event::Text(e) => {
                let raw: &[u8] = e.as_ref();
                if raw.windows(3).any(|s| s == b"]]>") {
                    return Err(invalid("invalid XML text"));
                }
                if !raw.iter().all(u8::is_ascii_whitespace) {
                    if let Some(frame) = stack.last_mut() {
                        if frame.elements {
                            return Err(invalid(
                                "mixed XML content requires native XML conversion",
                            ));
                        }
                        frame.text = true;
                    } else {
                        return Err(invalid("text outside XML root"));
                    }
                }
            }
            Event::CData(e) => {
                let frame = stack
                    .last_mut()
                    .ok_or_else(|| invalid("CDATA outside XML root"))?;
                let raw: &[u8] = e.as_ref();
                if !raw.iter().all(u8::is_ascii_whitespace) {
                    if frame.elements {
                        return Err(invalid("mixed XML content requires native XML conversion"));
                    }
                    frame.text = true;
                }
            }
            Event::GeneralRef(e) => {
                let name = std::str::from_utf8(e.as_ref())
                    .map_err(|_| invalid("invalid XML reference"))?;
                let numeric = name
                    .strip_prefix("#x")
                    .and_then(|s| u32::from_str_radix(s, 16).ok())
                    .or_else(|| name.strip_prefix('#').and_then(|s| s.parse::<u32>().ok()));
                if !matches!(name, "amp" | "lt" | "gt" | "apos" | "quot")
                     && !numeric.is_some_and(|n| matches!(n, 9 | 10 | 13 | 0x20..=0xd7ff | 0xe000..=0xfffd | 0x10000..=0x10ffff))
                 { return Err(invalid("invalid XML reference")); }
                let frame = stack
                    .last_mut()
                    .ok_or_else(|| invalid("reference outside XML root"))?;
                if frame.elements {
                    return Err(invalid("mixed XML content requires native XML conversion"));
                }
                frame.text = true;
            }
            Event::DocType(_) => return Err(invalid("DTD prohibited")),
            Event::Decl(decl) => {
                if declaration || roots != 0 {
                    return Err(invalid("invalid XML declaration"));
                }
                if decl
                    .version()
                    .map_err(|_| invalid("invalid XML version"))?
                    .as_ref()
                    != b"1.0"
                {
                    return Err(invalid("unsupported XML version"));
                }
                if let Some(encoding) = decl.encoding() {
                    if !encoding
                        .map_err(|_| invalid("invalid XML encoding"))?
                        .eq_ignore_ascii_case(b"utf-8")
                    {
                        return Err(invalid("XML input must be UTF-8"));
                    }
                }
                if let Some(standalone) = decl.standalone() {
                    let value = standalone.map_err(|_| invalid("invalid XML declaration"))?;
                    if value.as_ref() != b"yes" && value.as_ref() != b"no" {
                        return Err(invalid("invalid XML declaration"));
                    }
                }
                declaration = true;
            }
            Event::Eof => break,
            _ => (),
        }
    }
    if roots != 1 || !stack.is_empty() {
        return Err(invalid("invalid XML root"));
    }
    quick_xml::de::from_str(source).map_err(|_| invalid("invalid typed XML"))
}
