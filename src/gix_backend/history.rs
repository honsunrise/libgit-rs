//! Commit graph (DAG) traversal and single-commit inspection backed by `gix`.

#![forbid(unsafe_code)]

use super::{GixRepo, commit_to_info, diff_trees, resolve_commit_id};
use crate::common::normalize_repo_path;
use crate::error::{GitError, Result};
use crate::types::{CommitDetail, CommitInfo, DiffOptions, FileDiffSummary, LogOptions};

impl GixRepo {
    pub(crate) fn log(&self, options: LogOptions) -> Result<Vec<CommitInfo>> {
        let repo = self.local();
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

        let walk = repo
            .rev_walk([start_id])
            .sorting(gix::revision::walk::Sorting::ByCommitTime(
                gix::revision::walk::CommitTimeOrder::NewestFirst,
            ))
            .all()
            .map_err(|err| GitError::Git(format!("failed to start commit walk: {err}")))?;

        let mut results = Vec::new();
        let mut matched = 0usize;

        for info in walk {
            let info = info.map_err(|err| GitError::Git(format!("commit walk error: {err}")))?;
            let commit = info
                .object()
                .map_err(|err| GitError::Git(format!("failed to load commit {}: {err}", info.id)))?;

            if let Some(ref target_path) = path_filter
                && !commit_touches_path(&repo, &commit, target_path)?
            {
                continue;
            }

            if matched < skip {
                matched += 1;
                continue;
            }

            results.push(commit_to_info(&commit)?);
            if results.len() >= limit {
                break;
            }
        }

        Ok(results)
    }

    pub(crate) fn show_commit(&self, rev: &str) -> Result<CommitDetail> {
        let repo = self.local();
        let commit_id = resolve_commit_id(&repo, Some(rev))?;
        let commit = repo
            .find_commit(commit_id)
            .map_err(|err| GitError::Git(format!("failed to load commit {commit_id}: {err}")))?;

        let commit_info = commit_to_info(&commit)?;
        let new_tree = commit
            .tree()
            .map_err(|err| GitError::Git(format!("failed to load tree for commit {commit_id}: {err}")))?;

        let parent_tree =
            match commit.parent_ids().next() {
                Some(parent_id) => {
                    let parent_commit = repo.find_commit(parent_id).map_err(|err| {
                        GitError::Git(format!("failed to load parent commit {parent_id}: {err}"))
                    })?;
                    Some(parent_commit.tree().map_err(|err| {
                        GitError::Git(format!("failed to load parent tree {parent_id}: {err}"))
                    })?)
                },
                None => None,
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

fn commit_touches_path(repo: &gix::Repository, commit: &gix::Commit<'_>, path: &str) -> Result<bool> {
    let cur_tree = commit
        .tree()
        .map_err(|err| GitError::Git(format!("failed to load tree for commit {}: {err}", commit.id)))?;
    let cur_entry = lookup_tree_entry_id(&cur_tree, path)?;

    let parent_id = commit.parent_ids().next();
    let Some(parent_id) = parent_id else {
        return Ok(cur_entry.is_some());
    };

    let parent_commit = repo
        .find_commit(parent_id)
        .map_err(|err| GitError::Git(format!("failed to load parent commit {parent_id}: {err}")))?;
    let parent_tree = parent_commit
        .tree()
        .map_err(|err| GitError::Git(format!("failed to load parent tree {parent_id}: {err}")))?;
    let parent_entry = lookup_tree_entry_id(&parent_tree, path)?;

    Ok(cur_entry != parent_entry)
}

fn lookup_tree_entry_id(tree: &gix::Tree<'_>, path: &str) -> Result<Option<(gix::ObjectId, u32)>> {
    let components: Vec<&str> = path.split('/').collect();
    let entry = tree
        .lookup_entry(components)
        .map_err(|err| GitError::Git(format!("failed to look up '{path}' in tree: {err}")))?;
    Ok(entry.map(|e| (e.object_id(), e.mode().value() as u32)))
}
