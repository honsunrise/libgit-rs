//! Core [`GitRepo`] handle dispatching across compiled Git backends (`gix` and `libgit2`).

#![forbid(unsafe_code)]

use std::path::{Path, PathBuf};

use crate::error::Result;
#[cfg(feature = "gix")]
use crate::gix_backend::GixRepo;
#[cfg(feature = "libgit2")]
use crate::libgit2_backend::Libgit2Repo;
use crate::types::{
    BlameHunk, BlobContent, BranchInfo, CommitDetail, CommitInfo, CommitResult, DiffOptions, DiffResult,
    EngineInfo, GitBackend, LogOptions, RemoteInfo, RepoInfo, SignatureInput, StatusOptions, StatusSummary,
    TagInfo, TreeEntryInfo, WorktreeInfo,
};

/// Returns metadata describing the embedded `libgit-rs` engine and its compiled backends.
pub fn engine_info() -> EngineInfo {
    let available_backends = vec![
        #[cfg(feature = "gix")]
        GitBackend::Gix,
        #[cfg(feature = "libgit2")]
        GitBackend::Libgit2,
    ];

    let default_backend = available_backends.first().copied();

    #[cfg(feature = "gix")]
    let gix_version = Some("0.91".to_owned());
    #[cfg(not(feature = "gix"))]
    let gix_version = None;

    #[cfg(feature = "libgit2")]
    let libgit2_version = {
        let (major, minor, rev) = git2::Version::get().libgit2_version();
        Some(format!("{major}.{minor}.{rev}"))
    };
    #[cfg(not(feature = "libgit2"))]
    let libgit2_version = None;

    EngineInfo {
        name: "libgit-rs".to_owned(),
        version: env!("CARGO_PKG_VERSION").to_owned(),
        available_backends,
        default_backend,
        gix_version,
        libgit2_version,
        diff_engine: "imara-diff".to_owned(),
    }
}

fn resolve_backend(requested: GitBackend) -> Result<GitBackend> {
    match requested {
        GitBackend::Auto => {
            #[cfg(feature = "gix")]
            {
                Ok(GitBackend::Gix)
            }
            #[cfg(all(not(feature = "gix"), feature = "libgit2"))]
            {
                Ok(GitBackend::Libgit2)
            }
            #[cfg(not(any(feature = "gix", feature = "libgit2")))]
            {
                Err(crate::error::GitError::Unsupported(
                    "no Git backend is enabled in this build (enable feature 'gix' or 'libgit2')".to_owned(),
                ))
            }
        },
        GitBackend::Gix => {
            #[cfg(feature = "gix")]
            {
                Ok(GitBackend::Gix)
            }
            #[cfg(not(feature = "gix"))]
            {
                Err(crate::error::GitError::Unsupported(
                    "the 'gix' backend is not enabled in this build".to_owned(),
                ))
            }
        },
        GitBackend::Libgit2 => {
            #[cfg(feature = "libgit2")]
            {
                Ok(GitBackend::Libgit2)
            }
            #[cfg(not(feature = "libgit2"))]
            {
                Err(crate::error::GitError::Unsupported(
                    "the 'libgit2' backend is not enabled in this build".to_owned(),
                ))
            }
        },
    }
}

#[derive(Debug, Clone)]
enum RepoInner {
    #[cfg(feature = "gix")]
    Gix(Box<GixRepo>),
    #[cfg(feature = "libgit2")]
    Libgit2(Libgit2Repo),
    #[cfg(not(any(feature = "gix", feature = "libgit2")))]
    #[allow(dead_code)]
    Uninhabited(std::convert::Infallible),
}

/// Thread-safe Git repository handle backed by either `gix` (`gitoxide`) or `libgit2` (`git2`).
#[derive(Debug, Clone)]
pub struct GitRepo {
    inner: RepoInner,
}

#[cfg_attr(not(any(feature = "gix", feature = "libgit2")), allow(unused_variables))]
impl GitRepo {
    /// Initializes a new Git repository at `path` using the default backend ([`GitBackend::Auto`]).
    pub fn init(path: impl AsRef<Path>, bare: bool) -> Result<Self> {
        Self::init_with_backend(path, bare, GitBackend::Auto)
    }

