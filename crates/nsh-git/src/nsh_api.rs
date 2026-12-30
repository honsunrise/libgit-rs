//! Native Shell (`nshm`) bindings exposing `Git` and `GitRepo` to TSX, enforced by NSH's `Access`
//! capability sandbox (`capabilities.fs.read` / `capabilities.fs.write`).

#![forbid(unsafe_code)]

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use libgit_rs::{
    BlameHunk, BlobContent, BranchInfo, CommitDetail, CommitInfo, CommitResult, DiffOptions, DiffResult,
    EngineInfo, GitBackend, GitError, LogOptions, RemoteInfo, RepoInfo, SignatureInput, StatusOptions,
    StatusSummary, TagInfo, TextDiffResult, TreeEntryInfo, WorktreeInfo,
};
use nsh_core::access::FileRefusal;
use nsh_core::element::{JsError, System, class, module};

/// Authorizes and resolves a repository path against `capabilities.fs.read` (when `write == false`)
/// or `capabilities.fs.write` (when `write == true`), blocking relative escapes, `..` traversal,
/// and symlinks resolving outside granted roots.
pub fn authorize_git_path(sys: &System, path: &str, write: bool) -> Result<PathBuf, GitError> {
    if path.is_empty() || path.contains('\0') {
        return Err(GitError::InvalidArgument("invalid repository path".to_owned()));
    }
    if !nsh_core::access::native_files(sys.os) {
        return Err(GitError::Unsupported(
            "native filesystem access is unavailable on this platform".to_owned(),
        ));
    }

    let data_dir = sys.data_dir.clone().unwrap_or_default();
    let capability = if write { "fs.write" } else { "fs.read" };

    sys.access
        .authorize_file_with_paths(Path::new(path), &data_dir, &sys.paths, write)
        .map_err(|refusal| map_file_refusal(refusal, capability, path))
}

/// Authorizes an already-resolved filesystem path (canonicalizing existing paths when possible)
/// against `capabilities.fs.read` or `capabilities.fs.write`.
pub fn authorize_resolved_path(sys: &System, path: &Path, write: bool) -> Result<PathBuf, GitError> {
    let checked = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let text = checked.to_string_lossy().into_owned();
    authorize_git_path(sys, &text, write)
}

fn map_file_refusal(refusal: FileRefusal, capability: &str, target: &str) -> GitError {
    let message = match refusal {
        FileRefusal::NotGranted(msg) => format!("nsh-git {capability} access to `{target}` denied: {msg}"),
        FileRefusal::Invalid(msg) => format!("nsh-git rejected path `{target}`: {msg}"),
        other => format!("nsh-git {capability} access to `{target}` denied: {other}"),
    };
    GitError::AccessDenied {
        message,
        capability: capability.to_owned(),
        target: target.to_owned(),
    }
}

/// Top-level `Git` module namespace exported from `"nsh-git"`.
#[module]
#[derive(Default)]
#[non_exhaustive]
pub struct Git;

#[module]
impl Git {
    /// Returns metadata describing the embedded Git engine and compiled backends (`gix`, `libgit2`).
    pub fn engine_info() -> EngineInfo {
        libgit_rs::engine_info()
    }

    /// Computes a structured diff and unified patch between two strings using `imara-diff`.
    pub fn diff_text(old_text: String, new_text: String, options: Option<DiffOptions>) -> TextDiffResult {
        libgit_rs::diff_text(&old_text, &new_text, options.unwrap_or_default())
    }

    /// Initializes a new Git repository at `path` (requires `capabilities.fs.write`).
    pub fn init(
        path: String,
        bare: Option<bool>,
        backend: Option<GitBackend>,
        sys: System,
    ) -> Result<GitRepo, JsError> {
        GitRepo::init(path, bare, backend, sys)
    }

    /// Opens an existing Git repository at `path` (requires `capabilities.fs.read`).
    pub fn open(path: String, backend: Option<GitBackend>, sys: System) -> Result<GitRepo, JsError> {
        GitRepo::open(path, backend, sys)
    }

    /// Discovers an existing Git repository from `path` upward (requires `capabilities.fs.read` on
    /// both `path` and the discovered repository root).
    pub fn discover(path: String, backend: Option<GitBackend>, sys: System) -> Result<GitRepo, JsError> {
        GitRepo::discover(path, backend, sys)
    }
}

