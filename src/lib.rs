//! Dual-backend Rust Git repository inspection, commit graph, blame, staging, committing, and
//! structured diff engine powered by `gix` (`gitoxide`), `libgit2` (`git2`), and `imara-diff`.
//!
//! By default (`default = ["gix"]`), `libgit-rs` runs with the pure-Rust `gix` backend and has
//! zero `nsh-core` dependency. Enable the `libgit2` feature to add the vendored `libgit2` backend
//! alongside (or instead of) `gix`, and enable the optional `nsh` feature to add
//! `nsh_core::element::{JsObject, PropEnum}` derives for Native Shell bindings.

#![deny(missing_docs)]
#![forbid(unsafe_code)]

mod common;
pub mod diff;
pub mod error;
#[cfg(feature = "gix")]
mod gix_backend;
#[cfg(feature = "libgit2")]
mod libgit2_backend;
pub mod repo;
pub mod types;

pub use diff::{diff_file_bytes, diff_text, is_binary_bytes};
pub use error::{GitError, Result};
pub use repo::{GitRepo, engine_info};
pub use types::{
    BlameHunk, BlobContent, BranchInfo, BranchKind, CommitDetail, CommitInfo, CommitResult, DiffAlgorithm,
    DiffHunk, DiffLine, DiffLineKind, DiffOptions, DiffResult, EngineInfo, FileChangeKind, FileDiff,
    FileDiffSummary, GitBackend, LogOptions, RemoteInfo, RepoInfo, SignatureInfo, SignatureInput,
    StatusEntry, StatusOptions, StatusSummary, TagInfo, TextDiffResult, TreeEntryInfo, TreeEntryKind,
    WorktreeInfo,
};
