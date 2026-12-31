//! Compare typed, in-memory Kivo and TOML read/write costs.
//! Run with cargo run --release --features toml --example compare_toml.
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

fn measure_pair(mut a: impl FnMut(), mut b: impl FnMut()) -> (f64, f64) {
    fn calibrate(mut f: impl FnMut()) -> usize {
        for _ in 0..3 {
            f();
        }
        let start = Instant::now();
        f();
        let seconds = start.elapsed().as_secs_f64().max(1e-9);
        (0.1 / seconds).round().clamp(1.0, 100000.0) as usize
    }
    fn batch(n: usize, f: &mut impl FnMut()) -> f64 {
        let start = Instant::now();
        for _ in 0..n {
            f();
        }
        start.elapsed().as_secs_f64() * 1e3 / n as f64
    }
    let na = calibrate(&mut a);
    let nb = calibrate(&mut b);
    let (mut ta, mut tb) = (Vec::new(), Vec::new());
    for round in 0..9 {
        if round % 2 == 0 {
            ta.push(batch(na, &mut a));
            tb.push(batch(nb, &mut b));
        } else {
            tb.push(batch(nb, &mut b));
            ta.push(batch(na, &mut a));
        }
    }
    ta.sort_by(f64::total_cmp);
    tb.sort_by(f64::total_cmp);
    (ta[4], tb[4])
}

fn compare<T: Serialize + DeserializeOwned + PartialEq + Debug>(label: &str, value: &T) {
    let k = kivo::to_string(value).unwrap();
    let t = toml::to_string(value).unwrap();
    assert_eq!(&kivo::from_str::<T>(&k).unwrap(), value);
    assert_eq!(&toml::from_str::<T>(&t).unwrap(), value);
    let (kr, tr) = measure_pair(
        || {
            black_box(kivo::from_str::<T>(black_box(&k)).unwrap());
        },
        || {
            black_box(toml::from_str::<T>(black_box(&t)).unwrap());
        },
    );
    let (kw, tw) = measure_pair(
        || {
            black_box(kivo::to_string(black_box(value)).unwrap());
        },
        || {
            black_box(toml::to_string(black_box(value)).unwrap());
        },
    );
    println!(
        "{label}: Kivo read {kr:.3} ms write {kw:.3} ms ({} B); TOML read {tr:.3} ms write {tw:.3} ms ({} B)",
        k.len(),
        t.len()
    );
}

fn main() {
    for count in [1, 10, 100, 1000] {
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
        compare(&format!("{count} servers"), &config);
    }
    for count in [10, 100, 1000] {
        let flat: std::collections::BTreeMap<_, _> =
            (0..count).map(|i| (format!("key_{i:04}"), i)).collect();
        compare(&format!("{count} integer fields"), &flat);
        let strings: std::collections::BTreeMap<_, _> = (0..count)
            .map(|i| (format!("key_{i:04}"), format!("line {i}\nquoted \"value\"")))
            .collect();
        compare(&format!("{count} escaped strings"), &strings);
    }
}
