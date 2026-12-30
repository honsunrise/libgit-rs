//! Tree listing, blob reading, and line-range blame attribution backed by `libgit2`.

#![forbid(unsafe_code)]

use std::collections::HashMap;
use std::path::Path;

use super::{Libgit2Repo, commit_to_info, resolve_commit_id};
use crate::common::{encode_blob_content, normalize_repo_path};
use crate::error::{GitError, Result};
use crate::types::{BlameHunk, BlobContent, CommitInfo, TreeEntryInfo, TreeEntryKind};

impl Libgit2Repo {
    pub(crate) fn list_tree(&self, rev: Option<&str>, subdir: Option<&str>) -> Result<Vec<TreeEntryInfo>> {
        let repo = self.open_repo()?;
        let commit_id = resolve_commit_id(&repo, rev)?;
        let commit = repo
            .find_commit(commit_id)
            .map_err(|err| GitError::Git(format!("failed to load commit {commit_id}: {err}")))?;
        let root_tree = commit
            .tree()
            .map_err(|err| GitError::Git(format!("failed to load tree for commit {commit_id}: {err}")))?;

        let (target_tree, prefix) = match subdir.map(str::trim).filter(|s| !s.is_empty() && *s != ".") {
            Some(dir) => {
                let norm = normalize_repo_path(dir)?;
                let entry = root_tree.get_path(Path::new(&norm)).map_err(|err| {
                    if err.code() == git2::ErrorCode::NotFound {
                        GitError::NotFound(format!("directory '{norm}' not found in tree"))
                    } else {
                        GitError::Git(format!("failed to lookup subdir '{norm}': {err}"))
                    }
                })?;
                let obj = entry
                    .to_object(&repo)
                    .map_err(|err| GitError::Git(format!("failed to load tree object '{norm}': {err}")))?;
                if obj.kind() != Some(git2::ObjectType::Tree) {
                    return Err(GitError::InvalidArgument(format!("'{norm}' is not a directory tree")));
                }
                let tree = obj
                    .into_tree()
                    .map_err(|_| GitError::InvalidArgument(format!("'{norm}' is not a directory tree")))?;
                (tree, Some(norm))
            },
            None => (root_tree, None),
        };

        let mut entries = Vec::new();
        for item in target_tree.iter() {
            let name = String::from_utf8_lossy(item.name_bytes()).into_owned();
            let path = match &prefix {
                Some(p) => format!("{p}/{name}"),
                None => name.clone(),
            };
            let mode_val = item.filemode() as u32;
            let kind = match mode_val {
                0o040000 => TreeEntryKind::Tree,
                0o100755 => TreeEntryKind::BlobExecutable,
                0o120000 => TreeEntryKind::Symlink,
                0o160000 => TreeEntryKind::Submodule,
                _ => TreeEntryKind::Blob,
            };
            entries.push(TreeEntryInfo {
                name,
                path,
                oid: item.id().to_string(),
                kind,
                mode: mode_val,
            });
        }

        entries.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(entries)
    }

    pub(crate) fn read_blob(&self, path: &str, rev: Option<&str>) -> Result<BlobContent> {
        let norm = normalize_repo_path(path)?;
        let repo = self.open_repo()?;
        let commit_id = resolve_commit_id(&repo, rev)?;
        let commit = repo
            .find_commit(commit_id)
            .map_err(|err| GitError::Git(format!("failed to load commit {commit_id}: {err}")))?;
        let tree = commit
            .tree()
            .map_err(|err| GitError::Git(format!("failed to load tree for commit {commit_id}: {err}")))?;

        let entry = tree.get_path(Path::new(&norm)).map_err(|err| {
            if err.code() == git2::ErrorCode::NotFound {
                GitError::NotFound(format!("path '{norm}' not found at revision"))
            } else {
                GitError::Git(format!("failed to lookup blob '{norm}': {err}"))
            }
        })?;
        let obj = entry
            .to_object(&repo)
            .map_err(|err| GitError::Git(format!("failed to load object at '{norm}': {err}")))?;
        if obj.kind() != Some(git2::ObjectType::Blob) {
            return Err(GitError::InvalidArgument(format!("path '{norm}' is not a blob")));
        }
        let blob = obj
            .into_blob()
            .map_err(|_| GitError::InvalidArgument(format!("path '{norm}' is not a blob")))?;

        Ok(encode_blob_content(norm, blob.id().to_string(), blob.content()))
    }

