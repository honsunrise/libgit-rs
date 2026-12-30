//! Git write operations backed by `libgit2`: staging, unstaging, and committing.

#![forbid(unsafe_code)]

use std::path::Path;

use super::{Libgit2Repo, is_head_unborn, read_symbolic_head_target, require_workdir, signature_from_input};
use crate::common::{collect_dir_files, normalize_repo_path, short_oid_str, verify_parent_inside_workdir};
use crate::error::{GitError, Result};
use crate::types::{CommitResult, SignatureInput};

impl Libgit2Repo {
    pub(crate) fn stage_paths(&self, paths: &[String]) -> Result<Vec<String>> {
        if paths.is_empty() {
            return Err(GitError::InvalidArgument("paths list cannot be empty".to_owned()));
        }

        let repo = self.open_repo()?;
        let workdir = require_workdir(&repo)?;
        let canon_workdir = std::fs::canonicalize(workdir)?;

        let mut index = repo
            .index()
            .map_err(|err| GitError::Git(format!("failed to open index: {err}")))?;
        let mut staged_paths = Vec::new();

        for raw in paths {
            let norm = normalize_repo_path(raw)?;
            let full = workdir.join(&norm);

            match std::fs::symlink_metadata(&full) {
                Ok(meta) => {
                    if meta.is_dir() {
                        let mut dir_files = Vec::new();
                        collect_dir_files(&full, &norm, &canon_workdir, &mut dir_files)?;

                        let mut to_stage = Vec::new();
                        for rela in dir_files {
                            let is_tracked = index_has_any_stage(&index, &rela);
                            if !is_tracked && repo.status_should_ignore(Path::new(&rela)).unwrap_or(false) {
                                continue;
                            }
                            to_stage.push(rela);
                        }

                        // Collect tracked entries under `norm/` deleted from working tree.
                        let dir_prefix = format!("{norm}/");
                        let mut deleted_tracked = Vec::new();
                        for entry in index.iter() {
                            let entry_path = String::from_utf8_lossy(&entry.path);
                            if entry_path.starts_with(&dir_prefix) {
                                let disk_path = workdir.join(entry_path.as_ref());
                                if matches!(
                                    std::fs::symlink_metadata(&disk_path),
                                    Err(err) if err.kind() == std::io::ErrorKind::NotFound
                                ) {
                                    deleted_tracked.push(entry_path.into_owned());
                                }
                            }
                        }
                        deleted_tracked.sort();
                        deleted_tracked.dedup();

                        if to_stage.is_empty() && deleted_tracked.is_empty() {
                            return Err(GitError::NotFound(format!("no stageable files found in '{norm}'")));
                        }

                        for rela in to_stage {
                            stage_single_file(workdir, &canon_workdir, &mut index, &rela)?;
                            staged_paths.push(rela);
                        }
                        for deleted in deleted_tracked {
                            index.remove_path(Path::new(&deleted)).map_err(|err| {
                                GitError::Git(format!("failed to remove '{deleted}' from index: {err}"))
                            })?;
                            staged_paths.push(deleted);
                        }
                    } else {
                        stage_single_file(workdir, &canon_workdir, &mut index, &norm)?;
                        staged_paths.push(norm);
                    }
                },
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                    if !index_has_any_stage(&index, &norm) {
                        return Err(GitError::NotFound(format!(
                            "path '{norm}' does not exist in working tree or index"
                        )));
                    }
                    index.remove_path(Path::new(&norm)).map_err(|err| {
                        GitError::Git(format!("failed to remove '{norm}' from index: {err}"))
                    })?;
                    staged_paths.push(norm);
                },
                Err(err) => return Err(GitError::from(err)),
            }
        }

