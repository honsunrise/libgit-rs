//! Git backend backed by vendored `libgit2` (`git2`).

#![forbid(unsafe_code)]

mod history;
mod refs;
mod status;
mod tree;
mod write;

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use crate::common::{
    WorktreeRead, aggregate_file_diffs, normalize_path_buf, normalize_path_string, read_worktree_entry_safe,
    short_oid_str, validate_signature_input,
};
use crate::diff::diff_file_bytes_with_modes;
use crate::error::{GitError, Result};
use crate::types::{
    CommitInfo, DiffOptions, DiffResult, FileChangeKind, RemoteInfo, RepoInfo, SignatureInfo, SignatureInput,
    StatusOptions, WorktreeInfo,
};

#[derive(Debug, Clone)]
pub(crate) struct Libgit2Repo {
    open_path: PathBuf,
    git_dir: PathBuf,
    common_dir: PathBuf,
    workdir: Option<PathBuf>,
    is_bare: bool,
}

impl Libgit2Repo {
    fn from_repo(repo: &git2::Repository) -> Self {
        let is_bare = repo.is_bare();
        let git_dir = normalize_path_buf(repo.path());
        let common_dir = normalize_path_buf(repo.commondir());
        let workdir = repo.workdir().map(normalize_path_buf);
        let open_path = workdir.clone().unwrap_or_else(|| git_dir.clone());
        Self {
            open_path,
            git_dir,
            common_dir,
            workdir,
            is_bare,
        }
    }

    pub(crate) fn init(path: &Path, bare: bool) -> Result<Self> {
        std::fs::create_dir_all(path)?;
        let repo = if bare {
            git2::Repository::init_bare(path)
        } else {
            git2::Repository::init(path)
        }
        .map_err(|err| {
            GitError::Git(format!(
                "failed to initialize repository at '{}' with libgit2: {err}",
                path.display()
            ))
        })?;
        Ok(Self::from_repo(&repo))
    }

    pub(crate) fn open(path: &Path) -> Result<Self> {
        let repo = git2::Repository::open(path).map_err(|err| {
            GitError::NotARepo(format!(
                "failed to open git repository at '{}' with libgit2: {err}",
                path.display()
            ))
        })?;
        Ok(Self::from_repo(&repo))
    }

    pub(crate) fn discover(path: &Path) -> Result<Self> {
        let repo = git2::Repository::discover(path).map_err(|err| {
            GitError::NotARepo(format!(
                "failed to discover git repository from '{}' with libgit2: {err}",
                path.display()
            ))
        })?;
        Ok(Self::from_repo(&repo))
    }

    pub(crate) fn open_repo(&self) -> Result<git2::Repository> {
        let res = if self.is_bare {
            git2::Repository::open_bare(&self.git_dir)
        } else {
            git2::Repository::open(&self.open_path)
        };
        let repo = res.map_err(|err| {
            GitError::Git(format!(
                "failed to open libgit2 repository at '{}': {err}",
                self.open_path.display()
            ))
        })?;

        let canon = |p: &Path| std::fs::canonicalize(p).unwrap_or_else(|_| normalize_path_buf(p));
        if canon(repo.path()) != canon(&self.git_dir)
            || canon(repo.commondir()) != canon(&self.common_dir)
            || repo.workdir().map(canon) != self.workdir.as_deref().map(canon)
        {
            return Err(GitError::Conflict(
                "repository git_dir/common_dir/workdir changed since handle was opened".to_owned(),
            ));
        }

        Ok(repo)
    }

    pub(crate) fn root_path(&self) -> PathBuf {
        self.workdir.clone().unwrap_or_else(|| self.git_dir.clone())
    }

    pub(crate) fn git_dir(&self) -> PathBuf {
        self.git_dir.clone()
    }

    pub(crate) fn common_dir(&self) -> PathBuf {
        self.common_dir.clone()
    }

