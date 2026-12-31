#![cfg(feature = "serde")]
use serde::{Deserialize, Serialize};
use std::{
    borrow::Cow,
    io::{self, Read, Write},
};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
enum Event {
    Empty,
    Number(i64),
    Pair(u8, String),
    Record { name: String, flags: Vec<bool> },
}

#[test]
fn compact_variants_and_streamed_arrays_round_trip() {
    let values = vec![
        Event::Empty,
        Event::Number(i64::MIN),
        Event::Pair(255, "a, ] \" \\ é".into()),
        Event::Record {
            name: "x".into(),
            flags: vec![true, false],
        },
    ];
    let compact = kivo::to_compact_string(&values).unwrap();
    assert_eq!(kivo::from_str::<Vec<Event>>(&compact).unwrap(), values);
    let mut bytes = Vec::new();
    kivo::write_sequence(&mut bytes, &values).unwrap();
    assert_eq!(bytes, compact.as_bytes());
    let mut recovered = Vec::new();
    kivo::read_sequence(bytes.as_slice(), |value: Event| {
        recovered.push(value);
        Ok(())
    })
    .unwrap();
    assert_eq!(recovered, values);
}

#[test]
fn incremental_reader_handles_comments_and_nested_delimiters() {
    let input = b"[1, /* , ] /* nested */ */ 2, # comma,\n 3, ]";
    let mut values = Vec::new();
    kivo::read_sequence(input.as_slice(), |n: i32| {
        values.push(n);
        Ok(())
    })
    .unwrap();
    assert_eq!(values, [1, 2, 3]);
    let input = "[\"a, ]\", '''multi,\n] line''', 'plain']";
    let mut values = Vec::new();
    kivo::read_sequence(input.as_bytes(), |s: String| {
        values.push(s);
        Ok(())
    })
    .unwrap();
    assert_eq!(values, ["a, ]", "multi,\n] line", "plain"]);
    for input in ["[1,,2]", "[1", "[1] junk", "[{]"] {
        assert!(
            kivo::read_sequence(input.as_bytes(), |_: i32| Ok(())).is_err(),
            "{input}"
        );
    }
}

#[test]
fn root_fields_stream_and_reject_duplicates() {
    let fields = [("alpha", vec![1, 2]), ("beta", vec![3, 4])];
    let mut output = Vec::new();
    kivo::write_fields(&mut output, fields.clone()).unwrap();
    let mut decoded = Vec::new();
    kivo::read_fields(output.as_slice(), |key, value: Vec<i32>| {
        decoded.push((key, value));
        Ok(())
    })
    .unwrap();
    assert_eq!(decoded, fields.map(|(k, v)| (k.to_owned(), v)));
    assert!(kivo::write_fields(Vec::new(), [("x", 1), ("x", 2)]).is_err());
    assert!(kivo::read_fields(b"x=1\nx=2\n".as_slice(), |_, _: i32| Ok(())).is_err());
    kivo::read_fields(b"{}\n".as_slice(), |_, _: i32| Ok(())).unwrap();
}

#[test]
fn borrows_from_fast_and_general_syntax() {
    #[derive(Deserialize)]
    struct Borrow<'a> {
        name: &'a str,
        #[serde(borrow)]
        escaped: Cow<'a, str>,
    }
    for source in [
        "name=\"hello\"\nescaped=\"a\\nb\"\n",
        "name = 'hello'; escaped = \"a\\nb\"",
    ] {
        let value: Borrow<'_> = kivo::from_borrowed_str(source).unwrap();
        assert_eq!(value.name, "hello");
        let start = source.as_ptr() as usize;
        assert!((start..start + source.len()).contains(&(value.name.as_ptr() as usize)));
        assert_eq!(value.escaped, "a\nb");
        assert!(matches!(value.escaped, Cow::Owned(_)));
    }
    let result: kivo::Result<Borrow<'_>> =
        kivo::from_borrowed_str("name=\"he\\nllo\"\nescaped=\"x\"\n");
    assert!(result.is_err());
}

struct SlowReader<'a>(&'a [u8], usize);
impl Read for SlowReader<'_> {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        let n = out.len().min(self.0.len()).min(17);
        out[..n].copy_from_slice(&self.0[..n]);
        self.0 = &self.0[n..];
        self.1 += n;
        Ok(n)
    }
}
struct Broken;
impl Write for Broken {
    fn write(&mut self, _: &[u8]) -> io::Result<usize> {
        Err(io::Error::other("broken"))
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
#[test]
fn bounded_and_fallible_streams() {
    let input = format!("[{}]", vec!["123"; 2000].join(","));
    let mut reader = SlowReader(input.as_bytes(), 0);
    let mut count = 0;
    kivo::read_sequence(&mut reader, |_: i32| {
        count += 1;
        Ok(())
    })
    .unwrap();
    assert_eq!(count, 2000);
    assert_eq!(reader.1, input.len());
    assert!(kivo::write_sequence(Broken, [1, 2]).is_err());
    kivo::with_limits(
        kivo::Limits {
            source_bytes: 5,
            ..Default::default()
        },
        || {
            assert!(kivo::read_sequence(input.as_bytes(), |_: i32| Ok(())).is_err());
            Ok(())
        },
    )
    .unwrap();
    kivo::with_limits(
        kivo::Limits {
            source_bytes: 3,
            ..Default::default()
        },
        || {
            let mut value = 0;
            kivo::read_sequence(b"[1]".as_slice(), |n: i32| {
                value = n;
                Ok(())
            })?;
            assert_eq!(value, 1);
            Ok(())
        },
    )
    .unwrap();
}

#[test]
fn streams_make_progress_before_eof() {
    use std::{cell::Cell, rc::Rc};
    struct Reader<'a>(&'a [u8], Rc<Cell<usize>>);
    impl Read for Reader<'_> {
        fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
            let n = out.len().min(self.0.len()).min(31);
            out[..n].copy_from_slice(&self.0[..n]);
            self.0 = &self.0[n..];
            self.1.set(self.1.get() + n);
            Ok(n)
        }
    }
    struct Writer(Rc<Cell<usize>>);
    impl Write for Writer {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.0.set(self.0.get() + bytes.len());
            Ok(bytes.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    let source = format!("# header [\n[{}]", vec!["123"; 5000].join(","));
    let read = Rc::new(Cell::new(0));
    let mut first = true;
    kivo::read_sequence(Reader(source.as_bytes(), read.clone()), |_: i32| {
        if first {
            assert!(read.get() < source.len());
            first = false;
        }
        Ok(())
    })
    .unwrap();
    let written = Rc::new(Cell::new(0));
    let values = (0..100).map(|i| {
        if i == 99 {
            assert!(written.get() > 0);
        }
        "x".repeat(1024)
    });
    kivo::write_sequence(Writer(written.clone()), values).unwrap();
    assert!(written.get() > 100_000);
}
