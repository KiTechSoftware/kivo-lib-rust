# Official Kivo Rust library

The crate implements the Kivo 1.0 Language Standard.

## Use from a checkout

~~~toml
[dependencies]
kivo = { version = "0.1.0" }
~~~

The crate can be published independently. A versioned registry dependency
requires publication and appropriate licensing metadata.

~~~rust
let doc = kivo::read_document(
    b"server { host = \"localhost\", port = 8080 }",
    kivo::Options::default(),
)?;
let server = doc.root.get("server").unwrap();
let port = server.get("port").unwrap();
assert_eq!(port, &kivo::parse_number("8080")?);
let canonical = kivo::canonical(&doc.root)?;
# Ok::<(), kivo::Error>(())
~~~

`parse_source` checks syntax without accessing external resources.
`Source::bytes` preserves the input and `Source::resolve` resolves it with
caller-supplied options. `read_document` combines both operations.
`Document` contains the resolved root and schema associations. Call
`validate` explicitly to validate the document and any additional associations.

## Serde and Cargo features

Native processing and Serde integration are enabled by default. The
`serde` feature exposes the typed APIs below. The five interchange features
are independently opt-in. Enable `full` to include all of them.

| Feature | Default | Capability |
| --- | --- | --- |
| `serde` | Enabled | Native Serde adapter |
| `json` | Disabled | JSON conversion |
| `jsonld` | Disabled | JSON-LD conversion and processing |
| `xml` | Disabled | XML conversion |
| `yaml` | Disabled | YAML conversion |
| `toml` | Disabled | TOML conversion |
| `full` | Disabled | All five conversion features |

`default-features = false` also disables the public Serde adapter. The native
schema implementation still uses Serde and serde_json internally for JSON
Schema and diagnostics. Disabling JSON conversion does not remove those
internal dependencies. The `conformance` feature enables the test adapter
and all conversions and is intended for qualification.

~~~rust
use serde::{Deserialize, Serialize};

#[derive(Debug, PartialEq, Serialize, Deserialize)]
struct Server {
    host: String,
    port: u16,
}

let server: Server = kivo::from_str("host = \"localhost\"\nport = 8080")?;
let source = kivo::to_string(&server)?;
let bytes = kivo::to_vec(&server)?;
let restored: Server = kivo::from_slice(&bytes)?;
assert_eq!(server, restored);
let restored: Server = kivo::from_reader(source.as_bytes())?;
let mut output = Vec::new();
kivo::to_writer(&mut output, &restored)?;
# Ok::<(), kivo::Error>(())
~~~

The `from_*_with_options` variants accept explicit resolver authority.
No imports or schemas are fetched without a resolver. Use `with_limits`
to scope resource budgets. Readers are bounded by the source budget.
Serde serialization and deserialization share cumulative node and byte
budgets across nested values and native intermediate representations.
Deserialization accounts string payloads and estimates collection storage
before constructing typed targets, including when strings are borrowed.
User-defined Serde code can allocate independently of these estimates.
`to_value` and `from_value` operate on native values, and `from_value`
can borrow strings from its input. `Source::deserialize` reuses the cached
parse and `Document::deserialize` borrows the resolved root. Use `Value` when attributes, namespace
identities, named elements or arbitrary-precision numbers must be retained.
Ordinary typed targets reject attributes, namespace-qualified keys and named
array elements they cannot represent. Lexical namespace declarations are
source scope and are ignored by ordinary typed targets. Expanded names retain
their namespace identity and are rejected when a target cannot represent it.
Serde's explicit ignored fields may discard their values. Use `Value` to retain
namespace scopes and metadata. Maps require
string keys. Enums use strings for unit variants and single-key objects for
other variants. Floating-point conversions require an exact representation
and reject non-finite values and inexact conversions. Serialising a finite
float preserves its exact binary value as a decimal Kivo number.

`parse_source` retains tokens and the parsed syntax tree as well as the
original bytes. Repeated `Source::resolve` calls reuse the parse while the
same limits apply. A changed limits scope causes a fresh parse so the new
budgets are enforced. Resolution and authority checks still run each time.

## Native data

`Value` stores a `Kind` and a separate attribute map. Objects are keyed by
expanded `Name` values. Array entries contain an optional name and a value,
so named and unnamed entries remain distinct. Namespace strings contain
identities, not source prefixes. Numbers use exact canonical text.
`parse_number` constructs a number and `validate_value` checks manually
constructed values. `canonical` produces deterministic Kivo source.

