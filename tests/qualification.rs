#![cfg(feature = "full")]
use kivo::{
    Association, ConversionOptions, FileGrant, FileResolver, FormatMode, Kind, Name, Options,
    Resolver, ResourceKind, Value, canonical, decode_external, encode_external, format,
    parse_number, parse_source, read_document, validate, validate_value,
};
use proptest::prelude::*;
use serde_json::json;
use std::{fs, sync::Arc};

fn read(s: &str) -> Value {
    read_document(s.as_bytes(), Options::default())
        .unwrap()
        .root
}
fn code(e: kivo::Error) -> String {
    e.0[0].code.clone()
}

fn json_association(schema: serde_json::Value) -> Association {
    Association {
        format: "json".into(),
        location: "inline.json".into(),
        native: None,
        json: Some(schema),
    }
}

#[test]
fn json_schema_profile_anchors_and_dynamic_budget() {
    let doc = read_document(b"x (@unit = \"m\") = 1", Options::default()).unwrap();
    assert_eq!(
        code(
            validate(
                &doc,
                &[json_association(json!({"type":"object"}))],
                "json-compatible"
            )
            .unwrap_err()
        ),
        "KIVO_REPRESENTATION"
    );
    let doc = read_document(b"x = 1", Options::default()).unwrap();
    let anchor = json_association(
        json!({"$defs":{"item":{"$anchor":"item","type":"object"}},"$ref":"#item"}),
    );
    validate(&doc, &[anchor], "json-compatible").unwrap();
    let source = format!("x = [{}]", vec!["0"; 33334].join(","));
    let doc = read_document(source.as_bytes(), Options::default()).unwrap();
    let dynamic = json_association(json!({
        "$defs":{"item":{"$dynamicAnchor":"item","properties":{"x":{"items":{"allOf":[true,true]}}}}},
        "$dynamicRef":"#item"
    }));
    assert_eq!(
        code(validate(&doc, &[dynamic], "json-compatible").unwrap_err()),
        "KIVO_RESOURCE"
    );
}

#[test]
fn json_schema_unevaluated_applications_are_charged() {
    let doc = read_document(b"x = [1, 2]\ny = 3", Options::default()).unwrap();
    let schema = json_association(json!({
        "allOf": [{"properties":{"x":{"prefixItems":[true],"unevaluatedItems":true}}}],
        "unevaluatedProperties": true
    }));
    validate(&doc, &[schema], "json-compatible").unwrap();
    let schema = json_association(json!({
        "$defs": {"value": {"type":"object"}},
        "allOf": [{"$ref":"#/$defs/value"}],
        "unevaluatedProperties": false,
        "properties": {"y": true}
    }));
    assert_eq!(
        code(validate(&doc, &[schema], "json-compatible").unwrap_err()),
        "KIVO_VALIDATION"
    );
    let source = format!("x = [{}]", vec!["0"; 33334].join(","));
    let doc = read_document(source.as_bytes(), Options::default()).unwrap();
    let schema = json_association(json!({
        "properties":{"x":{"unevaluatedItems":{"allOf":[true,true]}}}
    }));
    assert_eq!(
        code(validate(&doc, &[schema], "json-compatible").unwrap_err()),
        "KIVO_RESOURCE"
    );
}

