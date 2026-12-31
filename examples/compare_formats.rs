//! Typed Serde format benchmarks, plus an ordinary XML conversion benchmark.
//! Run with: cargo run --locked --release --features full --example compare_formats
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::{fmt::Debug, hint::black_box, time::Instant};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Server {
    host: String,
    port: u16,
    enabled: bool,
    tags: Vec<String>,
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Config {
    name: String,
    servers: Vec<Server>,
}

fn pair(mut a: impl FnMut(), mut b: impl FnMut()) -> (f64, f64) {
    fn batch(n: usize, f: &mut impl FnMut()) -> f64 {
        let start = Instant::now();
        for _ in 0..n {
            f();
        }
        start.elapsed().as_secs_f64() * 1e3 / n as f64
    }
    fn calibrate(f: &mut impl FnMut()) -> usize {
        for _ in 0..3 {
            f();
        }
        let ms = batch(1, f).max(0.000001);
        (25.0 / ms).round().clamp(1.0, 100000.0) as usize
    }
    let (na, nb) = (calibrate(&mut a), calibrate(&mut b));
    let (mut x, mut y) = (Vec::new(), Vec::new());
    for i in 0..7 {
        if i % 2 == 0 {
            x.push(batch(na, &mut a));
            y.push(batch(nb, &mut b));
        } else {
            y.push(batch(nb, &mut b));
            x.push(batch(na, &mut a));
        }
    }
    x.sort_by(f64::total_cmp);
    y.sort_by(f64::total_cmp);
    (x[3], y[3])
}

fn typed<T: Serialize + DeserializeOwned + PartialEq + Debug>(
    label: &str,
    value: &T,
    encode: impl Fn(&T) -> String,
    decode: impl Fn(&str) -> T,
) {
    let k = kivo::to_string(value).unwrap();
    let other = encode(value);
    assert_eq!(&kivo::from_str::<T>(&k).unwrap(), value);
    assert_eq!(&decode(&other), value);
    let (kr, fr) = pair(
        || {
            black_box(kivo::from_str::<T>(black_box(&k)).unwrap());
        },
        || {
            black_box(decode(black_box(&other)));
        },
    );
    let (kw, fw) = pair(
        || {
            black_box(kivo::to_string(black_box(value)).unwrap());
        },
        || {
            black_box(encode(black_box(value)));
        },
    );
    println!(
        "{label}: Kivo {kr:.3}/{kw:.3} ms, format {fr:.3}/{fw:.3} ms read/write; {} / {} bytes",
        k.len(),
        other.len()
    );
}

#[derive(Debug, PartialEq, Serialize, Deserialize)]
struct XmlServer {
    host: String,
    port: String,
}
#[derive(Debug, PartialEq, Serialize, Deserialize)]
struct XmlConfig {
    name: String,
    #[serde(rename = "server")]
    servers: Vec<XmlServer>,
}
fn xml(count: usize) {
    let config = XmlConfig {
        name: "production".into(),
        servers: (0..count)
            .map(|i| XmlServer {
                host: format!("server-{i}.example.org"),
                port: (8000 + i % 1000).to_string(),
            })
            .collect(),
    };
    let xml = quick_xml::se::to_string(&config).unwrap();
    let opts = kivo::ConversionOptions::default();
    let value = kivo::decode_external(xml.as_bytes(), "xml", &opts, &Default::default()).unwrap();
    let encoded = kivo::encode_external(&value, "xml", &opts).unwrap();
    let restored = kivo::decode_external(&encoded, "xml", &opts, &Default::default()).unwrap();
    assert_eq!(value, restored);
    assert_eq!(
        quick_xml::de::from_reader::<_, XmlConfig>(encoded.as_slice()).unwrap(),
        config
    );
    assert_eq!(kivo::from_xml_str::<XmlConfig>(&xml).unwrap(), config);
    let (typed_read, quick_read) = pair(
        || {
            black_box(kivo::from_xml_str::<XmlConfig>(black_box(&xml)).unwrap());
        },
        || {
            black_box(quick_xml::de::from_str::<XmlConfig>(black_box(&xml)).unwrap());
        },
    );
    let (kr, fr) = pair(
        || {
            black_box(
                kivo::decode_external(black_box(xml.as_bytes()), "xml", &opts, &Default::default())
                    .unwrap(),
            );
        },
        || {
            black_box(quick_xml::de::from_str::<XmlConfig>(black_box(&xml)).unwrap());
        },
    );
    let (kw, fw) = pair(
        || {
            black_box(kivo::encode_external(black_box(&value), "xml", &opts).unwrap());
        },
        || {
            black_box(quick_xml::se::to_string(black_box(&config)).unwrap());
        },
    );
    println!(
        "XML {count} servers: Kivo {kr:.3}/{kw:.3} ms, quick-xml {fr:.3}/{fw:.3} ms read/write; {} / {} bytes",
        encoded.len(),
        xml.len()
    );
    println!(
        "Typed XML {count} servers: Kivo {typed_read:.3} ms, quick-xml {quick_read:.3} ms read"
    );
}
fn main() {
    println!(
        "XML reports native conversion and typed reading separately. Other formats use typed read/write."
    );
    let json_only = std::env::args().any(|arg| arg == "--json-only");
    for count in [10, 100, 1000]
        .into_iter()
        .filter(|&n| !json_only || n == 1000)
    {
        let config = Config {
            name: "production".into(),
            servers: (0..count)
                .map(|i| Server {
                    host: format!("server-{i}.example.org"),
                    port: 8000 + (i % 1000) as u16,
                    enabled: i % 2 == 0,
                    tags: vec!["api".into(), "primary".into()],
                })
                .collect(),
        };
        typed(
            &format!("JSON {count} servers"),
            &config,
            |v| serde_json::to_string(v).unwrap(),
            |s| serde_json::from_str(s).unwrap(),
        );
        let compact = kivo::to_compact_string(&config).unwrap();
        assert_eq!(kivo::from_str::<Config>(&compact).unwrap(), config);
        let (kw, jw) = pair(
            || {
                black_box(kivo::to_compact_string(black_box(&config)).unwrap());
            },
            || {
                black_box(serde_json::to_string(black_box(&config)).unwrap());
            },
        );
        let json = serde_json::to_string(&config).unwrap();
        let (kr, jr) = pair(
            || {
                black_box(kivo::from_str::<Config>(black_box(&compact)).unwrap());
            },
            || {
                black_box(serde_json::from_str::<Config>(black_box(&json)).unwrap());
            },
        );
        println!(
            "Compact {count} servers: Kivo {kr:.3}/{kw:.3} ms, JSON {jr:.3}/{jw:.3} ms read/write; {} bytes",
            compact.len()
        );
        if json_only {
            continue;
        }
        typed(
            &format!("TOML {count} servers"),
            &config,
            |v| toml::to_string(v).unwrap(),
            |s| toml::from_str(s).unwrap(),
        );
        typed(
            &format!("YAML {count} servers"),
            &config,
            |v| serde_norway::to_string(v).unwrap(),
            |s| serde_norway::from_str(s).unwrap(),
        );
        xml(count);
    }
}
