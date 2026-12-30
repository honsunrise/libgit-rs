//! Working tree and index status inspection backed by `gix::status`.

#![forbid(unsafe_code)]

use gix::bstr::ByteSlice;
use gix::status::{Item, UntrackedFiles, index_worktree};

use super::{GixRepo, require_workdir};
use crate::error::{GitError, Result};
use crate::types::{FileChangeKind, StatusEntry, StatusOptions, StatusSummary};

impl GixRepo {
    pub(crate) fn status(&self, options: StatusOptions) -> Result<StatusSummary> {
        let repo = self.local();
        let _workdir = require_workdir(&repo)?;

        let include_untracked = options.include_untracked.unwrap_or(true);
        let include_ignored = options.include_ignored.unwrap_or(false);

        let mut platform = repo
            .status(gix::progress::Discard)
            .map_err(|err| GitError::Git(format!("failed to initialize status platform: {err}")))?;

        platform = if include_untracked {
            platform.untracked_files(UntrackedFiles::Files)
        } else {
            platform.untracked_files(UntrackedFiles::None)
        };

        if include_ignored && include_untracked {
            platform = platform
                .dirwalk_options(|opts| opts.emit_ignored(Some(gix::dir::walk::EmissionMode::Matching)));
        }

        let iter = platform
            .into_iter(Vec::new())
            .map_err(|err| GitError::Git(format!("failed to run repository status: {err}")))?;

        let mut staged = Vec::new();
        let mut unstaged = Vec::new();
        let mut untracked = Vec::new();

        for item in iter {
            let item = item.map_err(|err| GitError::Git(format!("status iteration failed: {err}")))?;
            match item {
                Item::TreeIndex(change) => {
                    use gix::diff::index::Change;
                    let entry = match change {
                        Change::Addition { location, .. } => StatusEntry {
                            path: location.to_str_lossy().into_owned(),
                            old_path: None,
                            kind: FileChangeKind::Added,
                        },
                        Change::Deletion { location, .. } => StatusEntry {
                            path: location.to_str_lossy().into_owned(),
                            old_path: None,
                            kind: FileChangeKind::Deleted,
                        },
                        Change::Modification {
                            location,
                            previous_entry_mode,
                            entry_mode,
                            ..
                        } => StatusEntry {
                            path: location.to_str_lossy().into_owned(),
                            old_path: None,
                            kind: if (previous_entry_mode == gix::index::entry::Mode::SYMLINK)
                                != (entry_mode == gix::index::entry::Mode::SYMLINK)
                            {
                                FileChangeKind::TypeChange
                            } else {
                                FileChangeKind::Modified
                            },
                        },
                        Change::Rewrite {
                            source_location,
                            location,
                            copy,
                            ..
                        } => StatusEntry {
                            path: location.to_str_lossy().into_owned(),
                            old_path: Some(source_location.to_str_lossy().into_owned()),
                            kind: if copy {
                                FileChangeKind::Copied
                            } else {
                                FileChangeKind::Renamed
                            },
                        },
                    };
                    staged.push(entry);
                },
                Item::IndexWorktree(change) => match change {
                    index_worktree::Item::DirectoryContents { entry, .. } => {
                        let path = entry.rela_path.to_str_lossy().into_owned();
                        if !path.is_empty() {
                            untracked.push(path);
                        }
                    },
                    index_worktree::Item::Modification {
                        rela_path, status, ..
                    } => {
                        use gix::status::plumbing::index_as_worktree::EntryStatus;
                        let path = rela_path.to_str_lossy().into_owned();
                        let kind = match status {
                            EntryStatus::Conflict { .. } => FileChangeKind::Conflicted,
                            EntryStatus::Change(c) => {
                                use gix::status::plumbing::index_as_worktree::Change;
                                match c {
                                    Change::Removed => FileChangeKind::Deleted,
                                    Change::Type { .. } => FileChangeKind::TypeChange,
                                    Change::Modification { .. } | Change::SubmoduleModification(_) => {
                                        FileChangeKind::Modified
                                    },
                                }
                            },
                            EntryStatus::IntentToAdd => FileChangeKind::Added,
                            EntryStatus::NeedsUpdate(_) => continue,
                        };
                        unstaged.push(StatusEntry {
                            path,
                            old_path: None,
                            kind,
                        });
                    },
                    index_worktree::Item::Rewrite {
                        source,
                        dirwalk_entry,
                        copy,
                        ..
                    } => {
                        let path = dirwalk_entry.rela_path.to_str_lossy().into_owned();
                        let old_path = Some(source.rela_path().to_str_lossy().into_owned());
                        unstaged.push(StatusEntry {
                            path,
                            old_path,
                            kind: if copy {
                                FileChangeKind::Copied
                            } else {
                                FileChangeKind::Renamed
                            },
                        });
                    },
                },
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