#[test]
fn xml_attribute_whitespace_and_large_bounded_patterns() {
    let v = read(r#"root (@id = "a\nb\tc") = "text""#);
    let o = ConversionOptions::default();
    let xml = encode_external(&v, "xml", &o).unwrap();
    assert_eq!(
        decode_external(&xml, "xml", &o, &Options::default()).unwrap(),
        v
    );
    let doc = read_document(b"x = \"a\"", Options::default()).unwrap();
    let schema = Association {
        format: "kivo".into(),
        location: String::new(),
        native: Some(read(
            "type = \"object\"\nproperties = { x = { type = \"string\", pattern = \"^(a{1000}){1000}$\" } }",
        )),
        json: None,
    };
    assert_eq!(
        code(validate(&doc, &[schema], "").unwrap_err()),
        "KIVO_VALIDATION"
    );
}

#[test]
fn source_resolution_and_metadata() {
    let source = b"pub define base = 0x1f90\nserver (@version = 1) { port = $base }\n";
    let parsed = parse_source(source).unwrap();
    assert_eq!(parsed.bytes(), source);
    let doc = parsed.resolve(Options::default()).unwrap();
    let server = doc.root.get("server").unwrap();
    assert_eq!(
        server.attributes[&Name::local("version")],
        parse_number("1").unwrap()
    );
    assert_eq!(server.get("port").unwrap(), &parse_number("8080").unwrap());
    assert_eq!(read(&canonical(&doc.root).unwrap()), doc.root);
}

#[test]
fn unicode_and_exact_numbers() {
    let v = read("é = \"é\"\né = \"é\"\n𑼂 = 9007199254740993\n");
    assert_ne!(v.get("é"), v.get("é"));
    assert_eq!(
        parse_number("0x20000000000001").unwrap(),
        parse_number("9007199254740993").unwrap()
    );
    assert!(parse_source("😀 = 1".as_bytes()).is_err());
    assert!(parse_number(&"1".repeat(4096)).is_ok());
    assert_eq!(
        code(parse_number(&"1".repeat(4097)).unwrap_err()),
        "KIVO_RESOURCE"
    );
}

#[test]
fn formatting_preserves_source_semantics_and_is_idempotent() {
    let s = b"// header\nserver = {\n a = 1 // note\n b = [2, 3] /* tail */\n}\n";
    let expected = read(std::str::from_utf8(s).unwrap());
    for mode in [
        FormatMode::Standard,
        FormatMode::Inline,
        FormatMode::Compact,
    ] {
        let formatted = format(s, mode).unwrap();
        assert!(
            formatted.contains("// header")
                && formatted.contains("// note")
                && formatted.contains("/* tail */")
        );
        assert_eq!(read(&formatted), expected, "{mode:?}: {formatted}");
        assert_eq!(
            format(formatted.as_bytes(), mode).unwrap(),
            formatted,
            "{mode:?}"
        );
    }
}

#[test]
fn import_suffix_resolves_only_the_expanded_authorised_file() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let from = root.join("app.kivo").to_string_lossy().into_owned();
    let bare = root.join("defaults.conf");
    let expanded = root.join("defaults.conf.kivo");
    fs::write(&bare, "pub define port = 1").unwrap();
    let grant = |path: std::path::PathBuf| {
        FileResolver::new([FileGrant {
            kind: ResourceKind::Import,
            path,
        }])
        .unwrap()
    };
    let bare_only = grant(bare.clone());
    assert!(
        bare_only
            .resolve(&from, "defaults.conf", ResourceKind::Import)
            .is_err()
    );
    fs::write(&expanded, "pub define port = 8080").unwrap();
    assert!(
        bare_only
            .resolve(&from, "defaults.conf", ResourceKind::Import)
            .is_err()
    );
    let resolver = grant(expanded);
    let snapshot = resolver
        .resolve(&from, "defaults.conf", ResourceKind::Import)
        .unwrap();
    assert_eq!(snapshot.content, b"pub define port = 8080");
    let options = Options {
        identity: from,
        resolver: Some(Arc::new(resolver)),
        ..Default::default()
    };
    assert!(
        read_document(
            b"import { port } from \"defaults.conf\"\nx = $port",
            options
        )
        .is_ok()
    );
}