~~~rust
let source = b"server { port = 8080 }";
let standard = kivo::format(source, kivo::FormatMode::Standard)?;
let inline = kivo::format(source, kivo::FormatMode::Inline)?;
let compact = kivo::format(source, kivo::FormatMode::Compact)?;
# Ok::<(), kivo::Error>(())
~~~

Formatting retains source-level constructs. Canonical serialisation operates
on resolved values and omits comments and definitions.

## Validation and authority

Document imports append `.kivo` when the path does not already end in that
exact suffix. For example, `defaults.conf` requests `defaults.conf.kivo`.
Custom resolvers receive the expanded path. Grants must authorise the
expanded destination. Schema and context paths are unchanged.

~~~rust
use std::sync::Arc;
use kivo::{FileGrant, FileResolver, Options, ResourceKind};

let resolver = FileResolver::new([FileGrant {
    kind: ResourceKind::Import,
    path: "/srv/config/defaults.kivo".into(),
}])?;
let options = Options {
    identity: "/srv/config/app.kivo".into(),
    resolver: Some(Arc::new(resolver)),
    ..Default::default()
};
# Ok::<(), kivo::Error>(())
~~~

No external resources are accessible by default. File grants apply separately
to imports, schemas and contexts. Existing directory grants include descendants
after symlink resolution. Custom resolvers implement `Resolver` and must
check authority for every request and return a canonical identity and snapshot.
JSON Schema validation requires the explicit `json-compatible` mapping profile.
Validation does not apply defaults.

## Interchange

Enable the corresponding Cargo feature before using the conversion APIs.
The example below requires `yaml`; JSON-LD processing requires `jsonld`.

`encode_external` and `decode_external` accept `json`, `jsonld`, `xml`,
`yaml` and `toml`. Select the lossless profile explicitly to retain native
types, attributes, names and order. Ordinary conversion rejects unsupported
representations unless an applicable mapping is selected.

~~~rust
let doc = kivo::read_document(b"x (@unit = \"m\") = 42", Default::default())?;
let mapping = kivo::ConversionOptions {
    mode: "lossless".into(),
    ..Default::default()
};
let bytes = kivo::encode_external(&doc.root, "yaml", &mapping)?;
let restored = kivo::decode_external(&bytes, "yaml", &mapping, &Default::default())?;
assert_eq!(restored, doc.root);
# Ok::<(), kivo::Error>(())
~~~

JSON-LD processing is available through `ld_expand`, `ld_compact`,
`ld_flatten` and `ld_to_rdf`. RDF output uses N-Quads. Context retrieval
uses the same explicit resolver authority as conversion. XML DTDs and
executable YAML tags are rejected.

## Development and qualification

From the repository root, install the Python fixture requirements and run

~~~sh
python -m pip install -r conformance/specification/requirements.txt
python scripts/generate-rust-unicode.py --check
cargo fmt --manifest-path libraries/rust/Cargo.toml -- --check
cargo clippy --locked --manifest-path libraries/rust/Cargo.toml --all-targets -- -D warnings
cargo test --locked --manifest-path libraries/rust/Cargo.toml --all-targets
python scripts/qualify-rust.py
~~~

The qualification script builds the subprocess adapter, runs the shared
specification suite and compiles a consumer against an isolated copy of the
crate. The adapter reads only the protocol input and never reads expected
fixtures. The workflow also checks the minimum supported Rust version and
audits the lockfile with cargo-audit on self-hosted runners.

The Unicode identifier tables are generated from the pinned Unicode 18.0.0
Character Database. Regenerate with `python scripts/generate-rust-unicode.py`.
The generator verifies the source checksum and the shared pinned ranges.
See [qualification evidence](QUALIFICATION.md).

## Resource limits

`Limits::default()` supplies recommended defaults and `Limits::maximum()`
reports supported safety ceilings. Configure positive values within those
ceilings using a synchronous scope.

~~~rust
let limits = kivo::Limits { source_bytes: 3 << 20, ..Default::default() };
let doc = kivo::with_limits(limits, || {
    kivo::read_document(b"port = 8080", Default::default())
})?;
# Ok::<(), kivo::Error>(())
~~~

A document retains its limits for validation. Other operations, including
formatting and conversion, use the current scope. Scopes are thread-local,
restore the previous settings on return or unwinding, and do not propagate
to other threads. Resource exhaustion returns `KIVO_RESOURCE`.
