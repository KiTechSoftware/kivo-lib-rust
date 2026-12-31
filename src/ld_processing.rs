use crate::{
    native::{fail, Error, Result},
    resolve::{Options, ResourceKind},
};
use json_ld::{
    json_syntax::{JsonParse, JsonPrint, JsonValue},
    JsonLdDocument, JsonLdLoadError, JsonLdLoader, JsonLdProcessor, RemoteJsonLdDocument,
};
use rdf_syntax::{Iri, IriBuf};
use std::{collections::BTreeMap, sync::Mutex};

struct ContextLoader<'a> {
    options: &'a Options,
    identities: Mutex<BTreeMap<String, String>>,
    error: Mutex<Option<Error>>,
    snapshots: Mutex<BTreeMap<String, JsonLdDocument>>,
    bytes: Mutex<usize>,
}
impl JsonLdLoader for ContextLoader<'_> {
    fn load(&self, url: &Iri) -> std::result::Result<JsonLdDocument, JsonLdLoadError> {
        let uri = url.as_str();
        let local = url::Url::parse(uri)
            .ok()
            .filter(|u| u.scheme() == "file")
            .and_then(|u| u.to_file_path().ok());
        let local = local.as_ref().map(|p| p.to_string_lossy().into_owned());
        let path = local
            .as_deref()
            .unwrap_or_else(|| uri.strip_prefix("https://kivo.invalid/").unwrap_or(uri));
        let from = self
            .identities
            .lock()
            .unwrap()
            .iter()
            .filter(|(key, _)| uri.starts_with(key.rsplit_once('/').map_or("", |(p, _)| p)))
            .max_by_key(|(key, _)| key.len())
            .map(|(_, v)| v.clone())
            .unwrap_or_else(|| self.options.identity.clone());
        let result = (|| {
            let resolver = self
                .options
                .resolver
                .as_ref()
                .ok_or_else(|| fail("KIVO_AUTHORITY", "convert", "context access denied"))?;
            let snap = resolver.resolve(&from, path, ResourceKind::Context)?;
            if snap.content.len() > crate::limits::current().source_bytes {
                return Err(fail("KIVO_RESOURCE", "convert", "context size"));
            }
            if let Some(doc) = self.snapshots.lock().unwrap().get(&snap.identity).cloned() {
                return Ok(doc);
            }
            let mut snapshots = self.snapshots.lock().unwrap();
            let mut bytes = self.bytes.lock().unwrap();
            if snapshots.len() >= crate::limits::current().imported_documents
                || bytes.saturating_add(snap.content.len())
                    > crate::limits::current().aggregate_bytes
            {
                return Err(fail("KIVO_RESOURCE", "convert", "context aggregate limit"));
            }
            *bytes += snap.content.len();
            let text = std::str::from_utf8(&snap.content)
                .map_err(|_| fail("KIVO_REPRESENTATION", "convert", "invalid context UTF-8"))?;
            crate::interchange::json_input(&snap.content)?;
            let (value, _) = JsonValue::parse_str(text)
                .map_err(|_| fail("KIVO_REPRESENTATION", "convert", "invalid context"))?;
            self.identities
                .lock()
                .unwrap()
                .insert(uri.into(), snap.identity.clone());
            let doc = JsonLdDocument::new(Some(url.to_owned()), None, value);
            snapshots.insert(snap.identity, doc.clone());
            Ok(doc)
        })();
        result.map_err(|e| {
            *self.error.lock().unwrap() = Some(e);
            JsonLdLoadError::new(url.to_owned(), std::io::Error::other("context denied"))
        })
    }
}
fn document(data: &[u8], opts: &Options) -> Result<JsonLdDocument> {
    if data.len() > crate::limits::current().source_bytes {
        return Err(fail("KIVO_RESOURCE", "convert", "JSON-LD source limit"));
    }
    crate::interchange::json_input(data)?;
    let text = std::str::from_utf8(data)
        .map_err(|_| fail("KIVO_REPRESENTATION", "convert", "invalid UTF-8"))?;
    let (value, _) = JsonValue::parse_str(text)
        .map_err(|_| fail("KIVO_REPRESENTATION", "convert", "invalid JSON-LD"))?;
    let file_uri = if std::path::Path::new(&opts.identity).is_absolute() {
        url::Url::from_file_path(&opts.identity)
            .ok()
            .map(|u| u.to_string())
    } else {
        None
    };
    let base = IriBuf::new(file_uri.unwrap_or_else(|| opts.identity.clone()))
        .unwrap_or_else(|_| IriBuf::new("https://kivo.invalid/input.jsonld".to_owned()).unwrap());
    Ok(JsonLdDocument::new(Some(base), None, value))
}
fn run(data: &[u8], context: Option<&[u8]>, opts: &Options, operation: &str) -> Result<Vec<u8>> {
    let input = document(data, opts)?;
    let loader = ContextLoader {
        options: opts,
        identities: Mutex::new(BTreeMap::new()),
        error: Mutex::new(None),
        snapshots: Mutex::new(BTreeMap::new()),
        bytes: Mutex::new(0),
    };
    let result: std::result::Result<JsonValue, ()> = match operation {
        "expand" => input.expand(&loader).map(|x| x.to_json()).map_err(|_| ()),
        "compact" => {
            let raw =
                context.ok_or_else(|| fail("KIVO_REPRESENTATION", "convert", "missing context"))?;
            let parsed = crate::interchange::json_input(raw)?;
            if parsed.get("@context").is_none() {
                return Err(fail("KIVO_REPRESENTATION", "convert", "missing context"));
            }
            let text = std::str::from_utf8(raw)
                .map_err(|_| fail("KIVO_REPRESENTATION", "convert", "invalid context"))?;
            let (v, _) = JsonValue::parse_str(text)
                .map_err(|_| fail("KIVO_REPRESENTATION", "convert", "invalid context"))?;
            let ctx = json_ld::syntax::JsonLdContextDocumentValue::try_from(v)
                .map_err(|_| fail("KIVO_REPRESENTATION", "convert", "invalid context"))?;
            input
                .compact(
                    RemoteJsonLdDocument::Loaded(JsonLdDocument::new(None, None, ctx)),
                    &loader,
                )
                .map_err(|_| ())
        }
        "flatten" => input.flatten(None, &loader).map_err(|_| ()),
        _ => Err(()),
    };
    if let Some(e) = loader.error.lock().unwrap().take() {
        return Err(e);
    }
    let value = result.map_err(|_| {
        fail(
            "KIVO_REPRESENTATION",
            "convert",
            "JSON-LD processing failed",
        )
    })?;
    Ok(value.compact_print().to_string().into_bytes())
}
/// Expand JSON-LD 1.1 using only explicitly authorised context retrieval.
pub fn ld_expand(data: &[u8], options: &Options) -> Result<Vec<u8>> {
    run(data, None, options, "expand")
}
/// Compact a JSON-LD document with a supplied context document.
pub fn ld_compact(data: &[u8], context: &[u8], options: &Options) -> Result<Vec<u8>> {
    run(data, Some(context), options, "compact")
}
/// Flatten JSON-LD nodes, allocating blank identifiers as required.
pub fn ld_flatten(data: &[u8], options: &Options) -> Result<Vec<u8>> {
    run(data, None, options, "flatten")
}

