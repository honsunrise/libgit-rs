//! Public serializable data structures for `libgit-rs` and optional NSH JS/TSX bindings.

#![forbid(unsafe_code)]

use serde::{Deserialize, Serialize};

/// Git engine backend implementation.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "nsh", derive(nsh_core::element::PropEnum))]
#[serde(rename_all = "camelCase")]
pub enum GitBackend {
    /// Automatically select the default compiled backend (`gix` when enabled, otherwise `libgit2`).
    #[default]
    Auto,
    /// Pure-Rust `gitoxide` (`gix`) backend.
    Gix,
    /// Vendored `libgit2` (`git2`) backend.
    Libgit2,
}

/// Metadata describing the embedded Git engine and compiled backends.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "nsh", derive(nsh_core::element::JsObject))]
pub struct EngineInfo {
    /// Engine crate name (`"libgit-rs"`).
    pub name: String,
    /// Engine crate version.
    pub version: String,
    /// Concrete Git backends compiled into this build.
    pub available_backends: Vec<GitBackend>,
    /// Default concrete backend selected by [`GitBackend::Auto`], if any backend is enabled.
    pub default_backend: Option<GitBackend>,
    /// Underlying `gix` version when the `gix` feature is enabled.
    pub gix_version: Option<String>,
    /// Underlying `libgit2` version when the `libgit2` feature is enabled.
    pub libgit2_version: Option<String>,
    /// Underlying structured diff engine identifier (`"imara-diff"`).
    pub diff_engine: String,
}

/// High-level metadata about an opened Git repository.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "nsh", derive(nsh_core::element::JsObject))]
pub struct RepoInfo {
    /// Primary repository path (working tree path if non-bare, otherwise the `.git` directory).
    pub path: String,
    /// Working tree directory path, or `None` for bare repositories.
    pub workdir: Option<String>,
    /// Path to the `.git` directory.
    pub git_dir: String,
    /// Whether this repository is bare.
    pub is_bare: bool,
    /// Full symbolic `HEAD` reference name (e.g. `"refs/heads/main"`), or `None` if detached.
    pub head_ref: Option<String>,
    /// Full hexadecimal OID of the commit `HEAD` points to, or `None` if unborn.
    pub head_commit: Option<String>,
    /// Whether `HEAD` is detached.
    pub is_detached: bool,
    /// Whether `HEAD` points to an unborn branch with no commits yet.
    pub is_unborn: bool,
    /// Short branch name if `HEAD` points to a local branch (e.g. `"main"`), else `None`.
    pub branch_name: Option<String>,
}

/// Commit, tag, or reflog actor signature.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "nsh", derive(nsh_core::element::JsObject))]
pub struct SignatureInfo {
    /// Actor display name.
    pub name: String,
    /// Actor email address.
    pub email: String,
    /// Seconds since the Unix epoch.
    pub timestamp: i64,
    /// Timezone offset from UTC in seconds.
    pub offset_seconds: i32,
}

/// Input actor signature for creating commits or annotated tags.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "nsh", derive(nsh_core::element::JsObject))]
pub struct SignatureInput {
    /// Actor display name.
    pub name: String,
    /// Actor email address.
    pub email: String,
    /// Optional Unix timestamp in seconds (defaults to current system time).
    pub timestamp: Option<i64>,
    /// Optional timezone offset in seconds from UTC (defaults to `0`).
    pub offset_seconds: Option<i32>,
}

/// Kind of change applied to a file in status or diff results.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "nsh", derive(nsh_core::element::PropEnum))]
#[serde(rename_all = "camelCase")]
pub enum FileChangeKind {
    /// File was newly added.
    Added,
    /// File contents or mode changed.
    Modified,
    /// File was removed.
    Deleted,
    /// File was renamed from `old_path`.
    Renamed,
    /// File was copied from `old_path`.
    Copied,
    /// File changed object type (e.g. regular file to symlink).
    TypeChange,
    /// File exists in the working tree and is not tracked in the index.
    Untracked,
    /// File has unresolved merge conflicts in the index.
    Conflicted,
}

/// Single staged or unstaged entry returned by [`crate::GitRepo::status`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "nsh", derive(nsh_core::element::JsObject))]
pub struct StatusEntry {
    /// Repository-relative path (using forward slashes).
    pub path: String,
    /// Previous path if renamed or copied.
    pub old_path: Option<String>,
    /// Change kind.
    pub kind: FileChangeKind,
}

/// Options controlling working-tree and index status inspection.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "nsh", derive(nsh_core::element::JsObject))]
pub struct StatusOptions {
    /// Whether to include untracked files (defaults to `true`).
    pub include_untracked: Option<bool>,
    /// Whether to include ignored files in `untracked` (defaults to `false`).
    pub include_ignored: Option<bool>,
}

