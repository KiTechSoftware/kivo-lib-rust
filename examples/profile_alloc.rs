//! Allocation profiling for synchronous Rust APIs. Run in release mode.
use serde::{Deserialize, Serialize};
use std::{
    alloc::{GlobalAlloc, Layout, System},
    cell::Cell,
    collections::BTreeMap,
    hint::black_box,
    time::Instant,
};

#[derive(Clone, Copy, Default)]
struct Stats {
    active: bool,
    allocations: usize,
    bytes: usize,
    live: usize,
    peak: usize,
}
thread_local! { static STATS: Cell<Stats> = const { Cell::new(Stats { active: false, allocations: 0, bytes: 0, live: 0, peak: 0 }) }; }
struct Allocator;
// SAFETY: Allocation and deallocation are delegated to System with the
// original pointer and layout. The counters never access allocated memory.
unsafe impl GlobalAlloc for Allocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let ptr = unsafe { System.alloc(layout) };
        if !ptr.is_null() {
            let _ = STATS.try_with(|cell| {
                let mut s = cell.get();
                if s.active {
                    s.allocations += 1;
                    s.bytes += layout.size();
                    s.live += layout.size();
                    s.peak = s.peak.max(s.live);
                    cell.set(s);
                }
            });
        }
        ptr
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        let _ = STATS.try_with(|cell| {
            let mut s = cell.get();
            if s.active {
                s.live = s.live.saturating_sub(layout.size());
                cell.set(s);
            }
        });
        unsafe { System.dealloc(ptr, layout) };
    }
}
#[global_allocator]
static ALLOCATOR: Allocator = Allocator;

fn profile<T>(label: &str, f: impl Fn() -> T) {
    drop(black_box(f())); // warm up caches outside the measurement
    STATS.with(|s| {
        s.set(Stats {
            active: true,
            ..Default::default()
        })
    });
    let start = Instant::now();
    drop(black_box(f()));
    let elapsed = start.elapsed();
    let s = STATS.with(|s| s.replace(Stats::default()));
    println!(
        "{label}: {} allocs, {} B allocated, ~{} B peak, {:.3} ms",
        s.allocations,
        s.bytes,
        s.peak,
        elapsed.as_secs_f64() * 1e3
    );
}
#[derive(Serialize, Deserialize)]
struct Server {
    host: String,
    port: u16,
    enabled: bool,
    tags: Vec<String>,
}
#[derive(Serialize, Deserialize)]
struct Config {
    name: String,
    servers: Vec<Server>,
}
#[derive(Serialize, Deserialize)]
struct XmlServer {
    host: String,
    port: String,
}
#[derive(Serialize, Deserialize)]
struct XmlConfig {
    name: String,
    #[serde(rename = "server")]
    servers: Vec<XmlServer>,
}
#[derive(Serialize, Deserialize)]
struct Nested {
    label: String,
    count: i64,
    ratio: f64,
    children: Vec<Nested>,
}
fn nested(depth: usize, index: usize) -> Nested {
    Nested {
        label: format!("entry {index}\n\"quoted\""),
        count: -(index as i64),
        ratio: 0.5,
        children: if depth == 0 {
            Vec::new()
        } else {
            (0..3)
                .map(|i| nested(depth - 1, index * 3 + i + 1))
                .collect()
        },
    }
}
#[derive(Serialize, Deserialize)]
struct Borrowed<'a> {
    #[serde(borrow)]
    name: std::borrow::Cow<'a, str>,
    count: i64,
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
    let compact = kivo::to_compact_string(&config).unwrap();
    let canonical = kivo::to_string(&config).unwrap();
    let json = serde_json::to_string(&config).unwrap();
    profile("compact write", || {
        kivo::to_compact_string(black_box(&config)).unwrap()
    });
    profile("canonical write", || {
        kivo::to_string(black_box(&config)).unwrap()
    });
    profile("JSON write", || {
        serde_json::to_string(black_box(&config)).unwrap()
    });
    profile("compact read", || {
        kivo::from_str::<Config>(black_box(&compact)).unwrap()
    });
    profile("canonical read", || {
        kivo::from_str::<Config>(black_box(&canonical)).unwrap()
    });
    profile("JSON read", || {
        serde_json::from_str::<Config>(black_box(&json)).unwrap()
    });
    let borrowed_source = "name=\"production\"\ncount=42\n";
    profile("borrowed typed read", || {
        kivo::from_borrowed_str::<Borrowed>(black_box(borrowed_source)).unwrap()
    });
    let array = kivo::to_compact_string(&config.servers).unwrap();
    profile("streamed array write", || {
        kivo::write_sequence(std::io::sink(), black_box(&config.servers)).unwrap()
    });
    profile("streamed array read", || {
        kivo::read_sequence(black_box(array.as_bytes()), |_: Server| Ok(())).unwrap()
    });
    let xml = XmlConfig {
        name: "production".into(),
        servers: (0..1000)
            .map(|i| XmlServer {
                host: format!("server-{i}.example.org"),
                port: (8000 + i % 1000).to_string(),
            })
            .collect(),
    };
    let source = quick_xml::se::to_string(&xml).unwrap();
    profile("Kivo XML read", || {
        kivo::decode_external(
            black_box(source.as_bytes()),
            "xml",
            &Default::default(),
            &Default::default(),
        )
        .unwrap()
    });
    profile("Kivo typed XML read", || {
        kivo::from_xml_str::<XmlConfig>(black_box(&source)).unwrap()
    });
    profile("quick-xml read", || {
        quick_xml::de::from_str::<XmlConfig>(black_box(&source)).unwrap()
    });
    let map: BTreeMap<_, _> = (0..1000)
        .map(|i| (format!("key_{i:04}"), format!("line {i}\nquoted \"value\"")))
        .collect();
    let source = kivo::to_compact_string(&map).unwrap();
    profile("escaped map compact write", || {
        kivo::to_compact_string(black_box(&map)).unwrap()
    });
    profile("escaped map compact read", || {
        kivo::from_str::<BTreeMap<String, String>>(black_box(&source)).unwrap()
    });
    let deep = nested(4, 0);
    let source = kivo::to_compact_string(&deep).unwrap();
    profile("nested mixed compact write", || {
        kivo::to_compact_string(black_box(&deep)).unwrap()
    });
    profile("nested mixed compact read", || {
        kivo::from_str::<Nested>(black_box(&source)).unwrap()
    });
    let mut chain = nested(0, 0);
    for i in 1..64 {
        let mut parent = nested(0, i);
        parent.children.push(chain);
        chain = parent;
    }
    let source = kivo::to_compact_string(&chain).unwrap();
    profile("deep mixed compact read", || {
        kivo::from_str::<Nested>(black_box(&source)).unwrap()
    });
    let mixed: Vec<_> = (0..500).map(|i| nested(i % 3, i)).collect();
    let source = kivo::to_compact_string(&mixed).unwrap();
    profile("large mixed compact read", || {
        kivo::from_str::<Vec<Nested>>(black_box(&source)).unwrap()
    });
    profile("large mixed streamed read", || {
        kivo::read_sequence(black_box(source.as_bytes()), |_: Nested| Ok(())).unwrap()
    });
    let large: BTreeMap<_, _> = (0..10_000).map(|i| (format!("key_{i:05}"), i)).collect();
    let source = kivo::to_compact_string(&large).unwrap();
    profile("large map compact write", || {
        kivo::to_compact_string(black_box(&large)).unwrap()
    });
    profile("large map compact read", || {
        kivo::from_str::<BTreeMap<String, i32>>(black_box(&source)).unwrap()
    });
}