fn rdf_quads(data: &[u8], options: &Options) -> Result<Vec<rdf_syntax::Quad<rdf_syntax::Term>>> {
    let input = document(data, options)?;
    let loader = ContextLoader {
        options,
        identities: Mutex::new(BTreeMap::new()),
        error: Mutex::new(None),
        snapshots: Mutex::new(BTreeMap::new()),
        bytes: Mutex::new(0),
    };
    let result = input.to_rdf(
        &loader,
        rdf_syntax::generator::BlankIdGenerator::new_with_prefix("b".into()),
    );
    if let Some(e) = loader.error.lock().unwrap().take() {
        return Err(e);
    }
    result.map_err(|_| {
        fail(
            "KIVO_REPRESENTATION",
            "convert",
            "JSON-LD RDF processing failed",
        )
    })
}
pub(crate) fn same_graph(a: &[u8], b: &[u8], options: &Options) -> Result<bool> {
    let x: rdf_syntax::IndexedBTreeDataset<rdf_syntax::Term> =
        rdf_quads(a, options)?.into_iter().collect();
    let y: rdf_syntax::IndexedBTreeDataset<rdf_syntax::Term> =
        rdf_quads(b, options)?.into_iter().collect();
    Ok(rdf_syntax::are_isomorphic(&x, &y))
}
/// Convert JSON-LD 1.1 to an RDF dataset in N-Quads syntax.
pub fn ld_to_rdf(data: &[u8], options: &Options) -> Result<Vec<u8>> {
    let mut out = String::new();
    for quad in rdf_quads(data, options)? {
        use rdf_syntax::RdfDisplay;
        use std::fmt::Write;
        writeln!(&mut out, "{} .", quad.rdf_display())
            .map_err(|_| fail("KIVO_REPRESENTATION", "convert", "RDF encoding failed"))?;
        if out.len() > crate::limits::current().aggregate_bytes {
            return Err(fail("KIVO_RESOURCE", "convert", "RDF output limit"));
        }
    }
    Ok(out.into_bytes())
}
