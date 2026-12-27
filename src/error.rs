use crate::Id;
use std::fmt;

pub type Result<T> = std::result::Result<T, Error>;

#[derive(Debug)]
pub enum Error {
    Io(std::io::Error),
    /// The file is damaged somewhere other than its very end, so it can't be
    /// explained by a write that was cut off. Nothing is changed when this happens.
    Damaged(String),
    NotFound(Id),
    /// The request itself is wrong, and the text says how to fix it.
    Invalid(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Io(e) => write!(f, "file error: {e}"),
            Error::Damaged(what) => write!(f, "the memory file is damaged: {what}"),
            Error::NotFound(id) => write!(f, "there is no memory {id}"),
            Error::Invalid(what) => f.write_str(what),
        }
    }
}

impl std::error::Error for Error {}

impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Self {
        Error::Io(e)
    }
}

pub(crate) fn invalid<T>(what: impl Into<String>) -> Result<T> {
    Err(Error::Invalid(what.into()))
}