    pub(crate) fn info(&self) -> Result<RepoInfo> {
        let repo = self.open_repo()?;
        let is_bare = repo.is_bare();
        let workdir = repo.workdir().map(normalize_path_string);
        let git_dir = normalize_path_string(repo.path());
        let path = workdir.clone().unwrap_or_else(|| git_dir.clone());

        let is_unborn = is_head_unborn(&repo);
        let is_detached = repo.head_detached().unwrap_or(false);
        let head_ref = read_symbolic_head_target(&repo);
        let branch_name = head_ref
            .as_deref()
            .and_then(|r| r.strip_prefix("refs/heads/"))
            .map(str::to_owned);
        let head_commit = if is_unborn {
            None
        } else {
            repo.head()
                .ok()
                .and_then(|h| h.peel_to_commit().ok())
                .map(|c| c.id().to_string())
        };

        Ok(RepoInfo {
            path,
            workdir,
            git_dir,
            is_bare,
            head_ref,
            head_commit,
            is_detached,
            is_unborn,
            branch_name,
        })
    }

    pub(crate) fn config_get(&self, key: &str) -> Result<Option<String>> {
        if key.trim().is_empty() {
            return Err(GitError::InvalidArgument("config key cannot be empty".to_owned()));
        }
        let repo = self.open_repo()?;
        let mut cfg = repo
            .config()
            .map_err(|err| GitError::Git(format!("failed to open git config: {err}")))?;
        let snap = cfg
            .snapshot()
            .map_err(|err| GitError::Git(format!("failed to snapshot git config: {err}")))?;
        match snap.get_string(key) {
            Ok(val) => Ok(Some(val)),
            Err(err) if err.code() == git2::ErrorCode::NotFound => Ok(None),
            Err(err) => Err(GitError::Git(format!("failed to read config key '{key}': {err}"))),
        }
    }

    pub(crate) fn remotes(&self) -> Result<Vec<RemoteInfo>> {
        let repo = self.open_repo()?;
        let remote_names = repo
            .remotes()
            .map_err(|err| GitError::Git(format!("failed to list remotes: {err}")))?;
        let mut names: Vec<String> = remote_names.iter().flatten().map(str::to_owned).collect();
        names.sort();

        let mut out = Vec::with_capacity(names.len());
        for name in names {
            let remote = repo
                .find_remote(&name)
                .map_err(|err| GitError::Git(format!("failed to load remote '{name}': {err}")))?;
            let fetch_url = remote.url().map(str::to_owned);
            let push_url = remote.pushurl().map(str::to_owned).or_else(|| fetch_url.clone());
            out.push(RemoteInfo {
                name,
                fetch_url,
                push_url,
            });
        }
        Ok(out)
    }

    pub(crate) fn worktrees(&self) -> Result<Vec<WorktreeInfo>> {
        let repo = self.open_repo()?;
        let main_repo = if repo.is_worktree() {
            let common = repo.commondir();
            let candidate = if common.file_name().is_some_and(|n| n == ".git") {
                common.parent().unwrap_or(common)
            } else {
                common
            };
            git2::Repository::open(candidate).map_err(|err| {
                GitError::Git(format!("failed to open main repository from '{}': {err}", candidate.display()))
            })?
        } else {
            repo
        };

        let mut out = Vec::new();
        out.push(worktree_info_from_repo(&main_repo, "main".to_owned(), true, false, None));

        let wt_names = main_repo
            .worktrees()
            .map_err(|err| GitError::Git(format!("failed to enumerate linked worktrees: {err}")))?;
        for wt_name in wt_names.iter().flatten() {
            let wt = match main_repo.find_worktree(wt_name) {
                Ok(wt) => wt,
                Err(_) => continue,
            };
            let (is_locked, lock_reason) = match wt.is_locked() {
                Ok(git2::WorktreeLockStatus::Unlocked) => (false, None),
                Ok(git2::WorktreeLockStatus::Locked(reason)) => {
                    (true, reason.map(|r| r.trim().to_owned()).filter(|s| !s.is_empty()))
                },
                Err(_) => (false, None),
            };
            let base_path = normalize_path_string(wt.path());
            let fallback_git_dir =
                normalize_path_string(&main_repo.commondir().join("worktrees").join(wt_name));

            match git2::Repository::open_from_worktree(&wt) {
                Ok(wt_repo) => {
                    let mut info =
                        worktree_info_from_repo(&wt_repo, wt_name.to_owned(), false, is_locked, lock_reason);
                    if info.path.is_empty() {
                        info.path = base_path;
                    }
                    out.push(info);
                },
                Err(_) => {
                    out.push(WorktreeInfo {
                        name: wt_name.to_owned(),
                        path: base_path,
                        git_dir: fallback_git_dir,
                        is_main: false,
                        is_bare: false,
                        is_locked,
                        lock_reason,
                        head_ref: None,
                        head_commit: None,
                    });
                },
            }
        }
        Ok(out)
    }