#[test]
fn file_authority_and_nested_schema_references() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(root.join("rule.json"), r#"{"$ref":"shared.json"}"#).unwrap();
    fs::write(
        root.join("shared.json"),
        r#"{"type":"object","required":["x"]}"#,
    )
    .unwrap();
    let resolver = FileResolver::new([FileGrant {
        kind: ResourceKind::Schema,
        path: root.into(),
    }])
    .unwrap();
    let identity = root.join("app.kivo").to_string_lossy().into_owned();
    let options = Options {
        identity: identity.clone(),
        resolver: Some(Arc::new(resolver.clone())),
        ..Options::default()
    };
    let doc = read_document(b"y = 1", options).unwrap();
    let association = Association {
        format: "json".into(),
        location: "rule.json".into(),
        native: None,
        json: None,
    };
    let e = validate(&doc, &[association], "json-compatible").unwrap_err();
    assert_eq!(code(e.clone()), "KIVO_VALIDATION");
    assert_eq!(e.0[0].path[0]["name"]["local"], "x");
    assert!(
        resolver
            .resolve(&identity, "rule.json", ResourceKind::Import)
            .is_err()
    );
    let only = FileResolver::new([FileGrant {
        kind: ResourceKind::Schema,
        path: root.join("rule.json"),
    }])
    .unwrap();
    let doc = read_document(
        b"x = 1",
        Options {
            identity,
            resolver: Some(Arc::new(only)),
            ..Options::default()
        },
    )
    .unwrap();
    let a = Association {
        format: "json".into(),
        location: "rule.json".into(),
        native: None,
        json: None,
    };
    assert_eq!(
        code(validate(&doc, &[a], "json-compatible").unwrap_err()),
        "KIVO_AUTHORITY"
    );
}

#[test]
fn lossless_roundtrips_and_rejects_unsafe_inputs() {
    let v = read(
        "namespace n = \"urn:example:n\"\nserver (@n:version = 1) { host = \"localhost\" }\nitems = [first = 1, 2]",
    );
    let o = ConversionOptions {
        mode: "lossless".into(),
        ..Default::default()
    };
    for format in ["json", "jsonld", "xml", "yaml", "toml"] {
        let b = encode_external(&v, format, &o).unwrap();
        assert_eq!(
            decode_external(&b, format, &o, &Options::default()).unwrap(),
            v,
            "{format}"
        );
    }
    for (format, source) in [
        ("json", r#"{"x":1,"x":2}"#),
        (
            "xml",
            r#"<!DOCTYPE x SYSTEM "https://example.invalid/dtd"><x/>"#,
        ),
        ("yaml", "x: !custom value"),
        ("toml", "date = 1979-05-27"),
    ] {
        assert!(
            decode_external(
                source.as_bytes(),
                format,
                &Default::default(),
                &Default::default()
            )
            .is_err(),
            "{format}"
        );
    }
}

#[test]
fn malformed_native_values_are_rejected() {
    let bad = Value::new(Kind::Number("01".into()));
    assert!(validate_value(&bad).is_err());
    assert!(canonical(&bad).is_err());
    assert!(encode_external(&bad, "json", &Default::default()).is_err());
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(128))]
    #[test]
    fn canonical_and_format_roundtrip(n in -1_000_000i64..1_000_000, text in "[a-zA-Z0-9 ]{0,32}") {
        let s=format!("name = {}\nvalues = [{n}, true, null]\n",serde_json::to_string(&text).unwrap());
        let v=read(&s);
        let c=canonical(&v).unwrap();
        prop_assert_eq!(read(&c),v.clone());
        prop_assert_eq!(canonical(&read(&c)).unwrap(),c);
        for m in [FormatMode::Standard,FormatMode::Inline,FormatMode::Compact] {
            let f=format(s.as_bytes(),m).unwrap();
            prop_assert_eq!(read(&f),v.clone());
            prop_assert_eq!(format(f.as_bytes(),m).unwrap(),f);
        }
    }
}
#[test]
fn external_numbers_are_never_silently_rounded() {
    for (format, source) in [
        ("yaml", "x: 0.1000000000000000000000000001\n"),
        ("toml", "x = 0.1000000000000000000000000001\n"),
    ] {
        let v = decode_external(
            source.as_bytes(),
            format,
            &Default::default(),
            &Default::default(),
        )
        .unwrap();
        assert_eq!(
            v.get("x").unwrap(),
            &parse_number("0.1000000000000000000000000001").unwrap()
        );
    }
    let v = read("x = 0.1");
    assert!(encode_external(&v, "toml", &Default::default()).is_err());
    assert!(
        decode_external(
            b"x: &a [*a]",
            "yaml",
            &Default::default(),
            &Default::default()
        )
        .is_err()
    );
    assert!(
        decode_external(
            b"x: 1\nx: 2",
            "yaml",
            &Default::default(),
            &Default::default()
        )
        .is_err()
    );
}