    /// Initializes a new Git repository at `path` using the requested [`GitBackend`].
    pub fn init_with_backend(path: impl AsRef<Path>, bare: bool, backend: GitBackend) -> Result<Self> {
        match resolve_backend(backend)? {
            #[cfg(feature = "gix")]
            GitBackend::Gix => Ok(Self {
                inner: RepoInner::Gix(Box::new(GixRepo::init(path.as_ref(), bare)?)),
            }),
            #[cfg(feature = "libgit2")]
            GitBackend::Libgit2 => Ok(Self {
                inner: RepoInner::Libgit2(Libgit2Repo::init(path.as_ref(), bare)?),
            }),
            _ => unreachable!("resolve_backend only returns compiled concrete backends"),
        }
    }

    /// Opens an existing Git repository directly at `path` using the default backend ([`GitBackend::Auto`]).
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        Self::open_with_backend(path, GitBackend::Auto)
    }

    /// Opens an existing Git repository directly at `path` using the requested [`GitBackend`].
    pub fn open_with_backend(path: impl AsRef<Path>, backend: GitBackend) -> Result<Self> {
        match resolve_backend(backend)? {
            #[cfg(feature = "gix")]
            GitBackend::Gix => Ok(Self {
                inner: RepoInner::Gix(Box::new(GixRepo::open(path.as_ref())?)),
            }),
            #[cfg(feature = "libgit2")]
            GitBackend::Libgit2 => Ok(Self {
                inner: RepoInner::Libgit2(Libgit2Repo::open(path.as_ref())?),
            }),
            _ => unreachable!("resolve_backend only returns compiled concrete backends"),
        }
    }

    /// Discovers an existing Git repository searching upward from `path` using the default backend
    /// ([`GitBackend::Auto`]).
    pub fn discover(path: impl AsRef<Path>) -> Result<Self> {
        Self::discover_with_backend(path, GitBackend::Auto)
    }

    /// Discovers an existing Git repository searching upward from `path` using the requested
    /// [`GitBackend`].
    pub fn discover_with_backend(path: impl AsRef<Path>, backend: GitBackend) -> Result<Self> {
        match resolve_backend(backend)? {
            #[cfg(feature = "gix")]
            GitBackend::Gix => Ok(Self {
                inner: RepoInner::Gix(Box::new(GixRepo::discover(path.as_ref())?)),
            }),
            #[cfg(feature = "libgit2")]
            GitBackend::Libgit2 => Ok(Self {
                inner: RepoInner::Libgit2(Libgit2Repo::discover(path.as_ref())?),
            }),
            _ => unreachable!("resolve_backend only returns compiled concrete backends"),
        }
    }

    /// Returns the active concrete [`GitBackend`] backing this repository handle.
    pub fn backend(&self) -> GitBackend {
        match &self.inner {
            #[cfg(feature = "gix")]
            RepoInner::Gix(_) => GitBackend::Gix,
            #[cfg(feature = "libgit2")]
            RepoInner::Libgit2(_) => GitBackend::Libgit2,
            #[cfg(not(any(feature = "gix", feature = "libgit2")))]
            RepoInner::Uninhabited(never) => match *never {},
        }
    }

    /// Returns the working directory path if non-bare, or the `.git` directory path if bare.
    pub fn root_path(&self) -> PathBuf {
        match &self.inner {
            #[cfg(feature = "gix")]
            RepoInner::Gix(repo) => repo.root_path(),
            #[cfg(feature = "libgit2")]
            RepoInner::Libgit2(repo) => repo.root_path(),
            #[cfg(not(any(feature = "gix", feature = "libgit2")))]
            RepoInner::Uninhabited(never) => match *never {},
        }
    }

    /// Returns the `.git` directory path.
    pub fn git_dir(&self) -> PathBuf {
        match &self.inner {
            #[cfg(feature = "gix")]
            RepoInner::Gix(repo) => repo.git_dir(),
            #[cfg(feature = "libgit2")]
            RepoInner::Libgit2(repo) => repo.git_dir(),
            #[cfg(not(any(feature = "gix", feature = "libgit2")))]
            RepoInner::Uninhabited(never) => match *never {},
        }
    }

    /// Returns the shared Git common directory path (equal to [`Self::git_dir`] for the main
    /// repository, or the parent repository's `.git` directory for linked worktrees).
    pub fn common_dir(&self) -> PathBuf {
        match &self.inner {
            #[cfg(feature = "gix")]
            RepoInner::Gix(repo) => repo.common_dir(),
            #[cfg(feature = "libgit2")]
            RepoInner::Libgit2(repo) => repo.common_dir(),
            #[cfg(not(any(feature = "gix", feature = "libgit2")))]
            RepoInner::Uninhabited(never) => match *never {},
        }
    }

    /// Returns repository metadata including bare status, `HEAD` reference, commit OID, and branch name.
    pub fn info(&self) -> Result<RepoInfo> {
        match &self.inner {
            #[cfg(feature = "gix")]
            RepoInner::Gix(repo) => repo.info(),
            #[cfg(feature = "libgit2")]
            RepoInner::Libgit2(repo) => repo.info(),
            #[cfg(not(any(feature = "gix", feature = "libgit2")))]
            RepoInner::Uninhabited(never) => match *never {},
        }
    }

    /// Inspects staged changes (`HEAD` -> index), unstaged changes (index -> workdir),
    /// and untracked files in the working tree.
    pub fn status(&self, options: StatusOptions) -> Result<StatusSummary> {
        match &self.inner {
            #[cfg(feature = "gix")]
            RepoInner::Gix(repo) => repo.status(options),
            #[cfg(feature = "libgit2")]
            RepoInner::Libgit2(repo) => repo.status(options),
            #[cfg(not(any(feature = "gix", feature = "libgit2")))]
            RepoInner::Uninhabited(never) => match *never {},
        }
    }

    /// Walks commits reachable from `options.rev` (default `"HEAD"`) in reverse chronological order,
    /// applying optional `skip`, `limit`, and `path` filters.
    pub fn log(&self, options: LogOptions) -> Result<Vec<CommitInfo>> {
        match &self.inner {
            #[cfg(feature = "gix")]
            RepoInner::Gix(repo) => repo.log(options),
            #[cfg(feature = "libgit2")]
            RepoInner::Libgit2(repo) => repo.log(options),
            #[cfg(not(any(feature = "gix", feature = "libgit2")))]
            RepoInner::Uninhabited(never) => match *never {},
        }
    }

    /// Returns full metadata and a per-file diff summary for the commit resolved from `rev`.
    pub fn show_commit(&self, rev: &str) -> Result<CommitDetail> {
        match &self.inner {
            #[cfg(feature = "gix")]
            RepoInner::Gix(repo) => repo.show_commit(rev),
            #[cfg(feature = "libgit2")]
            RepoInner::Libgit2(repo) => repo.show_commit(rev),
            #[cfg(not(any(feature = "gix", feature = "libgit2")))]
            RepoInner::Uninhabited(never) => match *never {},
        }
    }

    /// Lists all local and remote-tracking branches with current-branch marker and target OIDs.
    pub fn branches(&self) -> Result<Vec<BranchInfo>> {
        match &self.inner {
            #[cfg(feature = "gix")]
            RepoInner::Gix(repo) => repo.branches(),
            #[cfg(feature = "libgit2")]
            RepoInner::Libgit2(repo) => repo.branches(),
            #[cfg(not(any(feature = "gix", feature = "libgit2")))]
            RepoInner::Uninhabited(never) => match *never {},
        }
    }

    /// Creates a new local branch `name` pointing at `target` (defaults to `HEAD`).
    pub fn create_branch(&self, name: &str, target: Option<&str>) -> Result<BranchInfo> {
        match &self.inner {
            #[cfg(feature = "gix")]
            RepoInner::Gix(repo) => repo.create_branch(name, target),
            #[cfg(feature = "libgit2")]
            RepoInner::Libgit2(repo) => repo.create_branch(name, target),
            #[cfg(not(any(feature = "gix", feature = "libgit2")))]
            RepoInner::Uninhabited(never) => match *never {},
        }
    }

    /// Deletes a local branch `name`. Refuses to delete a branch currently checked out in a worktree.
    pub fn delete_branch(&self, name: &str) -> Result<()> {
        match &self.inner {
            #[cfg(feature = "gix")]
            RepoInner::Gix(repo) => repo.delete_branch(name),
            #[cfg(feature = "libgit2")]
            RepoInner::Libgit2(repo) => repo.delete_branch(name),
            #[cfg(not(any(feature = "gix", feature = "libgit2")))]
            RepoInner::Uninhabited(never) => match *never {},
        }
    }

    /// Lists all lightweight and annotated tags.
    pub fn tags(&self) -> Result<Vec<TagInfo>> {
        match &self.inner {
            #[cfg(feature = "gix")]
            RepoInner::Gix(repo) => repo.tags(),
            #[cfg(feature = "libgit2")]
            RepoInner::Libgit2(repo) => repo.tags(),
            #[cfg(not(any(feature = "gix", feature = "libgit2")))]
            RepoInner::Uninhabited(never) => match *never {},
        }
    }

    /// Creates a lightweight tag (when `message` is `None`) or an annotated tag (when `message` is `Some`).
    pub fn create_tag(
        &self,
        name: &str,
        target: Option<&str>,
        message: Option<&str>,
        tagger: Option<SignatureInput>,
    ) -> Result<TagInfo> {
        match &self.inner {
            #[cfg(feature = "gix")]
            RepoInner::Gix(repo) => repo.create_tag(name, target, message, tagger),
            #[cfg(feature = "libgit2")]
            RepoInner::Libgit2(repo) => repo.create_tag(name, target, message, tagger),
            #[cfg(not(any(feature = "gix", feature = "libgit2")))]
            RepoInner::Uninhabited(never) => match *never {},
        }
    }

    /// Lists configured remotes along with their fetch and push URLs.
    pub fn remotes(&self) -> Result<Vec<RemoteInfo>> {
        match &self.inner {
            #[cfg(feature = "gix")]
            RepoInner::Gix(repo) => repo.remotes(),
            #[cfg(feature = "libgit2")]
            RepoInner::Libgit2(repo) => repo.remotes(),
            #[cfg(not(any(feature = "gix", feature = "libgit2")))]
            RepoInner::Uninhabited(never) => match *never {},
        }
    }

    /// Lists configured remotes strictly from this repository's local `.git/config` file,
    /// without consulting user/system config files or external `[include]` directives.
    pub fn remotes_local(&self) -> Result<Vec<RemoteInfo>> {
        let config_path = self.common_dir().join("config");
        crate::common::read_local_git_remotes(&config_path)
    }

    /// Lists the main repository and all linked worktrees.
    pub fn worktrees(&self) -> Result<Vec<WorktreeInfo>> {
        match &self.inner {
            #[cfg(feature = "gix")]
            RepoInner::Gix(repo) => repo.worktrees(),
            #[cfg(feature = "libgit2")]
            RepoInner::Libgit2(repo) => repo.worktrees(),
            #[cfg(not(any(feature = "gix", feature = "libgit2")))]
            RepoInner::Uninhabited(never) => match *never {},
        }
    }

    /// Reads a Git configuration value by dotted key (e.g. `"user.name"`, `"remote.origin.url"`).
    pub fn config_get(&self, key: &str) -> Result<Option<String>> {
        match &self.inner {
            #[cfg(feature = "gix")]
            RepoInner::Gix(repo) => repo.config_get(key),
            #[cfg(feature = "libgit2")]
            RepoInner::Libgit2(repo) => repo.config_get(key),
            #[cfg(not(any(feature = "gix", feature = "libgit2")))]
            RepoInner::Uninhabited(never) => match *never {},
        }
    }

    /// Reads a Git configuration value strictly from this repository's local `.git/config` file,
    /// without consulting user/system config files or external `[include]` directives.
    pub fn config_get_local(&self, key: &str) -> Result<Option<String>> {
        let config_path = self.common_dir().join("config");
        crate::common::read_local_git_config_value(&config_path, key)
    }

    /// Lists entries in the root tree (or `subdir`) at `rev` (defaults to `"HEAD"`).
    pub fn list_tree(&self, rev: Option<&str>, subdir: Option<&str>) -> Result<Vec<TreeEntryInfo>> {
        match &self.inner {
            #[cfg(feature = "gix")]
            RepoInner::Gix(repo) => repo.list_tree(rev, subdir),
            #[cfg(feature = "libgit2")]
            RepoInner::Libgit2(repo) => repo.list_tree(rev, subdir),
            #[cfg(not(any(feature = "gix", feature = "libgit2")))]
            RepoInner::Uninhabited(never) => match *never {},
        }
    }

    /// Reads a blob at repository-relative `path` at revision `rev` (defaults to `"HEAD"`).
    ///
    /// Valid UTF-8 non-binary blobs are returned with `encoding: "utf8"`; binary or non-UTF-8 blobs
    /// are returned with `encoding: "base64"` and `is_binary: true`.
    pub fn read_blob(&self, path: &str, rev: Option<&str>) -> Result<BlobContent> {
        match &self.inner {
            #[cfg(feature = "gix")]
            RepoInner::Gix(repo) => repo.read_blob(path, rev),
            #[cfg(feature = "libgit2")]
            RepoInner::Libgit2(repo) => repo.read_blob(path, rev),
            #[cfg(not(any(feature = "gix", feature = "libgit2")))]
            RepoInner::Uninhabited(never) => match *never {},
        }
    }

    /// Computes line-range blame attribution for repository-relative `path` at `rev` (defaults to `"HEAD"`).
    pub fn blame(&self, path: &str, rev: Option<&str>) -> Result<Vec<BlameHunk>> {
        match &self.inner {
            #[cfg(feature = "gix")]
            RepoInner::Gix(repo) => repo.blame(path, rev),
            #[cfg(feature = "libgit2")]
            RepoInner::Libgit2(repo) => repo.blame(path, rev),
            #[cfg(not(any(feature = "gix", feature = "libgit2")))]
            RepoInner::Uninhabited(never) => match *never {},
        }
    }

    /// Computes a structured multi-file diff between two commit/revision specs.
    pub fn diff_commits(&self, from_rev: &str, to_rev: &str, options: DiffOptions) -> Result<DiffResult> {
        match &self.inner {
            #[cfg(feature = "gix")]
            RepoInner::Gix(repo) => repo.diff_commits(from_rev, to_rev, options),
            #[cfg(feature = "libgit2")]
            RepoInner::Libgit2(repo) => repo.diff_commits(from_rev, to_rev, options),
            #[cfg(not(any(feature = "gix", feature = "libgit2")))]
            RepoInner::Uninhabited(never) => match *never {},
        }
    }

    /// Computes a structured multi-file diff of either staged changes (`HEAD..index`) or
    /// unstaged working-tree changes (`index..workdir`).
    pub fn diff_working_tree(&self, options: DiffOptions) -> Result<DiffResult> {
        match &self.inner {
            #[cfg(feature = "gix")]
            RepoInner::Gix(repo) => repo.diff_working_tree(options),
            #[cfg(feature = "libgit2")]
            RepoInner::Libgit2(repo) => repo.diff_working_tree(options),
            #[cfg(not(any(feature = "gix", feature = "libgit2")))]
            RepoInner::Uninhabited(never) => match *never {},
        }
    }

    /// Stages one or more repository-relative paths into the Git index.
    pub fn stage_paths(&self, paths: &[String]) -> Result<Vec<String>> {
        match &self.inner {
            #[cfg(feature = "gix")]
            RepoInner::Gix(repo) => repo.stage_paths(paths),
            #[cfg(feature = "libgit2")]
            RepoInner::Libgit2(repo) => repo.stage_paths(paths),
            #[cfg(not(any(feature = "gix", feature = "libgit2")))]
            RepoInner::Uninhabited(never) => match *never {},
        }
    }

    /// Unstages one or more repository-relative paths by restoring each path's index entry to `HEAD`
    /// (or removing it from the index if absent from `HEAD` or if `HEAD` is unborn).
    pub fn unstage_paths(&self, paths: &[String]) -> Result<Vec<String>> {
        match &self.inner {
            #[cfg(feature = "gix")]
            RepoInner::Gix(repo) => repo.unstage_paths(paths),
            #[cfg(feature = "libgit2")]
            RepoInner::Libgit2(repo) => repo.unstage_paths(paths),
            #[cfg(not(any(feature = "gix", feature = "libgit2")))]
            RepoInner::Uninhabited(never) => match *never {},
        }
    }

    /// Writes a tree from the current Git index, creates a commit object with `message`,
    /// and advances `HEAD` (or the branch `HEAD` points to).
    pub fn commit(
        &self,
        message: &str,
        author: Option<SignatureInput>,
        committer: Option<SignatureInput>,
    ) -> Result<CommitResult> {
        match &self.inner {
            #[cfg(feature = "gix")]
            RepoInner::Gix(repo) => repo.commit(message, author, committer),
            #[cfg(feature = "libgit2")]
            RepoInner::Libgit2(repo) => repo.commit(message, author, committer),
            #[cfg(not(any(feature = "gix", feature = "libgit2")))]
            RepoInner::Uninhabited(never) => match *never {},
        }
    }
}