    pub(crate) fn diff_commits(
        &self,
        from_rev: &str,
        to_rev: &str,
        options: DiffOptions,
    ) -> Result<DiffResult> {
        let repo = self.open_repo()?;
        let from_tree = resolve_tree_for_rev(&repo, from_rev)?;
        let to_tree = resolve_tree_for_rev(&repo, to_rev)?;
        diff_trees(&repo, Some(&from_tree), Some(&to_tree), options)
    }

    pub(crate) fn diff_working_tree(&self, options: DiffOptions) -> Result<DiffResult> {
        let repo = self.open_repo()?;
        let workdir = require_workdir(&repo)?;
        let staged = options.staged.unwrap_or(false);

        if staged {
            let head_tree = repo.head().ok().and_then(|h| h.peel_to_tree().ok());
            let index = repo
                .index()
                .map_err(|err| GitError::Git(format!("failed to open index: {err}")))?;
            if index.has_conflicts() {
                return Err(GitError::Conflict(
                    "cannot compute staged diff with unresolved merge conflicts in index".to_owned(),
                ));
            }
            let mut diff_opts = git2::DiffOptions::new();
            let mut diff = repo
                .diff_tree_to_index(head_tree.as_ref(), Some(&index), Some(&mut diff_opts))
                .map_err(|err| GitError::Git(format!("failed to diff HEAD against index: {err}")))?;
            return collect_git2_diff(&repo, &mut diff, options);
        }

        let index = repo
            .index()
            .map_err(|err| GitError::Git(format!("failed to open index: {err}")))?;
        let canon_workdir = std::fs::canonicalize(workdir)?;

        // Query libgit2's filtered index-to-workdir delta set so clean CRLF-normalized files
        // configured via `.gitattributes` / `core.autocrlf` are not reported as false positives.
        let mut wt_diff_opts = git2::DiffOptions::new();
        wt_diff_opts.include_typechange(true);
        let wt_diff = repo
            .diff_index_to_workdir(Some(&index), Some(&mut wt_diff_opts))
            .map_err(|err| GitError::Git(format!("failed to inspect working-tree deltas: {err}")))?;
        let mut wt_changed_paths: HashSet<String> = HashSet::new();
        for delta in wt_diff.deltas() {
            if let Some(p) = delta.new_file().path().or_else(|| delta.old_file().path()) {
                wt_changed_paths.insert(p.to_string_lossy().into_owned());
            }
            if let Some(p) = delta.old_file().path() {
                wt_changed_paths.insert(p.to_string_lossy().into_owned());
            }
        }

        let mut files = Vec::new();
        for entry in index.iter() {
            // Stage bits are in bits 12..14 of entry.flags.
            if ((entry.flags >> 12) & 0x3) != 0 {
                continue;
            }
            // Skip submodules / gitlinks (mode 160000).
            if entry.mode == 0o160000 {
                continue;
            }
            let rela_path = String::from_utf8_lossy(&entry.path).into_owned();
            let old_mode = entry.mode;
            let old_bytes = read_blob_bytes(&repo, entry.id)?;

            match read_worktree_entry_safe(workdir, &canon_workdir, &rela_path)? {
                WorktreeRead::File { bytes, mode } => {
                    #[cfg(unix)]
                    let new_mode = mode;
                    #[cfg(not(unix))]
                    let new_mode = if old_mode == 0o100755 { 0o100755 } else { mode };
                    let type_changed = old_mode == 0o120000;
                    let content_changed = bytes != old_bytes && wt_changed_paths.contains(&rela_path);
                    if content_changed || new_mode != old_mode {
                        files.push(diff_file_bytes_with_modes(
                            rela_path,
                            None,
                            if type_changed {
                                FileChangeKind::TypeChange
                            } else {
                                FileChangeKind::Modified
                            },
                            Some(&old_bytes),
                            Some(&bytes),
                            Some(old_mode),
                            Some(new_mode),
                            options.clone(),
                        ));
                    }
                },
                WorktreeRead::Symlink { target_bytes } => {
                    let new_mode = 0o120000u32;
                    let type_changed = old_mode != 0o120000;
                    if target_bytes != old_bytes || type_changed {
                        files.push(diff_file_bytes_with_modes(
                            rela_path,
                            None,
                            if type_changed {
                                FileChangeKind::TypeChange
                            } else {
                                FileChangeKind::Modified
                            },
                            Some(&old_bytes),
                            Some(&target_bytes),
                            Some(old_mode),
                            Some(new_mode),
                            options.clone(),
                        ));
                    }
                },
                WorktreeRead::Missing => {
                    files.push(diff_file_bytes_with_modes(
                        rela_path,
                        None,
                        FileChangeKind::Deleted,
                        Some(&old_bytes),
                        None,
                        Some(old_mode),
                        None,
                        options.clone(),
                    ));
                },
                WorktreeRead::Other => continue,
            }
        }

        if options.include_untracked.unwrap_or(false) {
            let summary = self.status(StatusOptions {
                include_untracked: Some(true),
                include_ignored: Some(false),
            })?;
            for untracked_path in summary.untracked {
                match read_worktree_entry_safe(workdir, &canon_workdir, &untracked_path)? {
                    WorktreeRead::File { bytes, mode } => {
                        files.push(diff_file_bytes_with_modes(
                            untracked_path,
                            None,
                            FileChangeKind::Added,
                            None,
                            Some(&bytes),
                            None,
                            Some(mode),
                            options.clone(),
                        ));
                    },
                    WorktreeRead::Symlink { target_bytes } => {
                        files.push(diff_file_bytes_with_modes(
                            untracked_path,
                            None,
                            FileChangeKind::Added,
                            None,
                            Some(&target_bytes),
                            None,
                            Some(0o120000),
                            options.clone(),
                        ));
                    },
                    WorktreeRead::Missing | WorktreeRead::Other => {},
                }
            }
        }

        files.sort_by(|a, b| a.path.cmp(&b.path));
        Ok(aggregate_file_diffs(files))
    }
}

