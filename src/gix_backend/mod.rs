//! Pure-Rust Git backend backed by `gix` (`gitoxide`).

#![forbid(unsafe_code)]

mod history;
mod refs;
mod status;
mod tree;
mod write;

use std::io::Read as _;
use std::path::{Path, PathBuf};

use gix::bstr::{BStr, ByteSlice};
use gix::date::Time;
use gix::object::tree::diff::ChangeDetached;
use gix::objs::Find as _;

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
pub(crate) struct GixRepo {
    inner: gix::ThreadSafeRepository,
}

impl GixRepo {
    pub(crate) fn init(path: &Path, bare: bool) -> Result<Self> {
        std::fs::create_dir_all(path)?;
        let repo = if bare {
            gix::init_bare(path)
        } else {
            gix::init(path)
        }
        .map_err(|err| {
            GitError::Git(format!("failed to initialize repository at '{}': {err}", path.display()))
        })?;
        Ok(Self {
            inner: repo.into_sync(),
        })
    }

    pub(crate) fn open(path: &Path) -> Result<Self> {
        let repo = gix::open(path).map_err(|err| {
            GitError::NotARepo(format!("failed to open git repository at '{}': {err}", path.display()))
        })?;
        Ok(Self {
            inner: repo.into_sync(),
        })
    }

    pub(crate) fn discover(path: &Path) -> Result<Self> {
        let repo = gix::discover(path).map_err(|err| {
            GitError::NotARepo(format!("failed to discover git repository from '{}': {err}", path.display()))
        })?;
        Ok(Self {
            inner: repo.into_sync(),
        })
    }

    pub(crate) fn local(&self) -> gix::Repository {
        self.inner.to_thread_local()
    }

    pub(crate) fn root_path(&self) -> PathBuf {
        let repo = self.local();
        repo.workdir()
            .map(normalize_path_buf)
            .unwrap_or_else(|| normalize_path_buf(repo.git_dir()))
    }

    pub(crate) fn git_dir(&self) -> PathBuf {
        normalize_path_buf(self.local().git_dir())
    }

    pub(crate) fn common_dir(&self) -> PathBuf {
        normalize_path_buf(self.local().common_dir())
    }