/// Sandboxed Git repository handle exposed to Native Shell JS/TSX applications.
#[class]
pub struct GitRepo {
    inner: libgit_rs::GitRepo,
    root_path: PathBuf,
    git_dir: PathBuf,
    common_dir: PathBuf,
}

impl GitRepo {
    fn from_inner(inner: libgit_rs::GitRepo) -> Self {
        let root_path = inner.root_path();
        let git_dir = inner.git_dir();
        let common_dir = inner.common_dir();
        let root_path = std::fs::canonicalize(&root_path).unwrap_or(root_path);
        let git_dir = std::fs::canonicalize(&git_dir).unwrap_or(git_dir);
        let common_dir = std::fs::canonicalize(&common_dir).unwrap_or(common_dir);
        Self {
            inner,
            root_path,
            git_dir,
            common_dir,
        }
    }

    fn authorize_self(&self, sys: &System, write: bool) -> Result<(), GitError> {
        authorize_resolved_path(sys, &self.root_path, write)?;
        authorize_resolved_path(sys, &self.git_dir, write)?;
        authorize_resolved_path(sys, &self.common_dir, write)?;

        // Guard against symlinked `.git/config` escaping granted roots.
        let local_config = self.common_dir.join("config");
        if std::fs::symlink_metadata(&local_config).is_ok() {
            authorize_resolved_path(sys, &local_config, write)?;
        }

        // Guard against symlinked `objects/` or `objects/info/alternates` escaping `fs.read`.
        let objects_dir = self.common_dir.join("objects");
        if std::fs::symlink_metadata(&objects_dir).is_ok() {
            authorize_resolved_path(sys, &objects_dir, write)?;
            authorize_object_alternates(sys, &objects_dir)?;
        }
        Ok(())
    }
}

const MAX_ALTERNATES_DEPTH: usize = 8;

fn authorize_object_alternates(sys: &System, root_objects_dir: &Path) -> Result<(), GitError> {
    let mut visited = HashSet::new();
    let mut queue: Vec<(PathBuf, usize)> = vec![(root_objects_dir.to_path_buf(), 0)];

    while let Some((objects_dir, depth)) = queue.pop() {
        let canon_obj = std::fs::canonicalize(&objects_dir).unwrap_or_else(|_| objects_dir.clone());
        if !visited.insert(canon_obj.clone()) {
            continue;
        }
        let alternates_path = canon_obj.join("info").join("alternates");
        let meta = match std::fs::symlink_metadata(&alternates_path) {
            Ok(m) => m,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => continue,
            Err(err) => return Err(GitError::from(err)),
        };
        let _ = meta;
        authorize_resolved_path(sys, &alternates_path, false)?;

        if depth >= MAX_ALTERNATES_DEPTH {
            return Err(GitError::AccessDenied {
                message: "nsh-git rejected nested objects/info/alternates exceeding depth limit".to_owned(),
                capability: "fs.read".to_owned(),
                target: alternates_path.to_string_lossy().into_owned(),
            });
        }

        let content = std::fs::read_to_string(&alternates_path)?;
        for raw_line in content.lines() {
            let trimmed = raw_line.trim();
            if trimmed.is_empty() || trimmed.starts_with('#') {
                continue;
            }
            let alt_str = unquote_alternate_line(trimmed);
            if alt_str.is_empty() {
                continue;
            }
            let alt_path = Path::new(&alt_str);
            let resolved_alt = if alt_path.is_absolute() {
                alt_path.to_path_buf()
            } else {
                canon_obj.join(alt_path)
            };
            authorize_resolved_path(sys, &resolved_alt, false)?;
            queue.push((resolved_alt, depth + 1));
        }
    }
    Ok(())
}

fn unquote_alternate_line(line: &str) -> String {
    if let Some(inner) = line.strip_prefix('"').and_then(|s| s.strip_suffix('"')) {
        let mut out = String::with_capacity(inner.len());
        let mut chars = inner.chars();
        while let Some(ch) = chars.next() {
            if ch == '\\' {
                match chars.next() {
                    Some('n') => out.push('\n'),
                    Some('t') => out.push('\t'),
                    Some('r') => out.push('\r'),
                    Some(other) => out.push(other),
                    None => {},
                }
            } else {
                out.push(ch);
            }
        }
        out
    } else {
        line.to_owned()
    }
}

