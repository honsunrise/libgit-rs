//! Native Shell (`nshm`) dual-backend Git module backed by [`libgit_rs`]
//! (`gix` + `libgit2` + `imara-diff`).
//!
//! `nsh-git` re-exports the [`libgit_rs`] API and wraps it with Native Shell capability
//! enforcement (`capabilities.fs.read` and `capabilities.fs.write`) plus JS/TSX bindings exported
//! under `"nsh-git"` (`Git` and `GitRepo`).

#![deny(missing_docs)]
#![forbid(unsafe_code)]

#[cfg(feature = "nsh")]
pub mod nsh_api;

pub use libgit_rs::{
    BlameHunk, BlobContent, BranchInfo, BranchKind, CommitDetail, CommitInfo, CommitResult, DiffAlgorithm,
    DiffHunk, DiffLine, DiffLineKind, DiffOptions, DiffResult, EngineInfo, FileChangeKind, FileDiff,
    FileDiffSummary, GitBackend, GitError, GitRepo, LogOptions, RemoteInfo, RepoInfo, Result, SignatureInfo,
    SignatureInput, StatusEntry, StatusOptions, StatusSummary, TagInfo, TextDiffResult, TreeEntryInfo,
    TreeEntryKind, WorktreeInfo, diff_file_bytes, diff_text, engine_info, is_binary_bytes,
};
#[cfg(feature = "nsh")]
pub use nsh_api::{Git, GitRepo as NshGitRepo, authorize_git_path, authorize_resolved_path};

/// Native Shell (`nshm`) entry point exporting `Git` and `GitRepo` under `"nsh-git"`.
#[cfg(feature = "nsh")]
#[nsh_core::element::native_module("nsh-git")]
fn native(registry: &mut nsh_core::element::Registry) {
    registry.module::<nsh_api::Git>().class::<nsh_api::GitRepo>();
}
