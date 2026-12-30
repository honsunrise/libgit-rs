//! Commit graph (DAG) traversal and single-commit inspection backed by `libgit2`.

#![forbid(unsafe_code)]

use std::path::Path;

use super::{Libgit2Repo, commit_to_info, diff_trees, resolve_commit_id};
use crate::common::normalize_repo_path;
use crate::error::{GitError, Result};
use crate::types::{CommitDetail, CommitInfo, DiffOptions, FileDiffSummary, LogOptions};

impl Libgit2Repo {
    pub(crate) fn log(&self, options: LogOptions) -> Result<Vec<CommitInfo>> {
        let repo = self.open_repo()?;
        let start_id = match resolve_commit_id(&repo, options.rev.as_deref()) {
            Ok(id) => id,
            Err(GitError::UnbornHead(_)) if options.rev.is_none() => return Ok(Vec::new()),
            Err(err) => return Err(err),
        };

        let path_filter = match options.path.as_deref() {
            Some(p) if !p.trim().is_empty() => Some(normalize_repo_path(p)?),
            _ => None,
        };

        let limit = options.limit.unwrap_or(100) as usize;
        let skip = options.skip.unwrap_or(0) as usize;
        if limit == 0 {
            return Ok(Vec::new());
        }

        let mut revwalk = repo
            .revwalk()
            .map_err(|err| GitError::Git(format!("failed to create revwalk: {err}")))?;
        revwalk
            .set_sorting(git2::Sort::TOPOLOGICAL | git2::Sort::TIME)
            .map_err(|err| GitError::Git(format!("failed to configure revwalk sorting: {err}")))?;
        revwalk
            .push(start_id)
            .map_err(|err| GitError::Git(format!("failed to push start commit {start_id}: {err}")))?;

        let mut results = Vec::new();
        let mut matched = 0usize;

        for oid in revwalk {
            let oid = oid.map_err(|err| GitError::Git(format!("commit walk error: {err}")))?;
            let commit = repo
                .find_commit(oid)
                .map_err(|err| GitError::Git(format!("failed to load commit {oid}: {err}")))?;

            if let Some(ref target_path) = path_filter
                && !commit_touches_path(&commit, target_path)?
            {
                continue;
            }

            if matched < skip {
                matched += 1;
                continue;
            }

            results.push(commit_to_info(&commit));
            if results.len() >= limit {
                break;
            }
        }

        Ok(results)
    }

    pub(crate) fn show_commit(&self, rev: &str) -> Result<CommitDetail> {
        let repo = self.open_repo()?;
        let commit_id = resolve_commit_id(&repo, Some(rev))?;
        let commit = repo
            .find_commit(commit_id)
            .map_err(|err| GitError::Git(format!("failed to load commit {commit_id}: {err}")))?;

        let commit_info = commit_to_info(&commit);
        let new_tree = commit
            .tree()
            .map_err(|err| GitError::Git(format!("failed to load tree for commit {commit_id}: {err}")))?;

        let parent_tree = match commit.parent(0) {
            Ok(parent_commit) => Some(parent_commit.tree().map_err(|err| {
                GitError::Git(format!("failed to load parent tree {}: {err}", parent_commit.id()))
            })?),
            Err(_) => None,
        };

        let diff = diff_trees(&repo, parent_tree.as_ref(), Some(&new_tree), DiffOptions::default())?;
        let files = diff
            .files
            .into_iter()
            .map(|f| FileDiffSummary {
                path: f.path,
                old_path: f.old_path,
                status: f.status,
                is_binary: f.is_binary,
                additions: f.additions,
                deletions: f.deletions,
            })
            .collect();

        Ok(CommitDetail {
            commit: commit_info,
            files,
            total_additions: diff.total_additions,
            total_deletions: diff.total_deletions,
        })
    }
}

fn commit_touches_path(commit: &git2::Commit<'_>, path: &str) -> Result<bool> {
    let cur_tree = commit
        .tree()
        .map_err(|err| GitError::Git(format!("failed to load tree for commit {}: {err}", commit.id())))?;
    let cur_entry = cur_tree
        .get_path(Path::new(path))
        .ok()
        .map(|e| (e.id(), e.filemode()));

    let Ok(parent_commit) = commit.parent(0) else {
        return Ok(cur_entry.is_some());
    };
    let parent_tree = parent_commit
        .tree()
        .map_err(|err| GitError::Git(format!("failed to load parent tree {}: {err}", parent_commit.id())))?;
    let parent_entry = parent_tree
        .get_path(Path::new(path))
        .ok()
        .map(|e| (e.id(), e.filemode()));

    Ok(cur_entry != parent_entry)
}
