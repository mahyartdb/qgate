//! Why a run produced no Result. Three kinds, because each one asks a
//! different person to act (GLOSSARY: Usage error, Failure, Internal error).

use std::fmt;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    /// The request itself is malformed. Fix the request.
    Usage(String),
    /// The Operation or Call ran and rejected its input. Fix the input.
    Failure(String),
    /// Qgate itself is broken. Report it.
    Internal(String),
}

impl Error {
    /// The kind's name, as the local API and the call log write it.
    pub fn kind(&self) -> &'static str {
        match self {
            Error::Usage(_) => "usage",
            Error::Failure(_) => "failure",
            Error::Internal(_) => "internal",
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let message = match self {
            Error::Usage(message) | Error::Failure(message) | Error::Internal(message) => message,
        };
        write!(f, "{} error: {}", self.kind(), message)
    }
}

impl std::error::Error for Error {}
