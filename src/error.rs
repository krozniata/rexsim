//! Cloneable, so it can travel through events and watch channels.

use std::fmt;

#[derive(Clone, Debug)]
pub struct Error(pub String);

pub type Result<T> = std::result::Result<T, Error>;

impl Error {
    pub fn new(s: impl Into<String>) -> Error {
        Error(s.into())
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Error {}

macro_rules! from {
    ($($t:ty),*) => {$(impl From<$t> for Error { fn from(e: $t) -> Error { Error(e.to_string()) } })*};
}
from!(std::io::Error, serde_json::Error, tonic::transport::Error);

impl From<tonic::Status> for Error {
    fn from(s: tonic::Status) -> Error {
        Error(s.message().to_string())
    }
}

impl From<&str> for Error {
    fn from(s: &str) -> Error {
        Error(s.to_string())
    }
}

impl From<String> for Error {
    fn from(s: String) -> Error {
        Error(s)
    }
}