#[class]
impl GitRepo {
    /// Initializes a new Git repository at `path` (requires `capabilities.fs.write`).
    pub fn init(
        path: String,
        bare: Option<bool>,
        backend: Option<GitBackend>,
        sys: System,
    ) -> Result<Self, JsError> {
        let resolved = authorize_git_path(&sys, &path, true)?;
        let inner = libgit_rs::GitRepo::init_with_backend(
            &resolved,
            bare.unwrap_or(false),
            backend.unwrap_or_default(),
        )?;
        let wrapped = Self::from_inner(inner);
        wrapped.authorize_self(&sys, true)?;
        Ok(wrapped)
    }

    /// Opens an existing Git repository at `path` (requires `capabilities.fs.read`).
    pub fn open(path: String, backend: Option<GitBackend>, sys: System) -> Result<Self, JsError> {
        let resolved = authorize_git_path(&sys, &path, false)?;
        let inner = libgit_rs::GitRepo::open_with_backend(&resolved, backend.unwrap_or_default())?;
        let wrapped = Self::from_inner(inner);
        wrapped.authorize_self(&sys, false)?;
        Ok(wrapped)
    }

    /// Discovers an existing Git repository searching upward from `path` (requires `capabilities.fs.read`
    /// on both `path` and the discovered repository).
    pub fn discover(path: String, backend: Option<GitBackend>, sys: System) -> Result<Self, JsError> {
        let resolved = authorize_git_path(&sys, &path, false)?;
        let inner = libgit_rs::GitRepo::discover_with_backend(&resolved, backend.unwrap_or_default())?;
        let wrapped = Self::from_inner(inner);
        wrapped.authorize_self(&sys, false)?;
        Ok(wrapped)
    }

    /// Canonicalized primary path of this repository.
    #[getter]
    pub fn path(&self) -> String {
        self.root_path.to_string_lossy().into_owned()
    }

    /// Returns the active concrete Git backend (`"gix"` or `"libgit2"`) backing this handle.
    pub fn backend(&self) -> GitBackend {
        self.inner.backend()
    }

    /// Returns high-level repository metadata (`HEAD`, branch, bare/detached/unborn state).
    pub fn info(&self, sys: System) -> Result<RepoInfo, JsError> {
        self.authorize_self(&sys, false)?;
        self.inner.info().map_err(Into::into)
    }

    /// Returns staged, unstaged, and untracked working-tree status entries and summary counts.
    pub fn status(&self, options: Option<StatusOptions>, sys: System) -> Result<StatusSummary, JsError> {
        self.authorize_self(&sys, false)?;
        self.inner.status(options.unwrap_or_default()).map_err(Into::into)
    }

    /// Walks commit history starting at `options.rev` (defaults to `"HEAD"`).
    pub fn log(&self, options: Option<LogOptions>, sys: System) -> Result<Vec<CommitInfo>, JsError> {
        self.authorize_self(&sys, false)?;
        self.inner.log(options.unwrap_or_default()).map_err(Into::into)
    }

    /// Returns full metadata and file diff summary for a single commit `rev`.
    pub fn show_commit(&self, rev: String, sys: System) -> Result<CommitDetail, JsError> {
        self.authorize_self(&sys, false)?;
        self.inner.show_commit(&rev).map_err(Into::into)
    }

    /// Lists all local and remote-tracking branches.
    pub fn branches(&self, sys: System) -> Result<Vec<BranchInfo>, JsError> {
        self.authorize_self(&sys, false)?;
        self.inner.branches().map_err(Into::into)
    }

    /// Creates a new local branch `name` pointing at `target` (defaults to `HEAD`; requires `fs.write`).
    pub fn create_branch(
        &self,
        name: String,
        target: Option<String>,
        sys: System,
    ) -> Result<BranchInfo, JsError> {
        self.authorize_self(&sys, true)?;
        self.inner
            .create_branch(&name, target.as_deref())
            .map_err(Into::into)
    }

    /// Deletes a local branch `name` (requires `fs.write`).
    pub fn delete_branch(&self, name: String, sys: System) -> Result<(), JsError> {
        self.authorize_self(&sys, true)?;
        self.inner.delete_branch(&name).map_err(Into::into)
    }

    /// Lists all lightweight and annotated tags.
    pub fn tags(&self, sys: System) -> Result<Vec<TagInfo>, JsError> {
        self.authorize_self(&sys, false)?;
        self.inner.tags().map_err(Into::into)
    }

    /// Creates a lightweight or annotated tag (requires `fs.write`).
    pub fn create_tag(
        &self,
        name: String,
        target: Option<String>,
        message: Option<String>,
        tagger: Option<SignatureInput>,
        sys: System,
    ) -> Result<TagInfo, JsError> {
        self.authorize_self(&sys, true)?;
        self.inner
            .create_tag(&name, target.as_deref(), message.as_deref(), tagger)
            .map_err(Into::into)
    }

