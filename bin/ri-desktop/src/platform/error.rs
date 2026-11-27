//! Typed errors for desktop platform integrations.

use std::path::PathBuf;

/// What failed, independent of which operation was running.
#[derive(Debug, thiserror::Error)]
pub enum PlatformErrorKind {
    #[error("cancelled")]
    Cancelled,
    #[error("invalid OAuth callback URL")]
    InvalidCallbackUrl,
    #[error("OAuth callback omitted the authorization code")]
    MissingAuthorizationCode,
    #[error("OAuth callback omitted the state")]
    MissingState,
    #[error("OAuth state mismatch")]
    OAuthStateMismatch,
    #[error("timed out")]
    Timeout,
    #[error("could not configure the loopback socket")]
    ConfigureSocket,
    #[error("loopback listener could not bind to port {0}")]
    Bind(u16),
    #[error("loopback callback could not be accepted")]
    Accept,
    #[error("could not start request")]
    Request,
    #[error("HTTP {0}")]
    HttpStatus(u16),
    #[error("HTTP {status}: {body}")]
    HttpStatusBody { status: u16, body: String },
    #[error("could not read the response body")]
    ReadBody,
    #[error("response was not valid JSON")]
    InvalidJson,
    #[error("response omitted `{0}`")]
    MissingField(&'static str),
    #[error("login file {} is empty", .0.display())]
    EmptyLoginFile(PathBuf),
    #[error("login file {} could not be read", .0.display())]
    LoginFileUnreadable(PathBuf),
    #[error("login file omitted `{0}`")]
    MissingLoginField(&'static str),
    #[error("OAuth endpoint is not a URL: {0}")]
    InvalidEndpointUrl(String),
    #[error("OAuth endpoint is not HTTPS: {0}")]
    EndpointNotHttps(String),
    #[error("OAuth endpoint is not on x.ai: {0}")]
    EndpointHost(String),
    #[error("OIDC discovery failed")]
    Discovery,
    #[error("login runtime unavailable")]
    RuntimeUnavailable,
    #[error("OAuth callback was rejected: {0}")]
    CallbackRejected(String),
}

/// A platform failure with the operation that produced it and an optional
/// typed source. The operation and kind are stable, greppable fields; the
/// source is the underlying I/O, HTTP or JSON error.
#[derive(Debug, thiserror::Error)]
#[error("{operation}: {kind}")]
pub struct PlatformError {
    pub operation: &'static str,
    pub kind: PlatformErrorKind,
    #[source]
    pub source: Option<Box<dyn std::error::Error + Send + Sync + 'static>>,
}

impl PlatformError {
    pub fn new(operation: &'static str, kind: PlatformErrorKind) -> Self {
        Self {
            operation,
            kind,
            source: None,
        }
    }

    pub fn with_source(
        operation: &'static str,
        kind: PlatformErrorKind,
        source: impl std::error::Error + Send + Sync + 'static,
    ) -> Self {
        Self {
            operation,
            kind,
            source: Some(Box::new(source)),
        }
    }
}

pub type Result<T> = std::result::Result<T, PlatformError>;