pub(crate) fn is_head_unborn(repo: &git2::Repository) -> bool {
    matches!(repo.head(), Err(err) if err.code() == git2::ErrorCode::UnbornBranch)
}

pub(crate) fn read_symbolic_head_target(repo: &git2::Repository) -> Option<String> {
    let head_ref = repo.find_reference("HEAD").ok()?;
    head_ref.symbolic_target().map(str::to_owned)
}

fn worktree_info_from_repo(
    repo: &git2::Repository,
    name: String,
    is_main: bool,
    is_locked: bool,
    lock_reason: Option<String>,
) -> WorktreeInfo {
    let is_bare = repo.is_bare();
    let git_dir = normalize_path_string(repo.path());
    let path = repo
        .workdir()
        .map(normalize_path_string)
        .unwrap_or_else(|| git_dir.clone());
    let head_ref = read_symbolic_head_target(repo);
    let head_commit = if is_head_unborn(repo) {
        None
    } else {
        repo.head()
            .ok()
            .and_then(|h| h.peel_to_commit().ok())
            .map(|c| c.id().to_string())
    };
    WorktreeInfo {
        name,
        path,
        git_dir,
        is_main,
        is_bare,
        is_locked,
        lock_reason,
        head_ref,
        head_commit,
    }
}

pub(crate) fn require_workdir(repo: &git2::Repository) -> Result<&Path> {
    if repo.is_bare() {
        return Err(GitError::BareRepo(
            "operation requires a working tree, but repository is bare".to_owned(),
        ));
    }
    repo.workdir().ok_or_else(|| {
        GitError::BareRepo("operation requires a working tree, but repository is bare".to_owned())
    })
}

