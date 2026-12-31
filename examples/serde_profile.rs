//! Informational timings for typed Serde and native processing.
//! Run with cargo run --release --example serde_profile.
use serde::{Deserialize, Serialize};
use std::{hint::black_box, time::Instant};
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
fn measure(mut f: impl FnMut()) -> f64 {
    for _ in 0..3 {
        f()
    }
    let t = Instant::now();
    f();
    let one = t.elapsed().as_secs_f64().max(1e-9);
    let n = (0.25 / one).round().clamp(1.0, 100000.0) as usize;
    let mut times = Vec::new();
    for _ in 0..5 {
        let t = Instant::now();
        for _ in 0..n {
            f()
        }
        times.push(t.elapsed().as_secs_f64() * 1e3 / n as f64);
    }
    times.sort_by(f64::total_cmp);
    times[2]
}
fn main() {
    let config = Config {
        name: "production".into(),
        servers: (0..1000)
            .map(|i| Server {
                host: format!("server-{i}.example.org"),
                port: 8000 + (i % 1000) as u16,
                enabled: i % 2 == 0,
                tags: vec!["api".into(), "primary".into()],
            })
            .collect(),
    };
    let value = kivo::to_value(&config).unwrap();
    let text = kivo::canonical(&value).unwrap();
    let source = kivo::parse_source(text.as_bytes()).unwrap();
    macro_rules! m {
        ($name:literal,$f:expr) => {{
            let ms = measure(|| {
                black_box($f);
            });
            println!("{}: {ms:.3} ms", $name);
        }};
    }
    m!("to_value", kivo::to_value(black_box(&config)).unwrap());
    m!("canonical", kivo::canonical(black_box(&value)).unwrap());
    m!("to_string", kivo::to_string(black_box(&config)).unwrap());
    m!(
        "parse_source",
        kivo::parse_source(black_box(text.as_bytes())).unwrap()
    );
    m!(
        "resolve_cached",
        source.resolve(kivo::Options::default()).unwrap()
    );
    m!(
        "read_document",
        kivo::read_document(black_box(text.as_bytes()), kivo::Options::default()).unwrap()
    );
    m!(
        "from_value",
        kivo::from_value::<Config>(black_box(&value)).unwrap()
    );
    m!(
        "from_str",
        kivo::from_str::<Config>(black_box(&text)).unwrap()
    );
}
