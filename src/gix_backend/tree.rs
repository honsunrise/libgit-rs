//! Tree listing, blob reading, and line-range blame attribution backed by `gix`.

#![forbid(unsafe_code)]

use std::collections::HashMap;

use gix::bstr::ByteSlice;

use super::{GixRepo, commit_to_info, resolve_commit_id};
use crate::common::{encode_blob_content, normalize_repo_path};
use crate::error::{GitError, Result};
use crate::types::{BlameHunk, BlobContent, CommitInfo, TreeEntryInfo, TreeEntryKind};

impl GixRepo {
    pub(crate) fn list_tree(&self, rev: Option<&str>, subdir: Option<&str>) -> Result<Vec<TreeEntryInfo>> {
        let repo = self.local();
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
                let components: Vec<&str> = norm.split('/').collect();
                let entry = root_tree
                    .lookup_entry(components)
                    .map_err(|err| GitError::Git(format!("failed to lookup subdir '{norm}': {err}")))?
                    .ok_or_else(|| GitError::NotFound(format!("directory '{norm}' not found in tree")))?;
                let obj = entry
                    .object()
                    .map_err(|err| GitError::Git(format!("failed to load tree object '{norm}': {err}")))?;
                if obj.kind != gix::object::Kind::Tree {
                    return Err(GitError::InvalidArgument(format!("'{norm}' is not a directory tree")));
                }
                (obj.into_tree(), Some(norm))
            },
            None => (root_tree, None),
        };

        let mut entries = Vec::new();
        for item in target_tree.iter() {
            let item = item.map_err(|err| GitError::Git(format!("failed to decode tree entry: {err}")))?;
            let name = item.filename().to_str_lossy().into_owned();
            let path = match &prefix {
                Some(p) => format!("{p}/{name}"),
                None => name.clone(),
            };
            let mode_val = item.mode().value() as u32;
            let kind = match item.mode().kind() {
                gix::object::tree::EntryKind::Tree => TreeEntryKind::Tree,
                gix::object::tree::EntryKind::Blob => TreeEntryKind::Blob,
                gix::object::tree::EntryKind::BlobExecutable => TreeEntryKind::BlobExecutable,
                gix::object::tree::EntryKind::Link => TreeEntryKind::Symlink,
                gix::object::tree::EntryKind::Commit => TreeEntryKind::Submodule,
            };
            entries.push(TreeEntryInfo {
                name,
                path,
                oid: item.object_id().to_string(),
                kind,
                mode: mode_val,
            });
        }

        entries.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(entries)
    }

    pub(crate) fn read_blob(&self, path: &str, rev: Option<&str>) -> Result<BlobContent> {
        let norm = normalize_repo_path(path)?;
        let repo = self.local();
        let commit_id = resolve_commit_id(&repo, rev)?;
        let commit = repo
            .find_commit(commit_id)
            .map_err(|err| GitError::Git(format!("failed to load commit {commit_id}: {err}")))?;
        let tree = commit
            .tree()
            .map_err(|err| GitError::Git(format!("failed to load tree for commit {commit_id}: {err}")))?;

        let components: Vec<&str> = norm.split('/').collect();
        let entry = tree
            .lookup_entry(components)
            .map_err(|err| GitError::Git(format!("failed to lookup blob '{norm}': {err}")))?
            .ok_or_else(|| GitError::NotFound(format!("path '{norm}' not found at revision")))?;
        let obj = entry
            .object()
            .map_err(|err| GitError::Git(format!("failed to load object at '{norm}': {err}")))?;
        if obj.kind != gix::object::Kind::Blob {
            return Err(GitError::InvalidArgument(format!("path '{norm}' is not a blob")));
        }

        let blob = obj.into_blob();
        Ok(encode_blob_content(norm, blob.id.to_string(), &blob.data))
    }

    pub(crate) fn blame(&self, path: &str, rev: Option<&str>) -> Result<Vec<BlameHunk>> {
        let norm = normalize_repo_path(path)?;
        let repo = self.local();
        let commit_id = resolve_commit_id(&repo, rev)?;

        let commit = repo
            .find_commit(commit_id)
            .map_err(|err| GitError::Git(format!("failed to load commit {commit_id}: {err}")))?;
        let tree = commit
            .tree()
            .map_err(|err| GitError::Git(format!("failed to load tree for commit {commit_id}: {err}")))?;
        let components: Vec<&str> = norm.split('/').collect();
        let entry = tree
            .lookup_entry(components)
            .map_err(|err| GitError::Git(format!("failed to look up '{norm}': {err}")))?
            .ok_or_else(|| GitError::NotFound(format!("path '{norm}' not found at revision")))?;
        let obj = entry
            .object()
            .map_err(|err| GitError::Git(format!("failed to load object at '{norm}': {err}")))?;
        if obj.kind != gix::object::Kind::Blob {
            return Err(GitError::InvalidArgument(format!("path '{norm}' is not a blob")));
        }

        let outcome = repo
            .blame_file(norm.as_str().into(), commit_id, gix::repository::blame_file::Options::default())
            .map_err(|err| GitError::Git(format!("failed to blame '{norm}': {err}")))?;

        let mut commit_cache: HashMap<gix::ObjectId, CommitInfo> = HashMap::new();
        let mut hunks = Vec::with_capacity(outcome.entries.len());

        for (entry, raw_lines) in outcome.entries_with_lines() {
            let info = if let Some(cached) = commit_cache.get(&entry.commit_id) {
                cached.clone()
            } else {
                let c = repo.find_commit(entry.commit_id).map_err(|err| {
                    GitError::Git(format!("failed to load blamed commit {}: {err}", entry.commit_id))
                })?;
                let parsed = commit_to_info(&c)?;
                commit_cache.insert(entry.commit_id, parsed.clone());
                parsed
            };

            let lines: Vec<String> = raw_lines
                .into_iter()
                .map(|line| {
                    let s = line.to_str_lossy();
                    s.strip_suffix("\r\n")
                        .or_else(|| s.strip_suffix('\n'))
                        .unwrap_or(&s)
                        .to_owned()
                })
                .collect();

            hunks.push(BlameHunk {
                start_line: entry.start_in_blamed_file + 1,
                line_count: entry.len.get(),
                orig_start_line: entry.start_in_source_file + 1,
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
