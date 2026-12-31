#![cfg(feature = "serde")]
use kivo::{
    from_reader, from_slice, from_str, from_value, parse_source, to_string, to_value, to_vec,
    to_writer, with_limits, Limits, Options, Value,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    io::{self, Read, Write},
};

#[derive(Debug, Serialize, Deserialize, PartialEq)]
struct Config {
    title: String,
    enabled: bool,
    port: u16,
    values: Vec<Option<i64>>,
    modes: BTreeMap<String, Mode>,
}
#[derive(Debug, Serialize, Deserialize, PartialEq)]
enum Mode {
    Off,
    Number(u32),
    Pair(String, bool),
    Named { value: i32 },
}

#[test]
fn typed_roundtrip_all_entry_points() {
    let config = Config {
        title: "Kivo 🦀 e\u{301}".into(),
        enabled: true,
        port: 8080,
        values: vec![Some(-9), None, Some(i64::MAX)],
        modes: BTreeMap::from([
            ("a".into(), Mode::Off),
            ("b".into(), Mode::Number(42)),
            ("c".into(), Mode::Pair("x".into(), false)),
            ("d".into(), Mode::Named { value: -3 }),
        ]),
    };
    let s = to_string(&config).unwrap();
    assert_eq!(s, kivo::canonical(&to_value(&config).unwrap()).unwrap());
    assert_eq!(from_str::<Config>(&s).unwrap(), config);
    assert_eq!(from_slice::<Config>(s.as_bytes()).unwrap(), config);
    assert_eq!(from_reader::<Config, _>(s.as_bytes()).unwrap(), config);
    assert_eq!(
        from_value::<Config>(&to_value(&config).unwrap()).unwrap(),
        config
    );
    assert_eq!(to_vec(&config).unwrap(), s.as_bytes());
    let mut bytes = Vec::new();
    to_writer(&mut bytes, &config).unwrap();
    assert_eq!(bytes, s.as_bytes());
}

#[test]
fn native_metadata_and_exact_numbers() {
    let source = parse_source(b"namespace n = \"urn:example:n\"\nserver (@n:version = 1) { host = \"localhost\" }\nitems = [first = 1, 2]\nlarge = 1234567890123456789012345678901234567890\n").unwrap();
    let root = source.resolve(Options::default()).unwrap().root;
    let recovered: Value = from_value(&to_value(&root).unwrap()).unwrap();
    assert_eq!(root, recovered);
    let text = to_string(&root).unwrap();
    let decoded: Value = from_str(&text).unwrap();
    assert_eq!(root, decoded);
    assert!(from_value::<BTreeMap<String, serde::de::IgnoredAny>>(&root).is_ok());
    assert!(from_str::<Vec<i32>>("[first = 1, 2]").is_err());
    assert!(from_str::<String>("x (@a = 1) = \"hello\"").is_err());
    assert!(from_str::<u128>("340282366920938463463374607431768211455").is_ok());
    assert!(from_str::<u128>("340282366920938463463374607431768211456").is_err());
    assert!(from_str::<f64>("0.1").is_err());
    for n in [0.5, -2.25, f64::MIN_POSITIVE, f64::MAX] {
        let encoded = to_string(&n).unwrap();
        assert_eq!(from_str::<f64>(&encoded).unwrap(), n);
    }
    assert!(to_string(&f64::NAN).is_err());
    assert!(to_string(&f64::INFINITY).is_err());
}

#[test]
fn native_values_inside_typed_containers() {
    #[derive(Serialize)]
    struct Mixed {
        z: Value,
        a: Vec<Value>,
        label: String,
    }
    let native = parse_source(b"namespace n = \"urn:example:n\"\nx (@n:unit = \"m\") = 42\n")
        .unwrap()
        .resolve(Options::default())
        .unwrap()
        .root;
    let mixed = Mixed {
        z: native.clone(),
        a: vec![Value::string("__kivo_native_placeholder__0"), native],
        label: "ordinary".into(),
    };
    let expected = kivo::canonical(&to_value(&mixed).unwrap()).unwrap();
    assert_eq!(to_string(&mixed).unwrap(), expected);
    let compact = kivo::to_compact_string(&mixed).unwrap();
    let decoded = kivo::read_document(compact.as_bytes(), Options::default()).unwrap();
    assert_eq!(decoded.root, to_value(&mixed).unwrap());
}

