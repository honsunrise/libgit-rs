//! Working tree and index status inspection backed by `libgit2`.

#![forbid(unsafe_code)]

use super::{Libgit2Repo, require_workdir};
use crate::error::{GitError, Result};
use crate::types::{FileChangeKind, StatusEntry, StatusOptions, StatusSummary};

impl Libgit2Repo {
    pub(crate) fn status(&self, options: StatusOptions) -> Result<StatusSummary> {
        let repo = self.open_repo()?;
        let _workdir = require_workdir(&repo)?;

        let include_untracked = options.include_untracked.unwrap_or(true);
        let include_ignored = options.include_ignored.unwrap_or(false);

        let mut opts = git2::StatusOptions::new();
        opts.show(git2::StatusShow::IndexAndWorkdir)
            .include_untracked(include_untracked)
            .recurse_untracked_dirs(include_untracked)
            .include_ignored(include_ignored && include_untracked)
            .recurse_ignored_dirs(include_ignored && include_untracked)
            .renames_head_to_index(true)
            .renames_index_to_workdir(true);

        let statuses = repo
            .statuses(Some(&mut opts))
            .map_err(|err| GitError::Git(format!("failed to run repository status: {err}")))?;

        let mut staged = Vec::new();
        let mut unstaged = Vec::new();
        let mut untracked = Vec::new();

        for entry in statuses.iter() {
            let st = entry.status();
            let path = String::from_utf8_lossy(entry.path_bytes()).into_owned();
            if path.is_empty() {
                continue;
            }

            if st.intersects(
                git2::Status::INDEX_NEW
                    | git2::Status::INDEX_MODIFIED
                    | git2::Status::INDEX_DELETED
                    | git2::Status::INDEX_RENAMED
                    | git2::Status::INDEX_TYPECHANGE,
            ) {
                let (kind, old_path) = if st.contains(git2::Status::INDEX_RENAMED) {
                    let old = entry
                        .head_to_index()
                        .and_then(|d| d.old_file().path().map(|p| p.to_string_lossy().into_owned()));
                    (FileChangeKind::Renamed, old)
                } else if st.contains(git2::Status::INDEX_NEW) {
                    (FileChangeKind::Added, None)
                } else if st.contains(git2::Status::INDEX_DELETED) {
                    (FileChangeKind::Deleted, None)
                } else if st.contains(git2::Status::INDEX_TYPECHANGE) {
                    (FileChangeKind::TypeChange, None)
                } else {
                    (FileChangeKind::Modified, None)
                };

                let entry_path = entry
                    .head_to_index()
                    .and_then(|d| d.new_file().path().map(|p| p.to_string_lossy().into_owned()))
                    .unwrap_or_else(|| path.clone());
                staged.push(StatusEntry {
                    path: entry_path,
                    old_path,
                    kind,
                });
            }

            if st.contains(git2::Status::CONFLICTED) {
                unstaged.push(StatusEntry {
                    path: path.clone(),
                    old_path: None,
                    kind: FileChangeKind::Conflicted,
                });
            } else if st.intersects(
                git2::Status::WT_MODIFIED
                    | git2::Status::WT_DELETED
                    | git2::Status::WT_TYPECHANGE
                    | git2::Status::WT_RENAMED,
            ) {
                let delta = entry.index_to_workdir();
                let (kind, old_path) = if st.contains(git2::Status::WT_RENAMED) {
                    let old = delta
                        .as_ref()
                        .and_then(|d| d.old_file().path().map(|p| p.to_string_lossy().into_owned()));
                    (FileChangeKind::Renamed, old)
                } else if st.contains(git2::Status::WT_DELETED) {
                    (FileChangeKind::Deleted, None)
                } else if st.contains(git2::Status::WT_TYPECHANGE) {
                    (FileChangeKind::TypeChange, None)
                } else {
                    (FileChangeKind::Modified, None)
                };
                let wt_path = delta
                    .as_ref()
                    .and_then(|d| {
                        if kind == FileChangeKind::Deleted {
                            d.old_file().path().or_else(|| d.new_file().path())
                        } else {
                            d.new_file().path().or_else(|| d.old_file().path())
                        }
                    })
                    .map(|p| p.to_string_lossy().into_owned())
                    .unwrap_or_else(|| path.clone());
                unstaged.push(StatusEntry {
                    path: wt_path,
                    old_path,
                    kind,
                });
            }

            if (st.contains(git2::Status::WT_NEW) && include_untracked)
                || (st.contains(git2::Status::IGNORED) && include_ignored && include_untracked)
            {
                untracked.push(path);
            }
        }

        staged.sort_by(|a, b| a.path.cmp(&b.path));
        unstaged.sort_by(|a, b| a.path.cmp(&b.path));
        untracked.sort();
        untracked.dedup();

        let staged_count = staged.len() as u32;
        let unstaged_count = unstaged.len() as u32;
        let untracked_count = untracked.len() as u32;
        let is_clean = staged_count == 0 && unstaged_count == 0 && untracked_count == 0;

        Ok(StatusSummary {
            staged,
            unstaged,
            untracked,
            staged_count,
            unstaged_count,
            untracked_count,
            is_clean,
        })
    }
}
