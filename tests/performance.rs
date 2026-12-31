//! Informational release-mode timing and allocation comparison.
#![cfg(feature = "serde")]
use kivo::{Options, from_str, parse_source, to_string};
use std::{
    alloc::{GlobalAlloc, Layout, System},
    hint::black_box,
    sync::atomic::{AtomicUsize, Ordering::Relaxed},
    time::{Duration, Instant},
};

struct Measured;
static LIVE: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);
fn added(bytes: usize) {
    let live = LIVE.fetch_add(bytes, Relaxed) + bytes;
    PEAK.fetch_max(live, Relaxed);
}
// The system allocator receives the original pointer and layout unchanged.
unsafe impl GlobalAlloc for Measured {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let ptr = unsafe { System.alloc(layout) };
        if !ptr.is_null() {
            added(layout.size());
        }
        ptr
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        LIVE.fetch_sub(layout.size(), Relaxed);
        unsafe { System.dealloc(ptr, layout) };
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        let result = unsafe { System.realloc(ptr, layout, size) };
        if !result.is_null() {
            LIVE.fetch_sub(layout.size(), Relaxed);
            added(size);
        }
        result
    }
}
#[global_allocator]
static ALLOCATOR: Measured = Measured;

fn measure(mut f: impl FnMut()) -> (Duration, usize) {
    let baseline = LIVE.load(Relaxed);
    PEAK.store(baseline, Relaxed);
    let start = Instant::now();
    for _ in 0..100 {
        f();
    }
    (start.elapsed(), PEAK.load(Relaxed).saturating_sub(baseline))
}

#[test]
#[ignore = "release-mode qualification benchmark"]
fn source_and_serde_workload() {
    let source = (0..500)
        .map(|i| format!("key_{i} = {i}\n"))
        .collect::<String>();
    let parsed = parse_source(source.as_bytes()).unwrap();
    let expected = parsed.resolve(Options::default()).unwrap().root;
    let cached = measure(|| {
        black_box(parsed.resolve(Options::default()).unwrap());
    });
    let uncached = measure(|| {
        black_box(kivo::read_document(black_box(source.as_bytes()), Options::default()).unwrap());
    });
    let serde = measure(|| {
        let value: kivo::Value = from_str(black_box(&source)).unwrap();
        black_box(to_string(&value).unwrap());
    });
    assert_eq!(
        expected,
        kivo::read_document(source.as_bytes(), Options::default())
            .unwrap()
            .root
    );
    eprintln!(
        "100 iterations (elapsed, peak live allocation above baseline): cached {cached:?}, uncached {uncached:?}, parse/Serde/canonical {serde:?}"
    );
}
