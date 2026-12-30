//! Error types and stable machine-readable error codes for `libgit-rs`.

#![forbid(unsafe_code)]

use std::fmt;

#[cfg(feature = "nsh")]
use nsh_core::element::{JsError, codes};

/// Convenient result alias for `libgit-rs` operations.
pub type Result<T> = std::result::Result<T, GitError>;

/// Error returned by `libgit-rs` and `nsh-git` operations.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GitError {
    /// Caller supplied an invalid argument, path, ref name, or option combination.
    InvalidArgument(String),
    /// Requested repository, path, revision, or object does not exist.
    NotFound(String),
    /// Target path is not a Git repository.
    NotARepo(String),
    /// Revision specification could not be parsed or resolved.
    InvalidRev(String),
    /// Operation requires a working tree, but the repository is bare.
    BareRepo(String),
    /// Operation requires an existing `HEAD` commit, but the repository has no commits yet.
    UnbornHead(String),
    /// Operation conflicted with an existing reference or checked-out branch.
    Conflict(String),
    /// Underlying filesystem I/O error.
    Io(String),
    /// Underlying Git engine (`gix` or `libgit2`) error.
    Git(String),
    /// Host or NSH capability sandbox refused access.
    AccessDenied {
        /// Human-readable refusal reason.
        message: String,
        /// Capability category (`"fs.read"`, `"fs.write"`, or `"application"`).
        capability: String,
        /// Denied path or operation target.
        target: String,
    },
    /// Operation or requested backend is unavailable on the current platform or build.
    Unsupported(String),
}

impl GitError {
    /// Returns a stable, machine-readable error code.
    pub fn code(&self) -> &'static str {
        match self {
            Self::InvalidArgument(_) => "EINVAL",
            Self::NotFound(_) => "ENOENT",
            Self::NotARepo(_) => "ERR_NOT_A_REPO",
            Self::InvalidRev(_) => "ERR_INVALID_REV",
            Self::BareRepo(_) => "ERR_BARE_REPO",
            Self::UnbornHead(_) => "ERR_UNBORN_HEAD",
            Self::Conflict(_) => "ERR_CONFLICT",
            Self::Io(_) => "EIO",
            Self::Git(_) => "ERR_GIT",
            Self::AccessDenied { .. } => "ERR_ACCESS_DENIED",
            Self::Unsupported(_) => "ERR_UNSUPPORTED",
        }
    }
}

impl fmt::Display for GitError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidArgument(msg)
            | Self::NotFound(msg)
            | Self::NotARepo(msg)
            | Self::InvalidRev(msg)
            | Self::BareRepo(msg)
            | Self::UnbornHead(msg)
            | Self::Conflict(msg)
            | Self::Io(msg)
            | Self::Git(msg)
            | Self::Unsupported(msg) => f.write_str(msg),
            Self::AccessDenied { message, .. } => f.write_str(message),
        }
    }
}

impl std::error::Error for GitError {}

impl From<std::io::Error> for GitError {
    fn from(err: std::io::Error) -> Self {
        match err.kind() {
            std::io::ErrorKind::NotFound => Self::NotFound(err.to_string()),
            _ => Self::Io(err.to_string()),
        }
    }
}

#[cfg(feature = "nsh")]
impl From<GitError> for JsError {
    fn from(error: GitError) -> Self {
        let code = error.code();
        match error {
            GitError::AccessDenied {
                message,
                capability,
                target,
            } => JsError::access_denied(message, &capability, target),
            GitError::InvalidArgument(msg) => JsError::Type(msg).with_code(code),
            GitError::Unsupported(msg) => JsError::Error(msg).with_code(codes::UNAVAILABLE),
            other => JsError::Error(other.to_string()).with_code(code),
        }
    }
}