/// Working-tree and index status summary.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "nsh", derive(nsh_core::element::JsObject))]
pub struct StatusSummary {
    /// Changes staged in the index relative to `HEAD`.
    pub staged: Vec<StatusEntry>,
    /// Unstaged modifications in the working tree relative to the index.
    pub unstaged: Vec<StatusEntry>,
    /// Untracked file paths in the working tree.
    pub untracked: Vec<String>,
    /// Number of staged entries.
    pub staged_count: u32,
    /// Number of unstaged entries.
    pub unstaged_count: u32,
    /// Number of untracked entries.
    pub untracked_count: u32,
    /// Whether the repository has zero staged, unstaged, and untracked changes.
    pub is_clean: bool,
}

/// Options controlling commit history traversal.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "nsh", derive(nsh_core::element::JsObject))]
pub struct LogOptions {
    /// Starting revision specification (defaults to `"HEAD"`).
    pub rev: Option<String>,
    /// Maximum number of commits to return (defaults to `100`).
    pub limit: Option<u32>,
    /// Number of matching commits to skip before collecting results (defaults to `0`).
    pub skip: Option<u32>,
    /// Optional repository-relative path filter (only commits touching this path are returned).
    pub path: Option<String>,
}

/// Structured commit metadata returned by [`crate::GitRepo::log`] and [`crate::GitRepo::show_commit`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "nsh", derive(nsh_core::element::JsObject))]
pub struct CommitInfo {
    /// Full hexadecimal commit object ID.
    pub oid: String,
    /// Abbreviated 7-character commit object ID.
    pub short_oid: String,
    /// Parent commit object IDs in order.
    pub parents: Vec<String>,
    /// Root tree object ID for this commit.
    pub tree_oid: String,
    /// Commit author signature.
    pub author: SignatureInfo,
    /// Committer signature.
    pub committer: SignatureInfo,
    /// First line of the commit message (trimmed).
    pub summary: String,
    /// Full commit message text.
    pub message: String,
    /// Commit timestamp in Unix seconds.
    pub timestamp: i64,
}

/// Per-file summary within [`CommitDetail`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "nsh", derive(nsh_core::element::JsObject))]
pub struct FileDiffSummary {
    /// Repository-relative file path.
    pub path: String,
    /// Source path if renamed or copied.
    pub old_path: Option<String>,
    /// Change kind for this file.
    pub status: FileChangeKind,
    /// Whether either side of the file was detected as binary.
    pub is_binary: bool,
    /// Lines added in this file.
    pub additions: u32,
    /// Lines deleted in this file.
    pub deletions: u32,
}

/// Full commit metadata plus file-level diff summary returned by [`crate::GitRepo::show_commit`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "nsh", derive(nsh_core::element::JsObject))]
pub struct CommitDetail {
    /// Commit metadata.
    pub commit: CommitInfo,
    /// File changes introduced by this commit compared to its first parent (or empty tree for root commits).
    pub files: Vec<FileDiffSummary>,
    /// Total added lines across all changed files.
    pub total_additions: u32,
    /// Total deleted lines across all changed files.
    pub total_deletions: u32,
}

/// Kind of Git branch reference.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "nsh", derive(nsh_core::element::PropEnum))]
#[serde(rename_all = "camelCase")]
pub enum BranchKind {
    /// Local branch under `refs/heads/`.
    Local,
    /// Remote-tracking branch under `refs/remotes/`.
    Remote,
}

/// Local or remote-tracking branch entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "nsh", derive(nsh_core::element::JsObject))]
pub struct BranchInfo {
    /// Short branch name (e.g. `"main"` or `"origin/main"`).
    pub name: String,
    /// Full Git reference name (e.g. `"refs/heads/main"`).
    pub full_name: String,
    /// Local or remote branch kind.
    pub kind: BranchKind,
    /// Whether `HEAD` currently points to this local branch.
    pub is_current: bool,
    /// Hexadecimal target object ID.
    pub target_oid: String,
}

/// Lightweight or annotated tag entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "nsh", derive(nsh_core::element::JsObject))]
pub struct TagInfo {
    /// Short tag name (without `refs/tags/`).
    pub name: String,
    /// Full Git reference name (`refs/tags/<name>`).
    pub full_name: String,
    /// Peeled target object ID (typically a commit OID).
    pub target_oid: String,
    /// `true` if backed by an annotated tag object; `false` for lightweight tags.
    pub is_annotated: bool,
    /// Annotated tag object ID, if annotated.
    pub tag_oid: Option<String>,
    /// Tagger signature for annotated tags.
    pub tagger: Option<SignatureInfo>,
    /// Tag annotation message for annotated tags.
    pub message: Option<String>,
}