pub(crate) fn signature_to_info(sig: &git2::Signature<'_>) -> SignatureInfo {
    let when = sig.when();
    SignatureInfo {
        name: String::from_utf8_lossy(sig.name_bytes()).into_owned(),
        email: String::from_utf8_lossy(sig.email_bytes()).into_owned(),
        timestamp: when.seconds(),
        offset_seconds: when.offset_minutes().saturating_mul(60),
    }
}

pub(crate) fn signature_from_input(input: &SignatureInput) -> Result<git2::Signature<'static>> {
    let (seconds, offset_seconds) = validate_signature_input(input)?;
    let time = git2::Time::new(seconds, offset_seconds / 60);
    git2::Signature::new(&input.name, &input.email, &time)
        .map_err(|err| GitError::InvalidArgument(format!("invalid signature: {err}")))
}

pub(crate) fn commit_to_info(commit: &git2::Commit<'_>) -> CommitInfo {
    let oid = commit.id().to_string();
    let short_oid = short_oid_str(&oid);
    let parents: Vec<String> = commit.parent_ids().map(|id| id.to_string()).collect();
    let tree_oid = commit.tree_id().to_string();
    let author = signature_to_info(&commit.author());
    let committer = signature_to_info(&commit.committer());
    let message = String::from_utf8_lossy(commit.message_bytes()).into_owned();
    let summary = message.lines().next().unwrap_or("").trim().to_owned();
    let timestamp = committer.timestamp;

    CommitInfo {
        oid,
        short_oid,
        parents,
        tree_oid,
        author,
        committer,
        summary,
        message,
        timestamp,
    }
}

pub(crate) fn resolve_commit_id(repo: &git2::Repository, rev: Option<&str>) -> Result<git2::Oid> {
    let spec = rev.unwrap_or("HEAD").trim();
    if spec.is_empty() {
        return Err(GitError::InvalidRev("revision specification cannot be empty".to_owned()));
    }
    if spec == "HEAD" && is_head_unborn(repo) {
        return Err(GitError::UnbornHead(
            "HEAD is unborn (repository has no commits yet)".to_owned(),
        ));
    }
    let obj = repo
        .revparse_single(spec)
        .map_err(|err| GitError::InvalidRev(format!("failed to resolve revision '{spec}': {err}")))?;
    let commit = obj.peel_to_commit().map_err(|err| {
        GitError::InvalidRev(format!("revision '{spec}' does not resolve to a commit: {err}"))
    })?;
    Ok(commit.id())
}

pub(crate) fn resolve_tree_for_rev<'repo>(
    repo: &'repo git2::Repository,
    rev: &str,
) -> Result<git2::Tree<'repo>> {
    let commit_id = resolve_commit_id(repo, Some(rev))?;
    let commit = repo
        .find_commit(commit_id)
        .map_err(|err| GitError::Git(format!("failed to load commit {commit_id}: {err}")))?;
    commit
        .tree()
        .map_err(|err| GitError::Git(format!("failed to load tree for {commit_id}: {err}")))
}

pub(crate) fn read_blob_bytes(repo: &git2::Repository, id: git2::Oid) -> Result<Vec<u8>> {
    let blob = repo
        .find_blob(id)
        .map_err(|err| GitError::Git(format!("failed to read blob {id}: {err}")))?;
    Ok(blob.content().to_vec())
}

fn is_blob_or_symlink_mode(mode: git2::FileMode) -> bool {
    matches!(
        mode,
        git2::FileMode::Blob
            | git2::FileMode::BlobExecutable
            | git2::FileMode::BlobGroupWritable
            | git2::FileMode::Link
    )
}

