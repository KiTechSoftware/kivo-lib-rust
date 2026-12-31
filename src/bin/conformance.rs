//! Adapter for the shared subprocess protocol. It never reads fixture files.
use base64::{engine::general_purpose::STANDARD as B64, Engine};
use kivo::{Association, ConversionOptions, Error, Options, Resolver, ResourceKind, Snapshot};
use serde::Deserialize;
use serde_json::{json, Value as Json};
use std::{
    collections::{BTreeMap, BTreeSet},
    io::{self, Read},
    sync::Arc,
};

#[derive(Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
struct Request {
    phase: String,
    mode: String,
    identity: String,
    source_format: String,
    target_format: String,
    spec_version: String,
    input: String,
    resources: Vec<Resource>,
    authority: Authority,
    associations: Vec<Assoc>,
    mapping: Json,
    limits: Option<kivo::Limits>,
}
#[derive(Deserialize, Default)]
#[serde(default)]
struct Resource {
    identity: String,
    kind: String,
    content: String,
}
#[derive(Deserialize, Default)]
#[serde(default)]
struct Authority {
    imports: Vec<String>,
    schemas: Vec<String>,
    contexts: Vec<String>,
}
#[derive(Deserialize, Default)]
#[serde(default)]
struct Assoc {
    format: String,
    resource: String,
    inline: Option<Json>,
}
struct Memory {
    grants: BTreeMap<ResourceKind, BTreeSet<String>>,
    data: BTreeMap<(ResourceKind, String), Vec<u8>>,
}
fn error(code: &str, phase: &str, msg: &str) -> Error {
    Error(vec![kivo::Diagnostic {
        code: code.into(),
        phase: phase.into(),
        path: vec![],
        message: msg.into(),
        source: None,
        span: None,
        constraint: None,
        source_format: None,
        target_format: None,
    }])
}
impl Resolver for Memory {
    fn resolve(&self, _: &str, path: &str, kind: ResourceKind) -> kivo::Result<Snapshot> {
        if !self.grants.get(&kind).is_some_and(|g| g.contains(path)) {
            return Err(error("KIVO_AUTHORITY", "resolve", "resource access denied"));
        }
        let content = self
            .data
            .get(&(kind, path.into()))
            .ok_or_else(|| error("KIVO_IMPORT", "resolve", "resource unavailable"))?;
        Ok(Snapshot {
            identity: path.into(),
            content: content.clone(),
        })
    }
}
fn run(r: &Request) -> kivo::Result<Json> {
    let grants = BTreeMap::from([
        (
            ResourceKind::Import,
            r.authority.imports.iter().cloned().collect(),
        ),
        (
            ResourceKind::Schema,
            r.authority.schemas.iter().cloned().collect(),
        ),
        (
            ResourceKind::Context,
            r.authority.contexts.iter().cloned().collect(),
        ),
    ]);
    let mut data = BTreeMap::new();
    for x in &r.resources {
        let kind = match x.kind.as_str() {
            "import" => ResourceKind::Import,
            "schema" => ResourceKind::Schema,
            "context" => ResourceKind::Context,
            _ => return Err(error("KIVO_IMPORT", "resolve", "unknown resource kind")),
        };
        data.insert(
            (kind, x.identity.clone()),
            B64.decode(&x.content)
                .map_err(|_| error("KIVO_IMPORT", "resolve", "invalid resource encoding"))?,
        );
    }
    let opts = Options {
        version: r.spec_version.clone(),
        identity: r.identity.clone(),
        resolver: Some(Arc::new(Memory { grants, data })),
    };
    let input = B64
        .decode(&r.input)
        .map_err(|_| error("KIVO_IMPORT", "resolve", "invalid input encoding"))?;
    if r.phase == "convert" {
        let mut conv: ConversionOptions = serde_json::from_value(r.mapping.clone())
            .map_err(|_| error("KIVO_REPRESENTATION", "convert", "invalid mapping"))?;
        conv.mode = r.mode.clone();
        let v = if r.source_format == "kivo" {
            kivo::read_document(&input, opts.clone())?.root
        } else {
            kivo::decode_external(&input, &r.source_format, &conv, &opts)?
        };
        let mut out = json!({"native":v.envelope()});
        if r.target_format != "kivo" {
            out["converted"] =
                json!(B64.encode(kivo::encode_external(&v, &r.target_format, &conv)?));
        }
        return Ok(out);
    }
    let d = kivo::read_document(&input, opts.clone())?;
    let mut out = json!({"native":d.root.envelope()});
    match r.phase.as_str() {
        "serialize" => out["serialized"] = json!(B64.encode(kivo::canonical(&d.root)?)),
        "format" => {
            let mode = match r.mode.as_str() {
                "standard" => kivo::FormatMode::Standard,
                "inline" => kivo::FormatMode::Inline,
                "compact" => kivo::FormatMode::Compact,
                _ => return Err(error("KIVO_SYNTAX", "parse", "unknown mode")),
            };
            out["formatted"] = json!(B64.encode(kivo::format(&input, mode)?));
        }
        "schema" | "validate" => {
            let mut a = vec![];
            for x in &r.associations {
                let mut item = Association {
                    format: x.format.clone(),
                    location: x.resource.clone(),
                    native: None,
                    json: None,
                };
                if let Some(v) = &x.inline {
                    if x.format == "json" {
                        item.json = Some(v.clone())
                    } else {
                        let s = v.as_str().ok_or_else(|| {
                            error("KIVO_SCHEMA", "schema", "invalid inline schema")
                        })?;
                        item.native = Some(kivo::read_document(s.as_bytes(), opts.clone())?.root)
                    }
                }
                a.push(item);
            }
            kivo::validate(
                &d,
                &a,
                r.mapping
                    .get("profile")
                    .and_then(Json::as_str)
                    .unwrap_or(""),
            )?;
        }
        _ => (),
    }
    Ok(out)
}
fn main() {
    let mut buf = String::new();
    io::stdin().read_to_string(&mut buf).unwrap();
    let r: Request = serde_json::from_str(&buf).unwrap();
    let result = match r.limits {
        Some(limits) => kivo::with_limits(limits, || run(&r)),
        None => run(&r),
    };
    let out = match result {
        Ok(v) => v,
        Err(mut e) => {
            if r.phase == "convert" {
                for d in &mut e.0 {
                    if d.code == "KIVO_REPRESENTATION" {
                        d.phase = "convert".into();
                        d.source_format = Some(r.source_format.clone());
                        d.target_format = Some(r.target_format.clone());
                    }
                }
            }
            json!({"diagnostics":e.0})
        }
    };
    println!("{}", serde_json::to_string(&out).unwrap());
}
