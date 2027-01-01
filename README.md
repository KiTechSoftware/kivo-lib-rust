# Kivo Rust library

The official Rust implementation of the Kivo 1.0 language standard. Parse, resolve, validate, format and serialise Kivo
documents in Rust. Optional features provide interchange with other formats.

## Installation

Requires Rust 1.96 or newer. Add the following to your `Cargo.toml`.

```toml
[dependencies]
kivo = "0.1.2"
```

To use a local checkout before publication, point Cargo to its directory.

```toml
[dependencies]
kivo = { path = "../kivo-lib-rust" }
```

The language specification and its conformance suite are maintained in the
[Kivo repository](https://github.com/daijingroup/kivo).
The crate version and language specification version are independent.

## Property overrides

Use `:=` to replace an existing property. It has the same meaning as
`override` and requires the property to already exist.

```kivo
server { port = 8080, port := 9090 }
```

## Read a document

```rust
fn main() -> Result<(), kivo::Error> {
    let doc = kivo::read_document(
        b"server { host = \"localhost\", port = 8080 }",
        kivo::Options::default(),
    )?;
    let server = doc.root.get("server").unwrap();
    assert_eq!(server.get("port").unwrap(), &kivo::parse_number("8080")?);
    println!("{}", kivo::canonical(&doc.root)?);
    Ok(())
}
```

`parse_source` checks syntax and retains the original source. Call
`Source::resolve` to resolve it using the supplied options. `read_document`
combines parsing and resolution. A `Document` contains the resolved root and
schema associations.

## Rust structs with Serde

Serde support is enabled by default. Add Serde's derive feature to your
application's dependencies.

```toml
[dependencies]
kivo = "0.1"
serde = { version = "1", features = ["derive"] }
```

```rust
use serde::{Deserialize, Serialize};

#[derive(Debug, PartialEq, Serialize, Deserialize)]
struct Server {
    host: String,
    port: u16,
}

fn main() -> Result<(), kivo::Error> {
    let server = Server { host: "localhost".into(), port: 8080 };
    let source = kivo::to_string(&server)?;
    let restored: Server = kivo::from_str(&source)?;
    assert_eq!(server, restored);
    println!("{source}");
    Ok(())
}
```

The adapter also provides `to_vec`, `to_writer`, `from_slice`,
`from_reader`, `to_value` and `from_value`. Use native `Value` when you
need to retain attributes, namespace identities, named array elements or
arbitrary-precision numbers. Ordinary typed targets reject metadata they
cannot represent. Floating-point conversions require exact representation.

## Cargo features

| Feature | Default | Capability |
| --- | --- | --- |
| `serde` | Enabled | Typed Serde API |
| `json` | Disabled | JSON conversion |
| `jsonld` | Disabled | JSON-LD conversion and processing |
| `xml` | Disabled | XML conversion |
| `yaml` | Disabled | YAML conversion |
| `toml` | Disabled | TOML conversion |
| `full` | Disabled | All five interchange features |
| `conformance` | Disabled | Full profile and qualification adapter |

Set `default-features = false` to disable the public Serde adapter.
The core still uses Serde and serde_json internally for diagnostics and
JSON Schema validation.

## Validation and resource access

Call `kivo::validate` explicitly to validate a resolved document and any
additional schema associations. Use the `json-compatible` mapping profile
for JSON Schema validation. Validation leaves the document unchanged.

Imports, schemas and JSON-LD contexts require explicit resolver authority.
No external resources are fetched by default. `FileResolver` accepts
`FileGrant` entries scoped by resource kind. Custom resolvers implement
`Resolver` and must authorise each request and return a canonical identity
and content snapshot.

Use `with_limits` to set a scoped `Limits` value. `Limits::default()`
provides defaults and `Limits::maximum()` reports safety ceilings.
Scopes are thread-local. Resource exhaustion produces `KIVO_RESOURCE`.

## Formatting and interchange

`format` supports standard, inline and compact source formatting.
`canonical` serialises a resolved value deterministically.

Enable the corresponding feature for `encode_external` and
`decode_external`. Select the lossless conversion mode when native
metadata and types need to be retained.

```toml
[dependencies]
kivo = { version = "0.1", features = ["yaml"] }
```

```rust
// Requires the yaml feature.
fn main() -> Result<(), kivo::Error> {
    let doc = kivo::read_document(b"x (@unit = \"m\") = 42", Default::default())?;
    let options = kivo::ConversionOptions {
        mode: "lossless".into(),
        ..Default::default()
    };
    let bytes = kivo::encode_external(&doc.root, "yaml", &options)?;
    let restored = kivo::decode_external(&bytes, "yaml", &options, &Default::default())?;
    assert_eq!(restored, doc.root);
    Ok(())
}
```

## Development

From this repository's root, run

```sh
cargo fmt -- --check --style-edition 2021
cargo clippy --locked --all-targets --all-features -- -D warnings -A clippy::collapsible_if
cargo test --locked --all-targets
cargo test --locked --all-targets --features full
cargo package --locked
```

The CI workflow tests Linux, Windows and macOS with Rust 1.96 and stable.
The shared specification fixtures are maintained in the Kivo repository.
The publish workflow verifies the crate on version tags such as `v0.1.2`.
Manual workflow runs verify the package without publishing.

### Comparing performance with TOML

Run the typed, in-memory comparison from the crate directory.

~~~sh
cargo run --locked --release --features toml --example compare_toml
~~~

The benchmark compares reading and writing nested server configurations, flat
integer maps and escaped string maps. It checks round-trip equality, alternates
the order of the two implementations and reports the median of nine batches.
The output includes document sizes because the canonical layouts differ.
Results depend on the machine, compiler and workload. This comparison measures
the Rust Serde APIs with default limits and excludes file I/O.

For JSON, TOML, YAML and XML comparisons, run

~~~sh
cargo run --locked --release --features full --example compare_formats
~~~

The first three compare typed Serde APIs using `serde_json`, `toml` and
`serde_norway`. XML reports native conversion and typed reading separately
against `quick-xml` using string-valued elements. Native XML timings include
different representations and should be interpreted with that distinction in mind.

The benchmark also measures `to_compact_string` and `from_str` against
`serde_json`. Compact output preserves Serde field order and omits indentation.
Use `to_string` when canonical formatting is required. Native values with
namespaces or attributes may require canonical output.

With the `xml` and `serde` features enabled, `kivo::from_xml_str::<T>(source)`
reads XML directly into a Serde type. It checks resource limits and rejects
DTDs, namespaces and mixed element/text content. Use `decode_external` for
conversion into a native Kivo value when those representations are needed.

To inspect allocation counts and approximate peak live bytes, run

~~~sh
cargo run --locked --release --features full --example profile_alloc
~~~

The profile includes output allocations and measures allocations on the
current thread. Instrumentation affects timing, so use `compare_formats` for
timing comparisons without instrumentation.

### Borrowed and incremental Serde I/O

`from_borrowed_str` can return references into the supplied string for
unescaped text. Escapes and computed values may require owned storage. Use
`#[serde(borrow)]` with `Cow<'a, str>` to accept both forms.

`read_sequence` and `write_sequence` process independent elements of a root
array. `read_fields` and `write_fields` process independent root properties.
For example, `read_sequence(reader, |item: Server| { process(item); Ok(()) })`
delivers each item as it is read. These APIs buffer one element or property at
a time and retain property names to detect duplicates. They enforce the
current resource limits. Document-wide declarations and references between
properties or elements require the ordinary document reader. A streaming
callback or writer can observe partial results before a later error.

## License

Licensed under [Apache-2.0](LICENSE).
