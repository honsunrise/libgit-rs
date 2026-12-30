//! Pure-Rust Git write operations backed by `gix`: staging, unstaging, and committing.

#![forbid(unsafe_code)]

use std::path::Path;

use gix::bstr::ByteSlice;
use gix::date::parse::TimeBuf;
use gix::index::entry::{Flags, Mode, Stat};

use super::{
    GixRepo, build_tree_from_index, convert_worktree_bytes_to_git, open_or_new_index, require_workdir,
    signature_from_input,
};
use crate::common::{
    collect_dir_files, is_executable, normalize_repo_path, short_oid_str, verify_parent_inside_workdir,
};
use crate::error::{GitError, Result};
use crate::types::{CommitResult, SignatureInput};

impl GixRepo {
    pub(crate) fn stage_paths(&self, paths: &[String]) -> Result<Vec<String>> {
        if paths.is_empty() {
            return Err(GitError::InvalidArgument("paths list cannot be empty".to_owned()));
        }

        let repo = self.local();
        let workdir = require_workdir(&repo)?;
        let canon_workdir = std::fs::canonicalize(workdir)?;

        let mut index = open_or_new_index(&repo)?;
        let mut staged_paths = Vec::new();

        for raw in paths {
            let norm = normalize_repo_path(raw)?;
            let full = workdir.join(&norm);

            match std::fs::symlink_metadata(&full) {
                Ok(meta) => {
                    if meta.is_dir() {
                        let mut dir_files = Vec::new();
                        collect_dir_files(&full, &norm, &canon_workdir, &mut dir_files)?;

                        let mut excludes = repo
                            .excludes(
                                &index,
                                None,
                                gix::worktree::stack::state::ignore::Source::WorktreeThenIdMappingIfNotSkipped,
                            )
                            .map_err(|err| GitError::Git(format!("failed to load ignore rules: {err}")))?;

                        let mut to_stage = Vec::new();
                        for rela in dir_files {
                            let is_tracked = index.entry_index_by_path(rela.as_bytes().as_bstr()).is_ok();
                            if !is_tracked {
                                let excluded = excludes
                                    .at_path(&rela, None)
                                    .map(|platform| platform.is_excluded())
                                    .unwrap_or(false);
                                if excluded {
                                    continue;
                                }
                            }
                            to_stage.push(rela);
                        }

                        // Collect tracked entries under `norm/` that were deleted from the working tree.
                        let dir_prefix = format!("{norm}/");
                        let mut deleted_tracked = Vec::new();
                        for entry in index.entries() {
                            let entry_path = entry.path(&index).to_str_lossy();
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
                            stage_single_file(&repo, workdir, &canon_workdir, &mut index, &rela)?;
                            staged_paths.push(rela);
                        }
                        for deleted in deleted_tracked {
                            let target_bstr = deleted.as_bytes().as_bstr();
                            index.remove_entries(|_, entry_path, _| entry_path == target_bstr);
                            staged_paths.push(deleted);
                        }
                    } else {
                        stage_single_file(&repo, workdir, &canon_workdir, &mut index, &norm)?;
                        staged_paths.push(norm);
                    }
                },
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                    let target_bstr = norm.as_bytes().as_bstr();
                    let mut removed = false;
                    index.remove_entries(|_, entry_path, _| {
                        if entry_path == target_bstr {
                            removed = true;
                            true
                        } else {
                            false
                        }
                    });
                    if !removed {
                        return Err(GitError::NotFound(format!(
                            "path '{norm}' does not exist in working tree or index"
                        )));
                    }
                    staged_paths.push(norm);
                },
                Err(err) => return Err(GitError::from(err)),
            }
        }

        persist_index(&mut index)?;
        staged_paths.sort();
        staged_paths.dedup();
        Ok(staged_paths)
    }

    pub(crate) fn unstage_paths(&self, paths: &[String]) -> Result<Vec<String>> {
        if paths.is_empty() {
            return Err(GitError::InvalidArgument("paths list cannot be empty".to_owned()));
        }

        let repo = self.local();
        let _workdir = require_workdir(&repo)?;

        let head_tree = repo.head_commit().ok().and_then(|c| c.tree().ok());
        let mut index = open_or_new_index(&repo)?;
        let mut unstaged = Vec::new();

        for raw in paths {
            let norm = normalize_repo_path(raw)?;
            let target_bstr = norm.as_bytes().as_bstr();
            index.remove_entries(|_, entry_path, _| entry_path == target_bstr);

            if let Some(ref tree) = head_tree {
                let components: Vec<&str> = norm.split('/').collect();
                if let Some(entry) = tree
                    .lookup_entry(components)
                    .map_err(|err| GitError::Git(format!("failed to lookup '{norm}' in HEAD: {err}")))?
                    && (entry.mode().is_blob_or_symlink() || entry.mode().is_commit())
                {
                    let mode = tree_mode_to_index_mode(entry.mode());
                    index.dangerously_push_entry(
                        Stat::default(),
                        entry.object_id(),
                        Flags::empty(),
                        mode,
                        target_bstr,
                    );
                }
            }
            unstaged.push(norm);
        }

        persist_index(&mut index)?;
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

        let repo = self.local();
        let _workdir = require_workdir(&repo)?;

        if repo.git_dir().join("MERGE_HEAD").exists() {
            return Err(GitError::Conflict(
                "cannot create a normal commit while a merge is in progress (MERGE_HEAD exists)".to_owned(),
            ));
        }

        let index = open_or_new_index(&repo)?;
        let tree_id = build_tree_from_index(&repo, &index)?;

        let head = repo
            .head()
            .map_err(|err| GitError::Git(format!("failed to inspect HEAD: {err}")))?;
        let target_ref = head
            .referent_name()
            .map(|n| n.as_bstr().to_str_lossy().into_owned())
            .unwrap_or_else(|| "HEAD".to_owned());

        let parents: Vec<gix::ObjectId> = if head.is_unborn() {
            Vec::new()
        } else {
            let parent_id = head
                .into_peeled_id()
                .map_err(|err| GitError::Git(format!("failed to peel HEAD commit: {err}")))?
                .detach();
            vec![parent_id]
        };

        let author_sig = resolve_signature(&repo, author, true)?;
        let committer_sig = match committer {
            Some(sig) => signature_from_input(&sig)?,
            None => resolve_signature(&repo, None, false).unwrap_or_else(|_| author_sig.clone()),
        };

        let mut author_time_buf = TimeBuf::default();
        let mut committer_time_buf = TimeBuf::default();
        let author_ref = author_sig.to_ref(&mut author_time_buf);
        let committer_ref = committer_sig.to_ref(&mut committer_time_buf);

        let commit_id = repo
            .commit_as(committer_ref, author_ref, "HEAD", message, tree_id, parents.iter().copied())
            .map_err(|err| GitError::Git(format!("failed to write commit: {err}")))?
            .detach();

        let oid = commit_id.to_string();
        Ok(CommitResult {
            short_oid: short_oid_str(&oid),
            oid,
            tree_oid: tree_id.to_string(),
            parents: parents.iter().map(ToString::to_string).collect(),
            reference: target_ref,
        })
    }
}