/// Configured Git remote entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "nsh", derive(nsh_core::element::JsObject))]
pub struct RemoteInfo {
    /// Remote name (e.g. `"origin"`).
    pub name: String,
    /// Configured fetch URL, if present.
    pub fetch_url: Option<String>,
    /// Configured push URL (or fetch URL fallback if push URL is unset).
    pub push_url: Option<String>,
}

/// Main or linked Git worktree entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "nsh", derive(nsh_core::element::JsObject))]
pub struct WorktreeInfo {
    /// Worktree identifier (`"main"` for the primary repository, or linked worktree ID).
    pub name: String,
    /// Checkout directory path (or git directory path if bare).
    pub path: String,
    /// Private `.git` directory path for this worktree.
    pub git_dir: String,
    /// Whether this entry is the main worktree/repository.
    pub is_main: bool,
    /// Whether this worktree entry is bare.
    pub is_bare: bool,
    /// Whether this linked worktree is locked against pruning/removal.
    pub is_locked: bool,
    /// Optional lock reason message.
    pub lock_reason: Option<String>,
    /// Symbolic `HEAD` reference in this worktree, if attached.
    pub head_ref: Option<String>,
    /// Commit OID checked out in this worktree, if born.
    pub head_commit: Option<String>,
}

/// Kind of entry within a Git tree object.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "nsh", derive(nsh_core::element::PropEnum))]
#[serde(rename_all = "camelCase")]
pub enum TreeEntryKind {
    /// Regular non-executable file blob (`100644`).
    Blob,
    /// Executable file blob (`100755`).
    BlobExecutable,
    /// Subdirectory tree (`040000`).
    Tree,
    /// Symbolic link blob (`120000`).
    Symlink,
    /// Gitlink / submodule commit entry (`160000`).
    Submodule,
}

/// Single entry returned by [`crate::GitRepo::list_tree`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "nsh", derive(nsh_core::element::JsObject))]
pub struct TreeEntryInfo {
    /// Entry filename within its containing directory.
    pub name: String,
    /// Full repository-relative path to the entry.
    pub path: String,
    /// Hexadecimal Git object ID.
    pub oid: String,
    /// Entry kind.
    pub kind: TreeEntryKind,
    /// Raw Unix/Git file mode bits (e.g. `0o100644`).
    pub mode: u32,
}

/// Blob content returned by [`crate::GitRepo::read_blob`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "nsh", derive(nsh_core::element::JsObject))]
pub struct BlobContent {
    /// Repository-relative path of the blob.
    pub path: String,
    /// Hexadecimal blob object ID.
    pub oid: String,
    /// Raw blob byte length.
    pub size: u64,
    /// Whether the blob is binary or non-UTF-8.
    pub is_binary: bool,
    /// Content encoding (`"utf8"` or `"base64"`).
    pub encoding: String,
    /// Decoded UTF-8 text or standard base64-encoded payload.
    pub content: String,
}

/// Contiguous line-range blame attribution returned by [`crate::GitRepo::blame`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "nsh", derive(nsh_core::element::JsObject))]
pub struct BlameHunk {
    /// 1-based starting line number in the blamed file.
    pub start_line: u32,
    /// Number of consecutive lines attributed to this commit.
    pub line_count: u32,
    /// 1-based starting line number in the originating commit's file.
    pub orig_start_line: u32,
    /// Full hexadecimal commit object ID.
    pub commit_oid: String,
    /// Abbreviated 7-character commit object ID.
    pub short_oid: String,
    /// Author display name from the attributing commit.
    pub author_name: String,
    /// Author email address from the attributing commit.
    pub author_email: String,
    /// Commit author timestamp in Unix seconds.
    pub timestamp: i64,
    /// First line of the attributing commit's message.
    pub summary: String,
    /// Lines covered by this blame hunk (without trailing `\r\n` or `\n`).
    pub lines: Vec<String>,
}

/// Diff algorithm supported by `imara-diff`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "nsh", derive(nsh_core::element::PropEnum))]
#[serde(rename_all = "camelCase")]
pub enum DiffAlgorithm {
    /// Histogram diff algorithm (default, fast and human-readable).
    #[default]
    Histogram,
    /// Linear-space Myers algorithm with standard Git heuristics.
    Myers,
    /// Minimal Myers algorithm without early-abort heuristics.
    MyersMinimal,
}