    /// Lists repository-local configured Git remotes with their fetch and push URLs.
    ///
    /// Restricts lookup to the repository's own `.git/config` without reading host user/system
    /// Git configuration or following external `[include]` directives.
    pub fn remotes(&self, sys: System) -> Result<Vec<RemoteInfo>, JsError> {
        self.authorize_self(&sys, false)?;
        self.inner.remotes_local().map_err(Into::into)
    }

    /// Lists the main repository and all linked worktrees.
    pub fn worktrees(&self, sys: System) -> Result<Vec<WorktreeInfo>, JsError> {
        self.authorize_self(&sys, false)?;
        self.inner.worktrees().map_err(Into::into)
    }

    /// Reads a repository-local Git configuration value by dotted key (e.g. `"user.name"`).
    ///
    /// Restricts lookup to the repository's own `.git/config` without reading host user/system
    /// Git configuration or following external `[include]` directives.
    pub fn config_get(&self, key: String, sys: System) -> Result<Option<String>, JsError> {
        self.authorize_self(&sys, false)?;
        self.inner.config_get_local(&key).map_err(Into::into)
    }

    /// Lists entries in the root tree (or `subdir`) at `rev` (defaults to `"HEAD"`).
    pub fn list_tree(
        &self,
        rev: Option<String>,
        subdir: Option<String>,
        sys: System,
    ) -> Result<Vec<TreeEntryInfo>, JsError> {
        self.authorize_self(&sys, false)?;
        self.inner
            .list_tree(rev.as_deref(), subdir.as_deref())
            .map_err(Into::into)
    }

    /// Reads a blob at `path` from revision `rev` (defaults to `"HEAD"`).
    pub fn read_blob(&self, path: String, rev: Option<String>, sys: System) -> Result<BlobContent, JsError> {
        self.authorize_self(&sys, false)?;
        self.inner.read_blob(&path, rev.as_deref()).map_err(Into::into)
    }

    /// Computes line-range blame attribution for `path` at revision `rev` (defaults to `"HEAD"`).
    pub fn blame(&self, path: String, rev: Option<String>, sys: System) -> Result<Vec<BlameHunk>, JsError> {
        self.authorize_self(&sys, false)?;
        self.inner.blame(&path, rev.as_deref()).map_err(Into::into)
    }

    /// Computes a structured multi-file diff between two revisions `fromRev` and `toRev`.
    pub fn diff_commits(
        &self,
        from_rev: String,
        to_rev: String,
        options: Option<DiffOptions>,
        sys: System,
    ) -> Result<DiffResult, JsError> {
        self.authorize_self(&sys, false)?;
        self.inner
            .diff_commits(&from_rev, &to_rev, options.unwrap_or_default())
            .map_err(Into::into)
    }

    /// Computes a structured multi-file diff of staged (`staged: true`) or unstaged working-tree changes.
    pub fn diff_working_tree(
        &self,
        options: Option<DiffOptions>,
        sys: System,
    ) -> Result<DiffResult, JsError> {
        self.authorize_self(&sys, false)?;
        self.inner
            .diff_working_tree(options.unwrap_or_default())
            .map_err(Into::into)
    }

    /// Stages repository-relative `paths` into the Git index (requires `capabilities.fs.write`).
    pub fn stage_paths(&self, paths: Vec<String>, sys: System) -> Result<Vec<String>, JsError> {
        self.authorize_self(&sys, true)?;
        self.inner.stage_paths(&paths).map_err(Into::into)
    }

    /// Unstages repository-relative `paths` from the Git index (requires `capabilities.fs.write`).
    pub fn unstage_paths(&self, paths: Vec<String>, sys: System) -> Result<Vec<String>, JsError> {
        self.authorize_self(&sys, true)?;
        self.inner.unstage_paths(&paths).map_err(Into::into)
    }

    /// Writes a tree from the current index, creates a commit, and advances `HEAD` (requires `fs.write`).
    pub fn commit(
        &self,
        message: String,
        author: Option<SignatureInput>,
        committer: Option<SignatureInput>,
        sys: System,
    ) -> Result<CommitResult, JsError> {
        self.authorize_self(&sys, true)?;
        self.inner.commit(&message, author, committer).map_err(Into::into)
    }
}