#[test]
fn compact_output_roundtrips() {
    let config = Config {
        title: "quoted \"value\"".into(),
        enabled: true,
        port: 8080,
        values: vec![Some(-9), None],
        modes: BTreeMap::from([
            ("a".into(), Mode::Off),
            ("b".into(), Mode::Pair("x".into(), false)),
            ("c".into(), Mode::Named { value: -3 }),
        ]),
    };
    let compact = kivo::to_compact_string(&config).unwrap();
    assert_eq!(from_str::<Config>(&compact).unwrap(), config);
    assert_eq!(
        kivo::read_document(compact.as_bytes(), Options::default())
            .unwrap()
            .root,
        to_value(&config).unwrap()
    );
}

#[test]
fn borrowing_and_custom_serde() {
    #[derive(Deserialize)]
    struct Borrowed<'a> {
        text: &'a str,
    }
    let v = to_value(&BTreeMap::from([("text", "hello")])).unwrap();
    assert_eq!(from_value::<Borrowed<'_>>(&v).unwrap().text, "hello");
    #[derive(Debug, PartialEq)]
    struct Custom(u32);
    impl Serialize for Custom {
        fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
            s.serialize_str(&format!("id-{}", self.0))
        }
    }
    impl<'de> Deserialize<'de> for Custom {
        fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
            let s = String::deserialize(d)?;
            s.strip_prefix("id-")
                .and_then(|n| n.parse().ok())
                .map(Custom)
                .ok_or_else(|| serde::de::Error::custom("invalid id"))
        }
    }
    assert_eq!(
        from_str::<Custom>(&to_string(&Custom(42)).unwrap()).unwrap(),
        Custom(42)
    );
}

#[test]
fn limits_io_and_source_reuse() {
    let limits = Limits {
        source_bytes: 8,
        ..Limits::default()
    };
    with_limits(limits, || {
        assert!(from_reader::<Value, _>(&b"123456789"[..]).is_err());
        Ok(())
    })
    .unwrap();
    struct Broken;
    impl Read for Broken {
        fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
            Err(io::Error::other("read failed"))
        }
    }
    impl Write for Broken {
        fn write(&mut self, _: &[u8]) -> io::Result<usize> {
            Err(io::Error::other("write failed"))
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    assert!(from_reader::<Value, _>(Broken).is_err());
    assert!(to_writer(Broken, &1).is_err());
    let source = parse_source(b"x = 1").unwrap();
    let typed: BTreeMap<String, i32> = source.deserialize(Options::default()).unwrap();
    assert_eq!(typed["x"], 1);
    let document = source.resolve(Options::default()).unwrap();
    assert_eq!(
        document.deserialize::<BTreeMap<String, i32>>().unwrap(),
        typed
    );
    assert_eq!(
        source.resolve(Options::default()).unwrap().root,
        source.clone().resolve(Options::default()).unwrap().root
    );
    with_limits(
        Limits {
            source_bytes: 2,
            ..Limits::default()
        },
        || {
            assert!(source.resolve(Options::default()).is_err());
            Ok(())
        },
    )
    .unwrap();
    assert!(from_str::<Value>("import \"secret.kivo\" as secret\nx = $secret").is_err());
}
#[test]
fn explicit_resolver_authority() {
    use kivo::{from_str_with_options, Resolver, ResourceKind, Snapshot};
    use std::sync::Arc;
    struct Granted;
    impl Resolver for Granted {
        fn resolve(&self, _: &str, path: &str, kind: ResourceKind) -> kivo::Result<Snapshot> {
            if path != "defaults.kivo" || kind != ResourceKind::Import {
                return Err(kivo::Error(vec![]));
            }
            Ok(Snapshot {
                identity: "defaults.kivo".into(),
                content: b"pub define port = 8080".to_vec(),
            })
        }
    }
    let source = "import { port } from \"defaults.kivo\"\nport = $port";
    assert!(kivo::from_str::<BTreeMap<String, u16>>(source).is_err());
    let options = Options {
        resolver: Some(Arc::new(Granted)),
        ..Default::default()
    };
    let value: BTreeMap<String, u16> = from_str_with_options(source, options).unwrap();
    assert_eq!(value["port"], 8080);
}
#[cfg(feature = "serde")]
#[test]
fn aggregate_serialization_limits() {
    use kivo::{to_value, with_limits, Limits};
    let nested = vec![vec![1u8; 4]; 4];
    with_limits(
        Limits {
            visits: 12,
            ..Default::default()
        },
        || {
            assert_eq!(to_value(&nested).unwrap_err().0[0].code, "KIVO_RESOURCE");
            assert!(to_value(&vec![1u8; 2]).is_ok());
            Ok(())
        },
    )
    .unwrap();
    with_limits(
        Limits {
            expansion_bytes: 180,
            ..Default::default()
        },
        || {
            assert_eq!(
                to_value(&vec!["x".repeat(40); 4]).unwrap_err().0[0].code,
                "KIVO_RESOURCE"
            );
            Ok(())
        },
    )
    .unwrap();
    let value = kivo::read_document(b"x = [1, 2, 3]", Default::default())
        .unwrap()
        .root;
    with_limits(
        Limits {
            expansion_bytes: 80,
            ..Default::default()
        },
        || {
            assert_eq!(to_value(&value).unwrap_err().0[0].code, "KIVO_RESOURCE");
            Ok(())
        },
    )
    .unwrap();
}

#[test]
fn nested_limit_scopes_update_serde_budget() {
    struct Scoped;
    impl Serialize for Scoped {
        fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
            let limited = with_limits(
                Limits {
                    expansion_bytes: 40,
                    ..Limits::default()
                },
                || kivo::to_string(&"x".repeat(100)),
            );
            assert!(limited.is_err());
            serializer.serialize_str("ok")
        }
    }
    assert_eq!(to_string(&Scoped).unwrap(), "\"ok\"\n");
    assert!(kivo::to_compact_string(&Scoped).is_ok());
}