/// Line operation kind within a [`DiffHunk`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "nsh", derive(nsh_core::element::PropEnum))]
#[serde(rename_all = "camelCase")]
pub enum DiffLineKind {
    /// Unchanged context line present in both sides.
    Context,
    /// Line inserted in the new version.
    Insert,
    /// Line deleted from the old version.
    Delete,
}

/// Options configuring text, commit, or working-tree diff generation.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "nsh", derive(nsh_core::element::JsObject))]
pub struct DiffOptions {
    /// Diff algorithm (`"histogram"`, `"myers"`, or `"myersMinimal"`).
    pub algorithm: Option<DiffAlgorithm>,
    /// Number of unchanged context lines around changes (defaults to `3`).
    pub context_lines: Option<u32>,
    /// For working-tree diffs: `true` diffs `HEAD` to index (staged), `false` diffs index to workdir (unstaged).
    pub staged: Option<bool>,
    /// For unstaged working-tree diffs: whether to include untracked files as added files (defaults to `false`).
    pub include_untracked: Option<bool>,
}

/// Single line operation within a [`DiffHunk`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "nsh", derive(nsh_core::element::JsObject))]
pub struct DiffLine {
    /// Line operation (`"context"`, `"insert"`, or `"delete"`).
    pub kind: DiffLineKind,
    /// Line text content (without trailing `\r\n` or `\n` or prefix marker).
    pub content: String,
    /// 1-based line number in the old text, if applicable.
    pub old_line: Option<u32>,
    /// 1-based line number in the new text, if applicable.
    pub new_line: Option<u32>,
}

/// Structured unified diff hunk compatible with code review and NSH `DiffView`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "nsh", derive(nsh_core::element::JsObject))]
pub struct DiffHunk {
    /// 1-based starting line number in the old text (or `0` when `old_lines == 0` at start of file).
    pub old_start: u32,
    /// Number of lines from the old text covered by this hunk.
    pub old_lines: u32,
    /// 1-based starting line number in the new text (or `0` when `new_lines == 0` at start of file).
    pub new_start: u32,
    /// Number of lines from the new text covered by this hunk.
    pub new_lines: u32,
    /// Unified diff hunk header (e.g. `"@@ -1,3 +1,4 @@"`).
    pub header: String,
    /// Ordered line operations inside this hunk.
    pub lines: Vec<DiffLine>,
}

/// Structured text diff result returned by [`crate::diff_text`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "nsh", derive(nsh_core::element::JsObject))]
pub struct TextDiffResult {
    /// Structured hunks with context and line operations.
    pub hunks: Vec<DiffHunk>,
    /// Total inserted lines.
    pub additions: u32,
    /// Total deleted lines.
    pub deletions: u32,
    /// Unified patch text (`@@ ... @@` hunks).
    pub patch: String,
}

/// Per-file structured diff returned in [`DiffResult`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "nsh", derive(nsh_core::element::JsObject))]
pub struct FileDiff {
    /// Repository-relative file path.
    pub path: String,
    /// Source path if renamed or copied.
    pub old_path: Option<String>,
    /// Change kind for this file.
    pub status: FileChangeKind,
    /// Whether either side was detected as binary.
    pub is_binary: bool,
    /// Added line count.
    pub additions: u32,
    /// Deleted line count.
    pub deletions: u32,
    /// Structured hunks (empty for binary or mode-only changes).
    pub hunks: Vec<DiffHunk>,
    /// Git-compatible unified patch section (`diff --git a/... b/...`) for this file.
    pub patch: String,
}

/// Multi-file structured diff returned by commit and working-tree diff methods.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "nsh", derive(nsh_core::element::JsObject))]
pub struct DiffResult {
    /// Per-file diffs sorted by path.
    pub files: Vec<FileDiff>,
    /// Total number of changed files.
    pub total_files: u32,
    /// Total added lines across all files.
    pub total_additions: u32,
    /// Total deleted lines across all files.
    pub total_deletions: u32,
    /// Combined Git-compatible unified patch string directly accepted by NSH `DiffView`.
    pub patch: String,
}

/// Result returned after creating a new Git commit.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "nsh", derive(nsh_core::element::JsObject))]
pub struct CommitResult {
    /// Full hexadecimal OID of the newly created commit.
    pub oid: String,
    /// Abbreviated 7-character OID of the newly created commit.
    pub short_oid: String,
    /// Root tree OID of the newly created commit.
    pub tree_oid: String,
    /// Parent commit OIDs.
    pub parents: Vec<String>,
    /// Reference updated by the commit (e.g. `"refs/heads/main"` or `"HEAD"`).
    pub reference: String,
}
