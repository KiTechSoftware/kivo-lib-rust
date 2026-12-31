use kivo::{SymbolKind, parse_source};

#[test]
fn source_index_tracks_scopes_namespaces_and_selectors() {
    let text = r#"namespace a = "urn:one"
namespace b = "urn:one"
define port = 8080
define server = (@version = 1) {
    a:host = "local"
    nested = { value = $port }
}
result = $server.b:host
version = $server.@version
inner = {
    define port = 9000
    selected = $port
}
"#;
    let a = parse_source(text.as_bytes()).unwrap().analysis();
    let target = |needle: &str, shift: usize| {
        let at = text.find(needle).unwrap() + shift;
        let occurrence = a.occurrence_at(at).unwrap();
        &a.symbols[occurrence.target.unwrap()]
    };
    assert_eq!(
        target("$port", 1).span.start,
        text.find("port = 8080").unwrap()
    );
    let inner = text.rfind("$port").unwrap();
    let inner_target = a.occurrence_at(inner + 1).unwrap().target.unwrap();
    assert_eq!(
        a.symbols[inner_target].span.start,
        text.find("port = 9000").unwrap()
    );
    assert_eq!(target("$server.b:host", 10).name, "host");
    assert_eq!(target("$server.b:host", 8).kind, SymbolKind::Namespace);
    assert_eq!(target("$server.@version", 9).kind, SymbolKind::Attribute);
    let server = a.symbols.iter().position(|s| s.name == "server").unwrap();
    assert!(
        a.members_of(server)
            .iter()
            .any(|id| a.symbols[*id].name == "nested")
    );
}
