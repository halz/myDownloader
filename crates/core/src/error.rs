//! Internal error type. Everything user facing is converted to `String`.

use std::fmt;

#[derive(Debug, Clone)]
pub struct CoreError(pub String);

pub type Result<T> = std::result::Result<T, CoreError>;

impl fmt::Display for CoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for CoreError {}

impl From<CoreError> for String {
    fn from(e: CoreError) -> String {
        e.0
    }
}

impl From<rusqlite::Error> for CoreError {
    fn from(e: rusqlite::Error) -> Self {
        CoreError(format!("Database error: {e}"))
    }
}

impl From<std::io::Error> for CoreError {
    fn from(e: std::io::Error) -> Self {
        CoreError(format!("File error: {e}"))
    }
}

impl From<crate::api::ApiError> for CoreError {
    fn from(e: crate::api::ApiError) -> Self {
        CoreError(e.details)
    }
}

impl From<String> for CoreError {
    fn from(e: String) -> Self {
        CoreError(e)
    }
}

impl From<&str> for CoreError {
    fn from(e: &str) -> Self {
        CoreError(e.to_string())
    }
}
