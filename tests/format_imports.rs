use kivo::{FormatMode, format, parse_source};

#[test]
fn selective_imports_remain_parseable_and_idempotent_in_every_layout() {
    for source in [
        "import { port } from \"defaults.kivo\"\nx = $port\n",
        "pub import { network, logging } from \"defaults.kivo\"\n",
        "object = { import { port, host } from \"defaults.kivo\", value = $port }\n",
    ] {
        for mode in [
            FormatMode::Standard,
            FormatMode::Inline,
            FormatMode::Compact,
        ] {
            let formatted = format(source.as_bytes(), mode).unwrap();
            parse_source(formatted.as_bytes()).unwrap_or_else(|e| panic!("{formatted}: {e}"));
            assert_eq!(format(formatted.as_bytes(), mode).unwrap(), formatted);
        }
    }
}