    pub(crate) fn info(&self) -> Result<RepoInfo> {
        let repo = self.local();
        let is_bare = repo.is_bare();
        let workdir = repo.workdir().map(normalize_path_string);
        let git_dir = normalize_path_string(repo.git_dir());
        let path = workdir.clone().unwrap_or_else(|| git_dir.clone());

        let head = repo
            .head()
            .map_err(|err| GitError::Git(format!("failed to inspect HEAD: {err}")))?;
        let is_detached = head.is_detached();
        let is_unborn = head.is_unborn();
        let head_ref = head
            .referent_name()
            .map(|name| name.as_bstr().to_str_lossy().into_owned());
        let branch_name = head_ref
            .as_deref()
            .and_then(|r| r.strip_prefix("refs/heads/"))
            .map(str::to_owned);
        let head_commit = if is_unborn {
            None
        } else {
            head.into_peeled_id().ok().map(|id| id.to_string())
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
        let repo = self.local();
        let snap = repo.config_snapshot();
        Ok(snap.string(key).map(|v| v.to_str_lossy().into_owned()))
    }

    pub(crate) fn remotes(&self) -> Result<Vec<RemoteInfo>> {
        let repo = self.local();
        let mut names: Vec<String> = repo
            .remote_names()
            .into_iter()
            .map(|n| n.to_str_lossy().into_owned())
            .collect();
        names.sort();

        let mut out = Vec::with_capacity(names.len());
        for name in names {
            let remote = repo
                .try_find_remote(name.as_str())
                .transpose()
                .map_err(|err| GitError::Git(format!("failed to load remote '{name}': {err}")))?;
            if let Some(remote) = remote {
                let fetch_url = remote
                    .url(gix::remote::Direction::Fetch)
                    .map(|u| u.to_bstring().to_str_lossy().into_owned());
                let push_url = remote
                    .url(gix::remote::Direction::Push)
                    .map(|u| u.to_bstring().to_str_lossy().into_owned());
                out.push(RemoteInfo {
                    name,
                    fetch_url,
                    push_url,
                });
            }
        }
        Ok(out)
    }

    pub(crate) fn worktrees(&self) -> Result<Vec<WorktreeInfo>> {
        let repo = self.local();
        let main = repo
            .main_repo()
            .map_err(|err| GitError::Git(format!("failed to open main repository: {err}")))?;

        let mut out = Vec::new();
        out.push(worktree_info_from_repo(&main, "main".to_owned(), true, false, None));

        let proxies = repo
            .worktrees()
            .map_err(|err| GitError::Git(format!("failed to enumerate linked worktrees: {err}")))?;
        for proxy in proxies {
            let name = proxy
                .id()
                .map(|id| id.to_str_lossy().into_owned())
                .unwrap_or_else(|_| {
                    proxy
                        .git_dir()
                        .file_name()
                        .map(|f| f.to_string_lossy().into_owned())
                        .unwrap_or_else(|| "worktree".to_owned())
                });
            let is_locked = proxy.is_locked();
            let lock_reason = proxy
                .lock_reason()
                .map(|r| r.to_str_lossy().trim().to_owned())
                .filter(|s| !s.is_empty());
            let git_dir = normalize_path_string(proxy.git_dir());
            let base_path = proxy
                .base()
                .map(|p| normalize_path_string(&p))
                .unwrap_or_else(|_| git_dir.clone());

            match proxy.into_repo_with_possibly_inaccessible_worktree() {
                Ok(wt_repo) => {
                    let mut info = worktree_info_from_repo(&wt_repo, name, false, is_locked, lock_reason);
                    if info.path.is_empty() {
                        info.path = base_path;
                    }
                    out.push(info);
                },
                Err(_) => {
                    out.push(WorktreeInfo {
                        name,
                        path: base_path,
                        git_dir,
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
        let repo = self.local();
        let from_tree = resolve_tree_for_rev(&repo, from_rev)?;
        let to_tree = resolve_tree_for_rev(&repo, to_rev)?;
        diff_trees(&repo, Some(&from_tree), Some(&to_tree), options)
    }

    pub(crate) fn diff_working_tree(&self, options: DiffOptions) -> Result<DiffResult> {
        let repo = self.local();
        let workdir = require_workdir(&repo)?;
        let staged = options.staged.unwrap_or(false);

        if staged {
            let index = open_or_new_index(&repo)?;
            if let Some(conflict) = index.entries().iter().find(|e| e.stage_raw() != 0) {
                return Err(GitError::Conflict(format!(
                    "cannot compute staged diff with unresolved merge conflict at '{}'",
                    conflict.path(&index).to_str_lossy()
                )));
            }
            let head = repo
                .head()
                .map_err(|err| GitError::Git(format!("failed to inspect HEAD: {err}")))?;
            let head_tree_id = if head.is_unborn() {
                gix::ObjectId::empty_tree(repo.object_hash())
            } else {
                let commit = head
                    .into_peeled_object()
                    .map_err(|err| GitError::Git(format!("failed to peel HEAD: {err}")))?
                    .peel_to_commit()
                    .map_err(|err| GitError::Git(format!("HEAD does not resolve to a commit: {err}")))?;
                commit
                    .tree_id()
                    .map_err(|err| GitError::Git(format!("failed to load HEAD tree id: {err}")))?
                    .detach()
            };

            let mut files = Vec::new();
            let mut cb_err: Option<GitError> = None;
            repo.tree_index_status(
                &head_tree_id,
                &index,
                None,
                gix::status::tree_index::TrackRenames::AsConfigured,
                |change, _, _| {
                    use gix::diff::index::{Action, ChangeRef};
                    let res: Result<()> = (|| match change {
                        ChangeRef::Addition {
                            location,
                            entry_mode,
                            id,
                            ..
                        } => {
                            if index_mode_is_blob_or_symlink(entry_mode) {
                                let path = location.to_str_lossy().into_owned();
                                let new_bytes = read_blob_bytes(&repo, id.as_ref().to_owned())?;
                                files.push(diff_file_bytes_with_modes(
                                    path,
                                    None,
                                    FileChangeKind::Added,
                                    None,
                                    Some(&new_bytes),
                                    None,
                                    Some(entry_mode.bits()),
                                    options.clone(),
                                ));
                            }
                            Ok(())
                        },
                        ChangeRef::Deletion {
                            location,
                            entry_mode,
                            id,
                            ..
                        } => {
                            if index_mode_is_blob_or_symlink(entry_mode) {
                                let path = location.to_str_lossy().into_owned();
                                let old_bytes = read_blob_bytes(&repo, id.as_ref().to_owned())?;
                                files.push(diff_file_bytes_with_modes(
                                    path,
                                    None,
                                    FileChangeKind::Deleted,
                                    Some(&old_bytes),
                                    None,
                                    Some(entry_mode.bits()),
                                    None,
                                    options.clone(),
                                ));
                            }
                            Ok(())
                        },
                        ChangeRef::Modification {
                            location,
                            previous_entry_mode,
                            previous_id,
                            entry_mode,
                            id,
                            ..
                        } => {
                            let old_ok = index_mode_is_blob_or_symlink(previous_entry_mode);
                            let new_ok = index_mode_is_blob_or_symlink(entry_mode);
                            if old_ok || new_ok {
                                let path = location.to_str_lossy().into_owned();
                                let old_bytes = if old_ok {
                                    Some(read_blob_bytes(&repo, previous_id.as_ref().to_owned())?)
                                } else {
                                    None
                                };
                                let new_bytes = if new_ok {
                                    Some(read_blob_bytes(&repo, id.as_ref().to_owned())?)
                                } else {
                                    None
                                };
                                let kind = if (previous_entry_mode == gix::index::entry::Mode::SYMLINK)
                                    != (entry_mode == gix::index::entry::Mode::SYMLINK)
                                {
                                    FileChangeKind::TypeChange
                                } else {
                                    FileChangeKind::Modified
                                };
                                files.push(diff_file_bytes_with_modes(
                                    path,
                                    None,
                                    kind,
                                    old_bytes.as_deref(),
                                    new_bytes.as_deref(),
                                    Some(previous_entry_mode.bits()),
                                    Some(entry_mode.bits()),
                                    options.clone(),
                                ));
                            }
                            Ok(())
                        },
                        ChangeRef::Rewrite {
                            source_location,
                            source_entry_mode,
                            source_id,
                            entry_mode,
                            location,
                            id,
                            copy,
                            ..
                        } => {
                            if index_mode_is_blob_or_symlink(source_entry_mode)
                                && index_mode_is_blob_or_symlink(entry_mode)
                            {
                                let path = location.to_str_lossy().into_owned();
                                let old_path = Some(source_location.to_str_lossy().into_owned());
                                let old_bytes = read_blob_bytes(&repo, source_id.as_ref().to_owned())?;
                                let new_bytes = read_blob_bytes(&repo, id.as_ref().to_owned())?;
                                let status = if copy {
                                    FileChangeKind::Copied
                                } else {
                                    FileChangeKind::Renamed
                                };
                                files.push(diff_file_bytes_with_modes(
                                    path,
                                    old_path,
                                    status,
                                    Some(&old_bytes),
                                    Some(&new_bytes),
                                    Some(source_entry_mode.bits()),
                                    Some(entry_mode.bits()),
                                    options.clone(),
                                ));
                            }
                            Ok(())
                        },
                    })();
                    if let Err(err) = res {
                        cb_err = Some(err);
                        return Ok(Action::Break(()));
                    }
                    Ok(Action::Continue(()))
                },
            )
            .map_err(|err| GitError::Git(format!("failed to diff HEAD against index: {err}")))?;

            if let Some(err) = cb_err {
                return Err(err);
            }
            files.sort_by(|a, b| a.path.cmp(&b.path));
            return Ok(aggregate_file_diffs(files));
        }

        let index = open_or_new_index(&repo)?;
        let canon_workdir = std::fs::canonicalize(workdir)?;

        let mut files = Vec::new();
        for entry in index.entries() {
            if entry.stage_raw() != 0 || !index_mode_is_blob_or_symlink(entry.mode) {
                continue;
            }
            let rela_path = entry.path(&index).to_str_lossy().into_owned();
            let old_mode = entry.mode.bits();
            let old_bytes = read_blob_bytes(&repo, entry.id)?;

            match read_worktree_entry_safe(workdir, &canon_workdir, &rela_path)? {
                WorktreeRead::File { bytes, mode } => {
                    let normalized_bytes = convert_worktree_bytes_to_git(&repo, &index, &rela_path, &bytes)?;
                    #[cfg(unix)]
                    let new_mode = mode;
                    #[cfg(not(unix))]
                    let new_mode = if old_mode == 0o100755 { 0o100755 } else { mode };
                    let type_changed = old_mode == 0o120000;
                    if normalized_bytes != old_bytes || new_mode != old_mode {
                        files.push(diff_file_bytes_with_modes(
                            rela_path,
                            None,
                            if type_changed {
                                FileChangeKind::TypeChange
                            } else {
                                FileChangeKind::Modified
                            },
                            Some(&old_bytes),
                            Some(&normalized_bytes),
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

fn worktree_info_from_repo(
    repo: &gix::Repository,
    name: String,
    is_main: bool,
    is_locked: bool,
    lock_reason: Option<String>,
) -> WorktreeInfo {
    let is_bare = repo.is_bare();
    let git_dir = normalize_path_string(repo.git_dir());
    let path = repo
        .workdir()
        .map(normalize_path_string)
        .unwrap_or_else(|| git_dir.clone());
    let (head_ref, head_commit) = match repo.head() {
        Ok(head) => {
            let r = head
                .referent_name()
                .map(|n| n.as_bstr().to_str_lossy().into_owned());
            let c = if head.is_unborn() {
                None
            } else {
                head.into_peeled_id().ok().map(|id| id.to_string())
            };
            (r, c)
        },
        Err(_) => (None, None),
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

pub(crate) fn require_workdir(repo: &gix::Repository) -> Result<&Path> {
    repo.workdir().ok_or_else(|| {
        GitError::BareRepo("operation requires a working tree, but repository is bare".to_owned())
    })
}

pub(crate) fn signature_info_from_ref(sig: gix::actor::SignatureRef<'_>) -> SignatureInfo {
    let time = sig.time().unwrap_or_default();
    SignatureInfo {
        name: sig.name.to_str_lossy().into_owned(),
        email: sig.email.to_str_lossy().into_owned(),
        timestamp: time.seconds,
        offset_seconds: time.offset,
    }
}

pub(crate) fn signature_from_input(input: &SignatureInput) -> Result<gix::actor::Signature> {
    let (seconds, offset) = validate_signature_input(input)?;
    Ok(gix::actor::Signature {
        name: input.name.as_str().into(),
        email: input.email.as_str().into(),
        time: Time { seconds, offset },
    })
}

pub(crate) fn commit_to_info(commit: &gix::Commit<'_>) -> Result<CommitInfo> {
    let decoded = commit
        .decode()
        .map_err(|err| GitError::Git(format!("failed to decode commit {}: {err}", commit.id)))?;
    let author =
        signature_info_from_ref(decoded.author().map_err(|err| {
            GitError::Git(format!("failed to decode author for commit {}: {err}", commit.id))
        })?);
    let committer = signature_info_from_ref(decoded.committer().map_err(|err| {
        GitError::Git(format!("failed to decode committer for commit {}: {err}", commit.id))
    })?);
    let message = decoded.message.to_str_lossy().into_owned();
    let summary = message.lines().next().unwrap_or("").trim().to_owned();
    let parents: Vec<String> = decoded.parents().map(|p| p.to_string()).collect();
    let tree_oid = decoded.tree().to_string();
    let timestamp = committer.timestamp;

    let oid = commit.id.to_string();
    Ok(CommitInfo {
        short_oid: short_oid_str(&oid),
        oid,
        parents,
        tree_oid,
        author,
        committer,
        summary,
        message,
        timestamp,
    })
}

pub(crate) fn resolve_commit_id(repo: &gix::Repository, rev: Option<&str>) -> Result<gix::ObjectId> {
    let spec = rev.unwrap_or("HEAD").trim();
    if spec.is_empty() {
        return Err(GitError::InvalidRev("revision specification cannot be empty".to_owned()));
    }
    if spec == "HEAD" {
        let head = repo
            .head()
            .map_err(|err| GitError::Git(format!("failed to read HEAD: {err}")))?;
        if head.is_unborn() {
            return Err(GitError::UnbornHead(
                "HEAD is unborn (repository has no commits yet)".to_owned(),
            ));
        }
    }
    let id = repo
        .rev_parse_single(spec)
        .map_err(|err| GitError::InvalidRev(format!("failed to resolve revision '{spec}': {err}")))?;
    let obj = id
        .object()
        .map_err(|err| GitError::InvalidRev(format!("failed to load object for revision '{spec}': {err}")))?;
    let commit = obj.peel_to_commit().map_err(|err| {
        GitError::InvalidRev(format!("revision '{spec}' does not resolve to a commit: {err}"))
    })?;
    Ok(commit.id)
}

pub(crate) fn resolve_tree_for_rev<'repo>(
    repo: &'repo gix::Repository,
    rev: &str,
) -> Result<gix::Tree<'repo>> {
    let commit_id = resolve_commit_id(repo, Some(rev))?;
    let commit = repo
        .find_commit(commit_id)
        .map_err(|err| GitError::Git(format!("failed to load commit {commit_id}: {err}")))?;
    commit
        .tree()
        .map_err(|err| GitError::Git(format!("failed to load tree for {commit_id}: {err}")))
}

pub(crate) fn read_blob_bytes(repo: &gix::Repository, id: gix::ObjectId) -> Result<Vec<u8>> {
    let blob = repo
        .find_blob(id)
        .map_err(|err| GitError::Git(format!("failed to read blob {id}: {err}")))?;
    Ok(blob.data.clone())
}

pub(crate) fn diff_trees(
    repo: &gix::Repository,
    old_tree: Option<&gix::Tree<'_>>,
    new_tree: Option<&gix::Tree<'_>>,
    options: DiffOptions,
) -> Result<DiffResult> {
    let changes = repo
        .diff_tree_to_tree(old_tree, new_tree, None)
        .map_err(|err| GitError::Git(format!("failed to diff trees: {err}")))?;

    let mut files = Vec::new();
    for change in changes {
        match change {
            ChangeDetached::Addition {
                location,
                entry_mode,
                id,
                ..
            } => {
                if !entry_mode.is_blob_or_symlink() {
                    continue;
                }
                let path = location.to_str_lossy().into_owned();
                let new_bytes = read_blob_bytes(repo, id)?;
                files.push(diff_file_bytes_with_modes(
                    path,
                    None,
                    FileChangeKind::Added,
                    None,
                    Some(&new_bytes),
                    None,
                    Some(entry_mode.value() as u32),
                    options.clone(),
                ));
            },
            ChangeDetached::Deletion {
                location,
                entry_mode,
                id,
                ..
            } => {
                if !entry_mode.is_blob_or_symlink() {
                    continue;
                }
                let path = location.to_str_lossy().into_owned();
                let old_bytes = read_blob_bytes(repo, id)?;
                files.push(diff_file_bytes_with_modes(
                    path,
                    None,
                    FileChangeKind::Deleted,
                    Some(&old_bytes),
                    None,
                    Some(entry_mode.value() as u32),
                    None,
                    options.clone(),
                ));
            },
            ChangeDetached::Modification {
                location,
                previous_entry_mode,
                previous_id,
                entry_mode,
                id,
                ..
            } => {
                if !entry_mode.is_blob_or_symlink() && !previous_entry_mode.is_blob_or_symlink() {
                    continue;
                }
                let path = location.to_str_lossy().into_owned();
                let old_bytes = if previous_entry_mode.is_blob_or_symlink() {
                    Some(read_blob_bytes(repo, previous_id)?)
                } else {
                    None
                };
                let new_bytes = if entry_mode.is_blob_or_symlink() {
                    Some(read_blob_bytes(repo, id)?)
                } else {
                    None
                };
                let kind = if previous_entry_mode.is_link() != entry_mode.is_link() {
                    FileChangeKind::TypeChange
                } else {
                    FileChangeKind::Modified
                };
                files.push(diff_file_bytes_with_modes(
                    path,
                    None,
                    kind,
                    old_bytes.as_deref(),
                    new_bytes.as_deref(),
                    Some(previous_entry_mode.value() as u32),
                    Some(entry_mode.value() as u32),
                    options.clone(),
                ));
            },
            ChangeDetached::Rewrite {
                source_location,
                source_entry_mode,
                source_id,
                entry_mode,
                location,
                id,
                copy,
                ..
            } => {
                if !entry_mode.is_blob_or_symlink() || !source_entry_mode.is_blob_or_symlink() {
                    continue;
                }
                let path = location.to_str_lossy().into_owned();
                let old_path = Some(source_location.to_str_lossy().into_owned());
                let old_bytes = read_blob_bytes(repo, source_id)?;
                let new_bytes = read_blob_bytes(repo, id)?;
                let status = if copy {
                    FileChangeKind::Copied
                } else {
                    FileChangeKind::Renamed
                };
                files.push(diff_file_bytes_with_modes(
                    path,
                    old_path,
                    status,
                    Some(&old_bytes),
                    Some(&new_bytes),
                    Some(source_entry_mode.value() as u32),
                    Some(entry_mode.value() as u32),
                    options.clone(),
                ));
            },
        }
    }

    files.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(aggregate_file_diffs(files))
}

pub(crate) fn build_tree_from_index(
    repo: &gix::Repository,
    index: &gix::index::File,
) -> Result<gix::ObjectId> {
    let mut editor = repo
        .edit_tree(repo.empty_tree().id)
        .map_err(|err| GitError::Git(format!("failed to create tree editor: {err}")))?;

    for entry in index.entries() {
        if entry.stage_raw() != 0 {
            return Err(GitError::Conflict(format!(
                "cannot write tree with unresolved merge conflict at '{}'",
                entry.path(index).to_str_lossy()
            )));
        }
        let kind = index_mode_to_entry_kind(entry.mode);
        let path: &BStr = entry.path(index);
        editor.upsert(path, kind, entry.id).map_err(|err| {
            GitError::Git(format!("failed to insert tree entry '{}': {err}", path.to_str_lossy()))
        })?;
    }

    let id = editor
        .write()
        .map_err(|err| GitError::Git(format!("failed to write tree object: {err}")))?;
    Ok(id.detach())
}

/// Converts worktree file bytes into Git's internal representation (EOL/CRLF and encoding
/// normalization via `.gitattributes` and `core.autocrlf`/`core.eol`) strictly in memory with all
/// external filter driver commands disabled.
pub(crate) fn convert_worktree_bytes_to_git(
    repo: &gix::Repository,
    index: &gix::index::State,
    rela_path: &str,
    bytes: &[u8],
) -> Result<Vec<u8>> {
    let mut opts = gix::filter::Pipeline::options(repo)
        .map_err(|err| GitError::Git(format!("failed to read filter options: {err}")))?;
    opts.drivers.clear();
    let cmd_ctx = repo
        .command_context()
        .map_err(|err| GitError::Git(format!("failed to create filter context: {err}")))?;
    let mut cache = repo
        .attributes_only(index, gix::worktree::stack::state::attributes::Source::WorktreeThenIdMapping)
        .map_err(|err| GitError::Git(format!("failed to load gitattributes: {err}")))?
        .detach();
    let mut pipeline = gix::filter::plumbing::Pipeline::new(cmd_ctx, repo.object_hash(), opts);

    let rela = Path::new(rela_path);
    let entry = cache
        .at_path(rela, None, &repo.objects)
        .map_err(|err| GitError::Git(format!("failed to resolve gitattributes for '{rela_path}': {err}")))?;

    let mut outcome = pipeline
        .convert_to_git(
            std::io::Cursor::new(bytes),
            rela,
            &mut |_, attrs| {
                entry.matching_attributes(attrs);
            },
            &mut |buf| -> std::result::Result<Option<()>, gix::Error> {
                let Some(idx_entry) = index.entry_by_path(rela_path.as_bytes().as_bstr()) else {
                    return Ok(None);
                };
                let obj = repo.objects.try_find(&idx_entry.id, buf)?;
                Ok(obj.filter(|obj| obj.kind == gix::object::Kind::Blob).map(|_| ()))
            },
        )
        .map_err(|err| GitError::Git(format!("failed to normalize '{rela_path}' for git: {err}")))?;

    let mut out = Vec::with_capacity(bytes.len());
    outcome
        .read_to_end(&mut out)
        .map_err(|err| GitError::Io(format!("failed to read normalized content for '{rela_path}': {err}")))?;
    Ok(out)
}

pub(crate) fn open_or_new_index(repo: &gix::Repository) -> Result<gix::index::File> {
    match repo.open_index() {
        Ok(index) => Ok(index),
        Err(err) => match std::fs::symlink_metadata(repo.index_path()) {
            Err(io_err) if io_err.kind() == std::io::ErrorKind::NotFound => Ok(gix::index::File::from_state(
                gix::index::State::new(repo.object_hash()),
                repo.index_path(),
            )),
            _ => Err(GitError::Git(format!("failed to open index file: {err}"))),
        },
    }
}

fn index_mode_is_blob_or_symlink(mode: gix::index::entry::Mode) -> bool {
    mode == gix::index::entry::Mode::FILE
        || mode == gix::index::entry::Mode::FILE_EXECUTABLE
        || mode == gix::index::entry::Mode::SYMLINK
}

fn index_mode_to_entry_kind(mode: gix::index::entry::Mode) -> gix::object::tree::EntryKind {
    if mode == gix::index::entry::Mode::FILE_EXECUTABLE {
        gix::object::tree::EntryKind::BlobExecutable
    } else if mode == gix::index::entry::Mode::SYMLINK {
        gix::object::tree::EntryKind::Link
    } else if mode == gix::index::entry::Mode::COMMIT {
        gix::object::tree::EntryKind::Commit
    } else {
        gix::object::tree::EntryKind::Blob
    }
}
