//! Error types for the 4chan read-only API client.

use std::sync::Arc;

use thiserror::Error;

/// Errors returned by [`crate::ChanClient`] and validation helpers.
#[derive(Debug, Clone, Error)]
pub enum ChanError {
    /// Board slug failed `[a-z0-9]+` validation.
    #[error("invalid board slug: {0:?}")]
    InvalidBoard(String),

    /// Requested resource returned HTTP 404 Not Found.
    #[error("resource not found: {0}")]
    NotFound(String),

    /// Media URL host, port, or scheme is not in the allowlist.
    #[error("disallowed media host: {0}")]
    DisallowedHost(String),

    /// URL string could not be parsed.
    #[error("invalid URL: {0}")]
    InvalidUrl(String),

    /// Server returned an unexpected HTTP status code.
    #[error("unexpected HTTP status {status} for {url}")]
    UnexpectedStatus { status: u16, url: String },

    /// HTTP transport or client error.
    #[error("HTTP request failed: {0}")]
    Http(#[source] Arc<reqwest::Error>),

    /// JSON response could not be deserialized.
    #[error("failed to decode JSON response: {0}")]
    Json(#[source] Arc<serde_json::Error>),
}

impl From<reqwest::Error> for ChanError {
    fn from(err: reqwest::Error) -> Self {
        Self::Http(Arc::new(err))
    }
}

impl From<serde_json::Error> for ChanError {
    fn from(err: serde_json::Error) -> Self {
        Self::Json(Arc::new(err))
    }
}
