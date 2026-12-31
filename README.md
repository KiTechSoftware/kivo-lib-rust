# Kivo Rust library

The official Rust implementation of the Kivo 1.0 language standard. Parse, resolve, validate, format and serialise Kivo
documents in Rust. Optional features provide interchange with other formats.

## Installation

Requires Rust 1.96 or newer. Once `kivo` 0.1.0 is published to crates.io, add
the following to your `Cargo.toml`.

```toml
[dependencies]
kivo = "0.1"
```

To use a local checkout before publication, point Cargo to its directory.

```toml
[dependencies]
kivo = { path = "../kivo-lib-rust" }
```

The language specification and its conformance suite are maintained in the
[Kivo repository](https://github.com/daijingroup/kivo).
The crate version and language specification version are independent.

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
The publish workflow verifies the crate on version tags such as `v0.1.0`.
Manual workflow runs verify the package without publishing.

## License

Licensed under [Apache-2.0](LICENSE).