        index
            .write()
            .map_err(|err| GitError::Git(format!("failed to write index file: {err}")))?;
        staged_paths.sort();
        staged_paths.dedup();
        Ok(staged_paths)
    }

    pub(crate) fn unstage_paths(&self, paths: &[String]) -> Result<Vec<String>> {
        if paths.is_empty() {
            return Err(GitError::InvalidArgument("paths list cannot be empty".to_owned()));
        }

        let repo = self.open_repo()?;
        let _workdir = require_workdir(&repo)?;

        let head_tree = repo.head().ok().and_then(|h| h.peel_to_tree().ok());
        let mut index = repo
            .index()
            .map_err(|err| GitError::Git(format!("failed to open index: {err}")))?;
        let mut unstaged = Vec::new();

        for raw in paths {
            let norm = normalize_repo_path(raw)?;
            let _ = index.remove_path(Path::new(&norm));

            if let Some(ref tree) = head_tree
                && let Ok(entry) = tree.get_path(Path::new(&norm))
            {
                let mode = entry.filemode() as u32;
                if matches!(mode, 0o100644 | 0o100755 | 0o120000 | 0o160000) {
                    let blob_size = if mode == 0o160000 {
                        0
                    } else {
                        repo.find_blob(entry.id()).map(|b| b.size() as u32).unwrap_or(0)
                    };
                    let idx_entry = git2::IndexEntry {
                        ctime: git2::IndexTime::new(0, 0),
                        mtime: git2::IndexTime::new(0, 0),
                        dev: 0,
                        ino: 0,
                        mode,
                        uid: 0,
                        gid: 0,
                        file_size: blob_size,
                        id: entry.id(),
                        flags: 0,
                        flags_extended: 0,
                        path: norm.as_bytes().to_vec(),
                    };
                    index.add(&idx_entry).map_err(|err| {
                        GitError::Git(format!("failed to restore '{norm}' from HEAD into index: {err}"))
                    })?;
                }
            }
            unstaged.push(norm);
        }

        index
            .write()
            .map_err(|err| GitError::Git(format!("failed to write index file: {err}")))?;
        unstaged.sort();
        unstaged.dedup();
        Ok(unstaged)
    }

    pub(crate) fn commit(
        &self,
        message: &str,
        author: Option<SignatureInput>,
        committer: Option<SignatureInput>,
    ) -> Result<CommitResult> {
        if message.trim().is_empty() {
            return Err(GitError::InvalidArgument("commit message cannot be empty".to_owned()));
        }

        let repo = self.open_repo()?;
        let _workdir = require_workdir(&repo)?;

        if repo.path().join("MERGE_HEAD").exists() || repo.state() == git2::RepositoryState::Merge {
            return Err(GitError::Conflict(
                "cannot create a normal commit while a merge is in progress (MERGE_HEAD exists)".to_owned(),
            ));
        }

        let mut index = repo
            .index()
            .map_err(|err| GitError::Git(format!("failed to open index: {err}")))?;
        if index.has_conflicts() {
            return Err(GitError::Conflict(
                "cannot write tree with unresolved merge conflicts in index".to_owned(),
            ));
        }

        let tree_id = index
            .write_tree()
            .map_err(|err| GitError::Git(format!("failed to write tree object: {err}")))?;
        let tree = repo
            .find_tree(tree_id)
            .map_err(|err| GitError::Git(format!("failed to load tree {tree_id}: {err}")))?;

        let target_ref = read_symbolic_head_target(&repo).unwrap_or_else(|| "HEAD".to_owned());
        let parent_commits: Vec<git2::Commit<'_>> = if is_head_unborn(&repo) {
            Vec::new()
        } else {
            let head = repo
                .head()
                .map_err(|err| GitError::Git(format!("failed to inspect HEAD: {err}")))?;
            let parent = head
                .peel_to_commit()
                .map_err(|err| GitError::Git(format!("failed to peel HEAD commit: {err}")))?;
            vec![parent]
        };

        let author_sig = resolve_signature(&repo, author)?;
        let committer_sig = match committer {
            Some(sig) => signature_from_input(&sig)?,
            None => repo.signature().unwrap_or_else(|_| author_sig.clone()),
        };

        let parent_refs: Vec<&git2::Commit<'_>> = parent_commits.iter().collect();
        let commit_id = repo
            .commit(Some("HEAD"), &author_sig, &committer_sig, message, &tree, &parent_refs)
            .map_err(|err| GitError::Git(format!("failed to write commit: {err}")))?;

        let oid = commit_id.to_string();
        Ok(CommitResult {
            short_oid: short_oid_str(&oid),
            oid,
            tree_oid: tree_id.to_string(),
            parents: parent_commits.iter().map(|p| p.id().to_string()).collect(),
            reference: target_ref,
        })
    }
}

fn index_has_any_stage(index: &git2::Index, rela_path: &str) -> bool {
    let path = Path::new(rela_path);
    (0..=3).any(|stage| index.get_path(path, stage).is_some())
}

fn stage_single_file(
    workdir: &Path,
    canon_workdir: &Path,
    index: &mut git2::Index,
    rela_path: &str,
) -> Result<()> {
    let full = workdir.join(rela_path);
    verify_parent_inside_workdir(&full, canon_workdir, rela_path)?;
    let meta = std::fs::symlink_metadata(&full)?;
    if !meta.file_type().is_symlink() {
        if !meta.is_file() {
            return Err(GitError::InvalidArgument(format!(
                "path '{rela_path}' is not a regular file or symlink"
            )));
        }
        let canon_file = std::fs::canonicalize(&full)?;
        if !canon_file.starts_with(canon_workdir) {
            return Err(GitError::InvalidArgument(format!(
                "path '{rela_path}' resolves outside repository working tree"
            )));
        }
    }
    let target_bytes = rela_path.as_bytes();
    let mut df_conflicts = Vec::new();
    for entry in index.iter() {
        let ep = entry.path.as_slice();
        let is_descendant =
            ep.len() > target_bytes.len() && ep.starts_with(target_bytes) && ep[target_bytes.len()] == b'/';
        let is_ancestor =
            target_bytes.len() > ep.len() && target_bytes.starts_with(ep) && target_bytes[ep.len()] == b'/';
        if is_descendant || is_ancestor {
            df_conflicts.push(String::from_utf8_lossy(ep).into_owned());
        }
    }
    for conflict_path in df_conflicts {
        let _ = index.remove_path(Path::new(&conflict_path));
    }
    index
        .add_path(Path::new(rela_path))
        .map_err(|err| GitError::Git(format!("failed to stage '{rela_path}': {err}")))
}

fn resolve_signature(
    repo: &git2::Repository,
    explicit: Option<SignatureInput>,
) -> Result<git2::Signature<'static>> {
    if let Some(sig) = explicit {
        return signature_from_input(&sig);
    }
    repo.signature().map_err(|_| {
        GitError::InvalidArgument(
            "commit author/committer identity is required (pass author/committer or configure user.name and user.email)"
                .to_owned(),
        )
    })
}
