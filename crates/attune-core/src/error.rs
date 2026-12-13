use miette::{Diagnostic, NamedSource, SourceSpan};
use std::path::PathBuf;
use thiserror::Error;

pub type CoreResult<T> = Result<T, CoreError>;

#[derive(Debug, Error, Diagnostic)]
#[error("failed to parse TOML configuration `{path}`: {message}")]
#[diagnostic(code(attune::config::parse))]
pub struct ConfigParseError {
    pub path: PathBuf,
    pub message: String,
    #[source_code]
    pub src: NamedSource<String>,
    #[label("parse error here")]
    pub span: Option<SourceSpan>,
}

#[derive(Debug, Error, Diagnostic)]
pub enum CoreError {
    #[error("failed to read configuration file `{path}`: {source}")]
    #[diagnostic(code(attune::config::io))]
    ConfigIo {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },

    #[error(transparent)]
    #[diagnostic(transparent)]
    ConfigParse(#[from] Box<ConfigParseError>),

    #[error("cyclic `extends` detected while loading `{path}`")]
    #[diagnostic(code(attune::config::cycle))]
    ConfigCycle { path: PathBuf },

    #[error("unsupported config schema_version {found}; supported: {expected}")]
    #[diagnostic(code(attune::config::schema_version))]
    UnsupportedSchemaVersion { found: u32, expected: u32 },

    #[error("invalid catalog definition: {0}")]
    #[diagnostic(code(attune::catalog::invalid))]
    CatalogInvalid(String),

    #[error("execution plan contains a dependency cycle involving `{0}`")]
    #[diagnostic(code(attune::planner::cycle))]
    PlanCycle(String),

    #[error("provider `{0}` is not registered or unavailable")]
    #[diagnostic(code(attune::provider::missing))]
    ProviderUnavailable(String),

    #[error("provider error: {0}")]
    #[diagnostic(code(attune::provider::error))]
    Provider(#[from] attune_provider_api::ProviderError),

    #[error("ledger I/O error at `{path}`: {source}")]
    #[diagnostic(code(attune::ledger::io))]
    LedgerIo {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },

    #[error("{0}")]
    #[diagnostic(code(attune::core::error))]
    Other(String),
}
