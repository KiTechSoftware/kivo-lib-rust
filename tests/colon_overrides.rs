use kivo::{FormatMode, Options, canonical, format, read_document};

fn canonical_source(source: &str) -> String {
    let doc = read_document(source.as_bytes(), Options::default()).unwrap();
    canonical(&doc.root).unwrap()
}

#[test]
fn colon_overrides_match_explicit_overrides() {
    for (source, equivalent) in [
        (
            "x = 1\nx := 2\nx := 3\n",
            "x = 1\noverride x = 2\noverride x = 3\n",
        ),
        (
            "define d { x = 1 }\nobj { ...d, x := 2 }\n",
            "define d { x = 1 }\nobj { ...d, override x = 2 }\n",
        ),
        (
            "namespace p = \"urn:x\"\np:x = 1\np:x := 2\n",
            "namespace p = \"urn:x\"\np:x = 1\noverride p:x = 2\n",
        ),
        (
            "\"a b\" = (@unit = \"m\") 1\n\"a b\" := (@unit = \"s\") 2\n",
            "\"a b\" = (@unit = \"m\") 1\noverride \"a b\" = (@unit = \"s\") 2\n",
        ),
    ] {
        let expected = canonical_source(equivalent);
        assert_eq!(canonical_source(source), expected);
        for mode in [
            FormatMode::Standard,
            FormatMode::Inline,
            FormatMode::Compact,
        ] {
            let formatted = format(source.as_bytes(), mode).unwrap();
            assert!(formatted.contains(if mode == FormatMode::Compact {
                ":="
            } else {
                " := "
            }));
            assert_eq!(canonical_source(&formatted), expected);
            assert_eq!(format(formatted.as_bytes(), mode).unwrap(), formatted);
        }
    }
}

#[test]
fn invalid_colon_overrides_are_rejected() {
    for source in [
        "x := 2",
        "x := 2\nx = 1",
        "x = 1\nx : = 2",
        "x = [a := 1]",
        "x = 1\nx := ",
        "define d { x = 1 }\n...d\nx := 2\n...d",
    ] {
        assert!(
            read_document(source.as_bytes(), Options::default()).is_err(),
            "{source}"
        );
    }
}