fn filemode_to_u32(mode: git2::FileMode) -> Option<u32> {
    match mode {
        git2::FileMode::Blob | git2::FileMode::BlobGroupWritable => Some(0o100644),
        git2::FileMode::BlobExecutable => Some(0o100755),
        git2::FileMode::Link => Some(0o120000),
        git2::FileMode::Commit => Some(0o160000),
        _ => None,
    }
}

pub(crate) fn diff_trees(
    repo: &git2::Repository,
    old_tree: Option<&git2::Tree<'_>>,
    new_tree: Option<&git2::Tree<'_>>,
    options: DiffOptions,
) -> Result<DiffResult> {
    let mut diff_opts = git2::DiffOptions::new();
    let mut diff = repo
        .diff_tree_to_tree(old_tree, new_tree, Some(&mut diff_opts))
        .map_err(|err| GitError::Git(format!("failed to diff trees: {err}")))?;
    collect_git2_diff(repo, &mut diff, options)
}

fn collect_git2_diff(
    repo: &git2::Repository,
    diff: &mut git2::Diff<'_>,
    options: DiffOptions,
) -> Result<DiffResult> {
    let mut find_opts = git2::DiffFindOptions::new();
    diff.find_similar(Some(&mut find_opts))
        .map_err(|err| GitError::Git(format!("failed to detect renames in diff: {err}")))?;

    let mut files = Vec::new();
    for delta in diff.deltas() {
        let old_file = delta.old_file();
        let new_file = delta.new_file();
        let old_is_blob = !old_file.id().is_zero() && is_blob_or_symlink_mode(old_file.mode());
        let new_is_blob = !new_file.id().is_zero() && is_blob_or_symlink_mode(new_file.mode());
        if !old_is_blob && !new_is_blob {
            continue;
        }

        let (status, path, old_path) = match delta.status() {
            git2::Delta::Added => {
                let p = new_file
                    .path()
                    .map(|p| p.to_string_lossy().into_owned())
                    .unwrap_or_default();
                (FileChangeKind::Added, p, None)
            },
            git2::Delta::Deleted => {
                let p = old_file
                    .path()
                    .map(|p| p.to_string_lossy().into_owned())
                    .unwrap_or_default();
                (FileChangeKind::Deleted, p, None)
            },
            git2::Delta::Modified => {
                let p = new_file
                    .path()
                    .or_else(|| old_file.path())
                    .map(|p| p.to_string_lossy().into_owned())
                    .unwrap_or_default();
                (FileChangeKind::Modified, p, None)
            },
            git2::Delta::Renamed => {
                let p = new_file
                    .path()
                    .map(|p| p.to_string_lossy().into_owned())
                    .unwrap_or_default();
                let src = old_file.path().map(|p| p.to_string_lossy().into_owned());
                (FileChangeKind::Renamed, p, src)
            },
            git2::Delta::Copied => {
                let p = new_file
                    .path()
                    .map(|p| p.to_string_lossy().into_owned())
                    .unwrap_or_default();
                let src = old_file.path().map(|p| p.to_string_lossy().into_owned());
                (FileChangeKind::Copied, p, src)
            },
            git2::Delta::Typechange => {
                let p = new_file
                    .path()
                    .or_else(|| old_file.path())
                    .map(|p| p.to_string_lossy().into_owned())
                    .unwrap_or_default();
                (FileChangeKind::TypeChange, p, None)
            },
            _ => continue,
        };

        let old_bytes = if old_is_blob {
            Some(read_blob_bytes(repo, old_file.id())?)
        } else {
            None
        };
        let new_bytes = if new_is_blob {
            Some(read_blob_bytes(repo, new_file.id())?)
        } else {
            None
        };
        let old_mode = if old_is_blob {
            filemode_to_u32(old_file.mode())
        } else {
            None
        };
        let new_mode = if new_is_blob {
            filemode_to_u32(new_file.mode())
        } else {
            None
        };

        files.push(diff_file_bytes_with_modes(
            path,
            old_path,
            status,
            old_bytes.as_deref(),
            new_bytes.as_deref(),
            old_mode,
            new_mode,
            options.clone(),
        ));
    }

    files.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(aggregate_file_diffs(files))
}