fn persist_index(index: &mut gix::index::File) -> Result<()> {
    index.remove_tree();
    index.sort_entries();
    index
        .write(gix::index::write::Options::default(), Default::default())
        .map_err(|err| GitError::Git(format!("failed to write index file: {err}")))?;
    Ok(())
}

fn stage_single_file(
    repo: &gix::Repository,
    workdir: &Path,
    canon_workdir: &Path,
    index: &mut gix::index::File,
    rela_path: &str,
) -> Result<()> {
    let full = workdir.join(rela_path);
    verify_parent_inside_workdir(&full, canon_workdir, rela_path)?;
    let meta = std::fs::symlink_metadata(&full)?;

    let (bytes, mode) = if meta.file_type().is_symlink() {
        let target = std::fs::read_link(&full)?;
        (target.to_string_lossy().as_bytes().to_vec(), Mode::SYMLINK)
    } else if meta.is_file() {
        let canon_file = std::fs::canonicalize(&full)?;
        if !canon_file.starts_with(canon_workdir) {
            return Err(GitError::InvalidArgument(format!(
                "path '{rela_path}' resolves outside repository working tree"
            )));
        }
        let raw_bytes = std::fs::read(&canon_file)?;
        let normalized_bytes = convert_worktree_bytes_to_git(repo, index, rela_path, &raw_bytes)?;
        let mode = if is_executable(&meta) {
            Mode::FILE_EXECUTABLE
        } else {
            Mode::FILE
        };
        (normalized_bytes, mode)
    } else {
        return Err(GitError::InvalidArgument(format!(
            "path '{rela_path}' is not a regular file or symlink"
        )));
    };

    let blob_id = repo
        .write_blob(&bytes)
        .map_err(|err| GitError::Git(format!("failed to write blob for '{rela_path}': {err}")))?
        .detach();

    let stat = gix::index::fs::Metadata::from_path_no_follow(&full)
        .ok()
        .and_then(|fs_meta| Stat::from_fs(&fs_meta).ok())
        .unwrap_or_default();

    let target_bytes = rela_path.as_bytes();
    let target_bstr = target_bytes.as_bstr();
    index.remove_entries(|_, entry_path, _| is_exact_or_df_conflict(entry_path.as_ref(), target_bytes));
    index.dangerously_push_entry(stat, blob_id, Flags::empty(), mode, target_bstr);
    Ok(())
}

fn is_exact_or_df_conflict(entry_path: &[u8], target: &[u8]) -> bool {
    if entry_path == target {
        return true;
    }
    if entry_path.len() > target.len() && entry_path.starts_with(target) && entry_path[target.len()] == b'/' {
        return true;
    }
    if target.len() > entry_path.len() && target.starts_with(entry_path) && target[entry_path.len()] == b'/' {
        return true;
    }
    false
}

fn tree_mode_to_index_mode(mode: gix::object::tree::EntryMode) -> Mode {
    match mode.kind() {
        gix::object::tree::EntryKind::BlobExecutable => Mode::FILE_EXECUTABLE,
        gix::object::tree::EntryKind::Link => Mode::SYMLINK,
        gix::object::tree::EntryKind::Commit => Mode::COMMIT,
        _ => Mode::FILE,
    }
}

fn resolve_signature(
    repo: &gix::Repository,
    explicit: Option<SignatureInput>,
    is_author: bool,
) -> Result<gix::actor::Signature> {
    if let Some(sig) = explicit {
        return signature_from_input(&sig);
    }
    let from_repo = if is_author {
        repo.author().and_then(std::result::Result::ok)
    } else {
        repo.committer().and_then(std::result::Result::ok)
    };
    if let Some(sig) = from_repo {
        return Ok(sig.into());
    }
    let snap = repo.config_snapshot();
    if let (Some(name), Some(email)) = (snap.string("user.name"), snap.string("user.email")) {
        return Ok(gix::actor::Signature {
            name,
            email,
            time: gix::date::Time::now_local_or_utc(),
        });
    }
    Err(GitError::InvalidArgument(
        "commit author/committer identity is required (pass author/committer or configure user.name and user.email)"
            .to_owned(),
    ))
}
