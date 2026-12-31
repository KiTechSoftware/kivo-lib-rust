//! Native Kivo 1.0 processing.
mod canonical;
#[cfg(any(feature = "yaml", feature = "toml"))]
mod external_syntax;
mod file_resolver;
mod format;
mod interchange;
#[cfg(feature = "jsonld")]
mod ld;
#[cfg(feature = "jsonld")]
mod ld_processing;
mod lexer;
mod limits;
mod native;
mod parser;
mod resolve;
mod schema;
#[cfg(feature = "serde")]
mod serde_native;
mod simple;
mod tooling;
#[cfg(feature = "xml")]
mod xml;
#[cfg(all(feature = "xml", feature = "serde"))]
mod xml_serde;
#[rustfmt::skip]
mod unicode18;

pub use canonical::canonical;
pub use format::{FormatMode, format};
#[cfg(any(
    feature = "json",
    feature = "jsonld",
    feature = "xml",
    feature = "yaml",
    feature = "toml"
))]
pub use interchange::{
    AttributeMapping, ConversionOptions, VocabularyEntry, decode_envelope, decode_external,
    encode_external,
};
#[cfg(feature = "jsonld")]
pub use ld::{decode as decode_jsonld, encode as encode_jsonld};
pub use limits::{Limits, with_limits};
pub use native::{
    Diagnostic, Error, Kind, MAX_SOURCE, Name, Result, Span, Value, parse_number, validate_value,
};
pub use resolve::{
    Association, Document, Options, Resolver, ResourceKind, Snapshot, import_path, read_document,
};
pub use schema::validate;

pub use file_resolver::{FileGrant, FileResolver};
#[cfg(all(feature = "xml", feature = "serde"))]
pub use xml_serde::from_xml_str;

/// Parsed source, retaining its exact bytes for source-oriented tooling.
#[derive(Clone, Debug)]
pub struct Source {
    bytes: Vec<u8>,
    parsed: std::sync::Arc<(Vec<lexer::Token>, Vec<parser::Statement>)>,
    limits: Limits,
}
impl Source {
    /// Index declarations and references without resolving external resources.
    pub fn analysis(&self) -> Analysis {
        tooling::analyse(&self.parsed.1, self.bytes.len())
    }
    /// Source-order spreads and explicit replacements, without resolving data.
    pub fn composition_sites(&self) -> Vec<CompositionSite> {
        tooling::composition_sites(&self.parsed.1)
    }
    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }
    /// Resolve this cached source with explicit authority and deserialize its root.
    #[cfg(feature = "serde")]
    pub fn deserialize<T: serde::de::DeserializeOwned>(&self, options: Options) -> Result<T> {
        from_value(&self.resolve(options)?.root)
    }
    pub fn resolve(&self, options: Options) -> Result<Document> {
        if self.limits != limits::current() {
            return read_document(&self.bytes, options);
        }
        resolve::resolve_parsed(self.bytes.len(), &self.parsed.0, &self.parsed.1, options)
    }
}
/// Parse syntax without resolving references or accessing external resources.
pub fn parse_source(bytes: &[u8]) -> Result<Source> {
    let parsed = parser::parse(bytes)?;
    Ok(Source {
        bytes: bytes.to_vec(),
        parsed: std::sync::Arc::new(parsed),
        limits: limits::current(),
    })
}

#[cfg(feature = "jsonld")]
pub use ld_processing::{ld_compact, ld_expand, ld_flatten, ld_to_rdf};

#[cfg(feature = "serde")]
pub use serde_native::{
    from_borrowed_str, from_reader, from_reader_with_options, from_slice, from_slice_with_options,
    from_str, from_str_with_options, from_value, read_fields, read_sequence, to_compact_string,
    to_string, to_value, to_vec, to_writer, write_fields, write_sequence,
};

#[cfg(feature = "serde")]
impl Document {
    /// Deserialize the resolved root without reparsing the source.
    pub fn deserialize<'de, T: serde::Deserialize<'de>>(&'de self) -> Result<T> {
        from_value(&self.root)
    }
}

pub use tooling::{
    Analysis, ByteSpan, CompositionKind, CompositionSite, ImportTarget, Occurrence, Symbol,
    SymbolKind,
};