#[cfg(feature = "serde")]
#[test]
fn typed_namespace_contract() {
    use kivo::{from_str, Value};
    use std::collections::BTreeMap;
    // Unused lexical declarations are source scope and do not affect typed data.
    let plain: BTreeMap<String, i32> = from_str("namespace n = \"urn:example:n\"\nx = 1").unwrap();
    assert_eq!(plain["x"], 1);
    let namespaced = "namespace n = \"urn:example:n\"\nn:x = 1";
    assert!(from_str::<BTreeMap<String, i32>>(namespaced).is_err());
    let native: Value = from_str(namespaced).unwrap();
    assert!(kivo::from_value::<Value>(&native).is_ok());
    assert!(from_str::<BTreeMap<String, i32>>("x (@a = 2) = 1").is_err());
}

#[test]
fn deserialization_aggregate_byte_boundaries() {
    use kivo::{Kind, Name};
    let text = Value::string("x".repeat(100));
    for (limit, succeeds) in [(131, false), (132, true)] {
        with_limits(
            Limits {
                expansion_bytes: limit,
                ..Default::default()
            },
            || {
                let result = from_value::<String>(&text);
                assert_eq!(result.is_ok(), succeeds);
                if let Err(error) = result {
                    assert_eq!(error.0[0].code, "KIVO_RESOURCE");
                }
                Ok(())
            },
        )
        .unwrap();
    }
    let values = Value::new(Kind::Array(
        (0..4)
            .map(|_| (None, Value::string("x".repeat(30))))
            .collect(),
    ));
    let budget = 32 + 4 * (std::mem::size_of::<(Option<Name>, Value)>() + 32 + 30);
    for (limit, succeeds) in [(budget - 1, false), (budget, true)] {
        with_limits(
            Limits {
                expansion_bytes: limit,
                ..Default::default()
            },
            || {
                let result = from_value::<Vec<String>>(&values);
                assert_eq!(result.is_ok(), succeeds);
                if let Err(error) = result {
                    assert_eq!(error.0[0].code, "KIVO_RESOURCE");
                }
                Ok(())
            },
        )
        .unwrap();
    }
}
