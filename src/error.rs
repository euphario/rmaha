//! Unified error types for rmaha.

use std::fmt;

#[derive(Debug)]
pub enum AhaError {
    Config(String),
    Http(reqwest::Error),
    ApiError { status: u16, message: String },
    RateLimited { retry_after: Option<u64> },
    Parse(String),
    Cache(String),
}

impl fmt::Display for AhaError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Config(msg) => write!(f, "configuration error: {msg}"),
            Self::Http(e) => write!(f, "HTTP error: {e}"),
            Self::ApiError { status, message } => write!(f, "Aha! API error ({status}): {message}"),
            Self::RateLimited { retry_after } => {
                write!(f, "rate limited")?;
                if let Some(secs) = retry_after {
                    write!(f, " (retry after {secs}s)")?;
                }
                Ok(())
            }
            Self::Parse(msg) => write!(f, "parse error: {msg}"),
            Self::Cache(msg) => write!(f, "cache error: {msg}"),
        }
    }
}

impl std::error::Error for AhaError {}

impl From<reqwest::Error> for AhaError {
    fn from(e: reqwest::Error) -> Self {
        Self::Http(e)
    }
}

impl From<serde_json::Error> for AhaError {
    fn from(e: serde_json::Error) -> Self {
        Self::Parse(e.to_string())
    }
}

impl From<rusqlite::Error> for AhaError {
    fn from(e: rusqlite::Error) -> Self {
        Self::Cache(e.to_string())
    }
}