#[test]
fn jsonld_processing_and_context_authority() {
    let input=br#"{"@context":{"name":"https://example.org/name"},"@id":"https://example.org/a","name":"Alice"}"#;
    let opts = Options::default();
    let expanded = kivo::ld_expand(input, &opts).unwrap();
    let v: serde_json::Value = serde_json::from_slice(&expanded).unwrap();
    assert_eq!(v[0]["https://example.org/name"][0]["@value"], "Alice");
    let compact = kivo::ld_compact(
        input,
        br#"{"@context":{"name":"https://example.org/name"}}"#,
        &opts,
    )
    .unwrap();
    assert!(std::str::from_utf8(&compact).unwrap().contains("Alice"));
    assert!(!kivo::ld_flatten(input, &opts).unwrap().is_empty());
    let rdf = kivo::ld_to_rdf(input, &opts).unwrap();
    assert!(
        std::str::from_utf8(&rdf)
            .unwrap()
            .contains("<https://example.org/name>")
    );
    let denied = br#"{"@context":"https://example.invalid/context","name":"x"}"#;
    assert_eq!(
        code(kivo::ld_expand(denied, &opts).unwrap_err()),
        "KIVO_AUTHORITY"
    );
}

#[test]
fn lossless_jsonld_checks_semantic_projection() {
    let value = read("person { name = \"Alice\" }");
    let options = ConversionOptions {
        mode: "lossless".into(),
        vocabulary: vec![
            kivo::VocabularyEntry {
                name: Name::local("person"),
                iri: "https://example.org/person".into(),
                role: "property".into(),
                ..Default::default()
            },
            kivo::VocabularyEntry {
                name: Name::local("name"),
                iri: "https://example.org/name".into(),
                role: "property".into(),
                ..Default::default()
            },
        ],
        ..Default::default()
    };
    let bytes = encode_external(&value, "jsonld", &options).unwrap();
    assert_eq!(
        decode_external(&bytes, "jsonld", &options, &Default::default()).unwrap(),
        value
    );
    let mut changed: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    changed["https://example.org/person"][0]["https://example.org/name"][0]["@value"] =
        json!("Mallory");
    assert!(
        decode_external(
            &serde_json::to_vec(&changed).unwrap(),
            "jsonld",
            &options,
            &Default::default()
        )
        .is_err()
    );
}

#[test]
fn configurable_limits_are_scoped_and_preserved_for_validation() {
    let mut limits = kivo::Limits {
        source_bytes: 3 << 20,
        pattern_work: 3,
        ..Default::default()
    };
    let input = format!("#{}", "x".repeat(2 << 20));
    assert!(kivo::read_document(input.as_bytes(), Default::default()).is_err());
    let doc = kivo::with_limits(limits, || {
        kivo::read_document(input.as_bytes(), Default::default())
    })
    .unwrap();
    assert_eq!(doc.root.kind, kivo::Kind::Object(Default::default()));
    let doc = kivo::with_limits(limits, || {
        kivo::read_document(b"schema {pattern = \"a\"}\n\"a\"", Default::default())
    })
    .unwrap();
    assert_eq!(
        code(kivo::validate(&doc, &[], "").unwrap_err()),
        "KIVO_RESOURCE"
    );
    assert!(kivo::read_document(input.as_bytes(), Default::default()).is_err());
    limits.source_bytes = kivo::Limits::maximum().source_bytes + 1;
    assert!(kivo::with_limits(limits, || Ok(())).is_err());
}