    pub(crate) fn blame(&self, path: &str, rev: Option<&str>) -> Result<Vec<BlameHunk>> {
        let norm = normalize_repo_path(path)?;
        let repo = self.open_repo()?;
        let commit_id = resolve_commit_id(&repo, rev)?;

        let commit = repo
            .find_commit(commit_id)
            .map_err(|err| GitError::Git(format!("failed to load commit {commit_id}: {err}")))?;
        let tree = commit
            .tree()
            .map_err(|err| GitError::Git(format!("failed to load tree for commit {commit_id}: {err}")))?;
        let entry = tree.get_path(Path::new(&norm)).map_err(|err| {
            if err.code() == git2::ErrorCode::NotFound {
                GitError::NotFound(format!("path '{norm}' not found at revision"))
            } else {
                GitError::Git(format!("failed to look up '{norm}': {err}"))
            }
        })?;
        let obj = entry
            .to_object(&repo)
            .map_err(|err| GitError::Git(format!("failed to load object at '{norm}': {err}")))?;
        if obj.kind() != Some(git2::ObjectType::Blob) {
            return Err(GitError::InvalidArgument(format!("path '{norm}' is not a blob")));
        }
        let blob = obj
            .into_blob()
            .map_err(|_| GitError::InvalidArgument(format!("path '{norm}' is not a blob")))?;

        let text = String::from_utf8_lossy(blob.content());
        let file_lines: Vec<String> = text
            .split_inclusive('\n')
            .map(|line| {
                line.strip_suffix("\r\n")
                    .or_else(|| line.strip_suffix('\n'))
                    .unwrap_or(line)
                    .to_owned()
            })
            .collect();

        let mut opts = git2::BlameOptions::new();
        opts.newest_commit(commit_id);
        let blame = repo
            .blame_file(Path::new(&norm), Some(&mut opts))
            .map_err(|err| GitError::Git(format!("failed to blame '{norm}': {err}")))?;

        let mut commit_cache: HashMap<git2::Oid, CommitInfo> = HashMap::new();
        let mut hunks = Vec::with_capacity(blame.len());

        for hunk in blame.iter() {
            let blamed_oid = hunk.final_commit_id();
            let info = if let Some(cached) = commit_cache.get(&blamed_oid) {
                cached.clone()
            } else {
                let c = repo.find_commit(blamed_oid).map_err(|err| {
                    GitError::Git(format!("failed to load blamed commit {blamed_oid}: {err}"))
                })?;
                let parsed = commit_to_info(&c);
                commit_cache.insert(blamed_oid, parsed.clone());
                parsed
            };

            let start_1 = hunk.final_start_line();
            let count = hunk.lines_in_hunk();
            let start_idx = start_1.saturating_sub(1);
            let end_idx = start_idx.saturating_add(count).min(file_lines.len());
            let lines = if start_idx < end_idx {
                file_lines[start_idx..end_idx].to_vec()
            } else {
                Vec::new()
            };

            hunks.push(BlameHunk {
                start_line: start_1 as u32,
                line_count: count as u32,
                orig_start_line: hunk.orig_start_line() as u32,
                commit_oid: info.oid,
                short_oid: info.short_oid,
                author_name: info.author.name,
                author_email: info.author.email,
                timestamp: info.author.timestamp,
                summary: info.summary,
                lines,
            });
        }

        Ok(hunks)
    }
}
