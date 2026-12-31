#![cfg(all(feature = "xml", feature = "serde"))]
use serde::Deserialize;

#[derive(Debug, PartialEq, Deserialize)]
struct Config {
    name: String,
    #[serde(rename = "server")]
    servers: Vec<Server>,
}
#[derive(Debug, PartialEq, Deserialize)]
struct Server {
    host: String,
    port: u16,
    enabled: bool,
}
#[test]
fn typed_xml_reads_sequences_and_scalars() {
    let source = "<config><name>A &amp; B</name><server><host>one</host><port>80</port><enabled>true</enabled></server><server><host>two</host><port>443</port><enabled>false</enabled></server></config>";
    assert_eq!(
        kivo::from_xml_str::<Config>(source).unwrap(),
        Config {
            name: "A & B".into(),
            servers: vec![
                Server {
                    host: "one".into(),
                    port: 80,
                    enabled: true
                },
                Server {
                    host: "two".into(),
                    port: 443,
                    enabled: false
                },
            ],
        }
    );
}
#[test]
fn typed_xml_attributes_and_text() {
    #[derive(Debug, PartialEq, Deserialize)]
    struct Entry {
        #[serde(rename = "@id")]
        id: String,
        #[serde(rename = "$text")]
        text: String,
    }
    assert_eq!(
        kivo::from_xml_str::<Entry>("<entry id=\"a\">hello</entry>").unwrap(),
        Entry {
            id: "a".into(),
            text: "hello".into()
        }
    );
}
#[test]
fn typed_xml_rejects_unsafe_or_unsupported_inputs() {
    for source in [
        "<!DOCTYPE a [<!ENTITY x 'boom'>]><a>&x;</a>",
        "<a xmlns=\"urn:x\">x</a>",
        "<a>text<b/></a>",
        "<a><b/></c>",
        "<a/><b/>",
        "<a>&unknown;</a>",
        "<1>bad name</1>",
        "<a x=\"<\"/>",
    ] {
        assert!(
            kivo::from_xml_str::<serde::de::IgnoredAny>(source).is_err(),
            "{source}"
        );
    }
    kivo::with_limits(
        kivo::Limits {
            nesting: 1,
            ..Default::default()
        },
        || {
            assert!(kivo::from_xml_str::<serde::de::IgnoredAny>("<a><b><c/></b></a>").is_err());
            Ok(())
        },
    )
    .unwrap();
}
