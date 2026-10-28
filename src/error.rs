//! Error type shared across the crate.

use std::fmt;
use std::io;

#[derive(Debug)]
pub enum Error {
    Io(io::Error),
    /// Stored data failed a structural or hash check.
    Corrupt(String),
    /// The caller asked for something that cannot be done.
    Invalid(String),
    /// A named thing (revision, branch, path) does not exist.
    NotFound(String),
    /// The other end of a network connection broke the protocol.
    Protocol(String),
}

pub type Result<T> = std::result::Result<T, Error>;

impl Error {
    pub fn corrupt(msg: impl Into<String>) -> Self {
        Error::Corrupt(msg.into())
    }
    pub fn invalid(msg: impl Into<String>) -> Self {
        Error::Invalid(msg.into())
    }
    pub fn not_found(msg: impl Into<String>) -> Self {
        Error::NotFound(msg.into())
    }
    pub fn protocol(msg: impl Into<String>) -> Self {
        Error::Protocol(msg.into())
    }
    /// An I/O error that says which path it was about.
    pub fn io_at(path: &std::path::Path, e: io::Error) -> Self {
        Error::Io(io::Error::new(e.kind(), format!("{}: {e}", path.display())))
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Io(e) => write!(f, "io error: {e}"),
            // Inner errors are often corruption errors themselves; say it once.
            Error::Corrupt(m) => write!(
                f,
                "corrupt repository: {}",
                m.replace("corrupt repository: ", "")
            ),
            Error::Invalid(m) => write!(f, "{m}"),
            Error::NotFound(m) => write!(f, "not found: {m}"),
            Error::Protocol(m) => write!(f, "protocol error: {m}"),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Error::Io(e) => Some(e),
            _ => None,
        }
    }
}

impl From<io::Error> for Error {
    fn from(e: io::Error) -> Self {
        Error::Io(e)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn messages_are_readable() {
        assert_eq!(Error::invalid("bad name").to_string(), "bad name");
        assert_eq!(Error::not_found("main").to_string(), "not found: main");
        assert!(Error::corrupt("x")
            .to_string()
            .starts_with("corrupt repository"));
        let io = Error::from(io::Error::other("disk"));
        assert_eq!(io.to_string(), "io error: disk");
    }
}

#[cfg(test)]
mod display_tests {
    use super::*;

    #[test]
    fn nested_corruption_is_only_labelled_once() {
        let inner = Error::corrupt("match reaches before start");
        let outer = Error::corrupt(format!("object abc: {inner}"));
        assert_eq!(
            outer.to_string(),
            "corrupt repository: object abc: match reaches before start"
        );
        assert_eq!(Error::invalid("plain").to_string(), "plain");
    }
}
