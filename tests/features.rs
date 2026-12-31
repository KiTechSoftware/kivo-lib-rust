#![cfg(any(
    feature = "json",
    feature = "jsonld",
    feature = "xml",
    feature = "yaml",
    feature = "toml"
))]
use kivo::{decode_external, encode_external, read_document, ConversionOptions, Options};

fn roundtrip(format: &str) {
    let root = read_document(b"name = \"Kivo\"\ncount = 42\n", Options::default())
        .unwrap()
        .root;
    let opts = ConversionOptions {
        mode: "lossless".into(),
        ..Default::default()
    };
    let encoded = encode_external(&root, format, &opts).unwrap();
    let decoded = decode_external(&encoded, format, &opts, &Options::default()).unwrap();
    assert_eq!(root, decoded, "{format}");
}
#[cfg(feature = "json")]
#[test]
fn json() {
    roundtrip("json");
}
#[cfg(feature = "jsonld")]
#[test]
fn jsonld() {
    roundtrip("jsonld");
}
#[cfg(feature = "xml")]
#[test]
fn xml() {
    roundtrip("xml");
}
#[cfg(feature = "yaml")]
#[test]
fn yaml() {
    roundtrip("yaml");
}
#[cfg(feature = "toml")]
#[test]
fn toml() {
    roundtrip("toml");
}

#[test]
fn disabled_or_unknown_formats_are_rejected() {
    let root = read_document(b"x = 1", Options::default()).unwrap().root;
    for (name, enabled) in [
        ("json", cfg!(feature = "json")),
        ("jsonld", cfg!(feature = "jsonld")),
        ("xml", cfg!(feature = "xml")),
        ("yaml", cfg!(feature = "yaml")),
        ("toml", cfg!(feature = "toml")),
    ] {
        if !enabled {
            assert!(encode_external(&root, name, &Default::default()).is_err());
            assert!(
                decode_external(b"{}", name, &Default::default(), &Default::default()).is_err()
            );
        }
    }
}

#[cfg(feature = "jsonld")]
#[test]
fn ordinary_jsonld_without_json_conversion() {
    use kivo::{Name, VocabularyEntry};
    let root = read_document(b"name = \"Alice\"", Options::default())
        .unwrap()
        .root;
    let options = ConversionOptions {
        vocabulary: vec![VocabularyEntry {
            name: Name::local("name"),
            iri: "https://example.org/name".into(),
            role: "property".into(),
            ..Default::default()
        }],
        ..Default::default()
    };
    let bytes = encode_external(&root, "jsonld", &options).unwrap();
    assert_eq!(
        decode_external(&bytes, "jsonld", &options, &Default::default()).unwrap(),
        root
    );
}
