//! Branches and tags inspection, creation, and deletion backed by `libgit2`.

#![forbid(unsafe_code)]

use super::{
    Libgit2Repo, read_symbolic_head_target, resolve_commit_id, signature_from_input, signature_to_info,
};
use crate::common::{current_unix_seconds, validate_branch_short_name, validate_tag_short_name};
use crate::error::{GitError, Result};
use crate::types::{BranchInfo, BranchKind, SignatureInput, TagInfo};

impl Libgit2Repo {
    pub(crate) fn branches(&self) -> Result<Vec<BranchInfo>> {
        let repo = self.open_repo()?;
        let current_ref = read_symbolic_head_target(&repo);

        let iter = repo
            .branches(None)
            .map_err(|err| GitError::Git(format!("failed to list branches: {err}")))?;

        let mut branches = Vec::new();
        for item in iter {
            let (branch, btype) =
                item.map_err(|err| GitError::Git(format!("failed to read branch ref: {err}")))?;
            let reference = branch.get();
            let full_name = String::from_utf8_lossy(reference.name_bytes()).into_owned();
            let (kind, name) = match btype {
                git2::BranchType::Local => (
                    BranchKind::Local,
                    full_name
                        .strip_prefix("refs/heads/")
                        .unwrap_or(&full_name)
                        .to_owned(),
                ),
                git2::BranchType::Remote => (
                    BranchKind::Remote,
                    full_name
                        .strip_prefix("refs/remotes/")
                        .unwrap_or(&full_name)
                        .to_owned(),
                ),
            };
            let Ok(peeled) = reference.peel(git2::ObjectType::Any) else {
                continue;
            };
            let is_current = kind == BranchKind::Local && current_ref.as_deref() == Some(full_name.as_str());
            branches.push(BranchInfo {
                name,
                full_name,
                kind,
                is_current,
                target_oid: peeled.id().to_string(),
            });
        }

        branches.sort_by(|a, b| a.full_name.cmp(&b.full_name));
        Ok(branches)
    }

    pub(crate) fn create_branch(&self, name: &str, target: Option<&str>) -> Result<BranchInfo> {
        let short = validate_branch_short_name(name)?;
        let repo = self.open_repo()?;
        let target_id = resolve_commit_id(&repo, target)?;
        let full_name_str = format!("refs/heads/{short}");

        if repo.find_reference(&full_name_str).is_ok() {
            return Err(GitError::Conflict(format!("branch '{short}' already exists")));
        }

        let target_commit = repo
            .find_commit(target_id)
            .map_err(|err| GitError::Git(format!("failed to load commit {target_id}: {err}")))?;
        repo.branch(&short, &target_commit, false).map_err(|err| {
            if err.code() == git2::ErrorCode::Exists {
                GitError::Conflict(format!("branch '{short}' already exists: {err}"))
            } else {
                GitError::Git(format!("failed to create branch '{short}': {err}"))
            }
        })?;

        let current_ref = read_symbolic_head_target(&repo);
        Ok(BranchInfo {
            name: short,
            is_current: current_ref.as_deref() == Some(full_name_str.as_str()),
            full_name: full_name_str,
            kind: BranchKind::Local,
            target_oid: target_id.to_string(),
        })
    }

    pub(crate) fn delete_branch(&self, name: &str) -> Result<()> {
        let short = validate_branch_short_name(name)?;
        let repo = self.open_repo()?;
        let mut branch = match repo.find_branch(&short, git2::BranchType::Local) {
            Ok(b) => b,
            Err(err) if err.code() == git2::ErrorCode::NotFound => {
                return Err(GitError::NotFound(format!("local branch '{short}' does not exist")));
            },
            Err(err) => {
                return Err(GitError::Git(format!("failed to look up branch '{short}': {err}")));
            },
        };

        if branch.is_head() {
            return Err(GitError::Conflict(format!("cannot delete checked-out branch '{short}'")));
        }

        let full_name_str = format!("refs/heads/{short}");
        if let Ok(wts) = self.worktrees()
            && wts
                .iter()
                .any(|w| w.head_ref.as_deref() == Some(full_name_str.as_str()))
        {
            return Err(GitError::Conflict(format!(
                "cannot delete branch '{short}' checked out in a linked worktree"
            )));
        }

        branch.delete().map_err(|err| {
            let msg = err.to_string();
            if msg.contains("HEAD") || msg.contains("checked out") {
                GitError::Conflict(format!("cannot delete checked-out branch '{short}': {msg}"))
            } else {
                GitError::Git(format!("failed to delete branch '{short}': {msg}"))
            }
        })
    }

    pub(crate) fn tags(&self) -> Result<Vec<TagInfo>> {
        let repo = self.open_repo()?;
        let refs = repo
            .references_glob("refs/tags/*")
            .map_err(|err| GitError::Git(format!("failed to list tags: {err}")))?;

        let mut tags = Vec::new();
        for reference in refs {
            let reference =
                reference.map_err(|err| GitError::Git(format!("failed to read tag ref: {err}")))?;
            let full_name = String::from_utf8_lossy(reference.name_bytes()).into_owned();
            let name = full_name
                .strip_prefix("refs/tags/")
                .unwrap_or(&full_name)
                .to_owned();

            let resolved = reference
                .resolve()
                .map_err(|err| GitError::Git(format!("failed to resolve tag '{name}': {err}")))?;
            let Some(direct_id) = resolved.target() else {
                continue;
            };
            let obj = repo
                .find_object(direct_id, None)
                .map_err(|err| GitError::Git(format!("failed to load tag object for '{name}': {err}")))?;

            if obj.kind() == Some(git2::ObjectType::Tag) {
                let tag = obj.peel_to_tag().map_err(|err| {
                    GitError::Git(format!("failed to decode annotated tag '{name}': {err}"))
                })?;
                let tagger = tag.tagger().map(|sig| signature_to_info(&sig));
                let message = tag
                    .message_bytes()
                    .map(|b| String::from_utf8_lossy(b).into_owned());
                let peeled_oid = peel_tag_target_oid(&tag)?;
                tags.push(TagInfo {
                    name,
                    full_name,
                    target_oid: peeled_oid.to_string(),
                    is_annotated: true,
                    tag_oid: Some(direct_id.to_string()),
                    tagger,
                    message,
                });
            } else {
                tags.push(TagInfo {
                    name,
                    full_name,
                    target_oid: direct_id.to_string(),
                    is_annotated: false,
                    tag_oid: None,
                    tagger: None,
                    message: None,
                });
            }
        }

        tags.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(tags)
    }

    pub(crate) fn create_tag(
        &self,
        name: &str,
        target: Option<&str>,
        message: Option<&str>,
        tagger: Option<SignatureInput>,
    ) -> Result<TagInfo> {
        let short = validate_tag_short_name(name)?;
        let repo = self.open_repo()?;
        let target_id = resolve_commit_id(&repo, target)?;
        let full_name_str = format!("refs/tags/{short}");

        if repo.find_reference(&full_name_str).is_ok() {
            return Err(GitError::Conflict(format!("tag '{short}' already exists")));
        }

        let target_obj = repo
            .find_object(target_id, Some(git2::ObjectType::Commit))
            .map_err(|err| GitError::Git(format!("failed to load commit {target_id}: {err}")))?;

        if let Some(msg) = message {
            let sig = match tagger {
                Some(input) => signature_from_input(&input)?,
                None => match repo.signature() {
                    Ok(sig) => sig,
                    Err(_) => {
                        let time = git2::Time::new(current_unix_seconds(), 0);
                        git2::Signature::new("libgit-rs", "libgit-rs@localhost", &time).map_err(|err| {
                            GitError::Git(format!("failed to construct default tagger signature: {err}"))
                        })?
                    },
                },
            };

            let tag_oid = repo.tag(&short, &target_obj, &sig, msg, false).map_err(|err| {
                if err.code() == git2::ErrorCode::Exists {
                    GitError::Conflict(format!("tag '{short}' already exists: {err}"))
                } else {
                    GitError::Git(format!("failed to create annotated tag '{short}': {err}"))
                }
            })?;

            return Ok(TagInfo {
                name: short,
                full_name: full_name_str,
                target_oid: target_id.to_string(),
                is_annotated: true,
                tag_oid: Some(tag_oid.to_string()),
                tagger: Some(signature_to_info(&sig)),
                message: Some(msg.to_owned()),
            });
        }

        repo.tag_lightweight(&short, &target_obj, false).map_err(|err| {
            if err.code() == git2::ErrorCode::Exists {
                GitError::Conflict(format!("tag '{short}' already exists: {err}"))
            } else {
                GitError::Git(format!("failed to create lightweight tag '{short}': {err}"))
            }
        })?;

        Ok(TagInfo {
            name: short,
            full_name: full_name_str,
            target_oid: target_id.to_string(),
            is_annotated: false,
            tag_oid: None,
            tagger: None,
            message: None,
        })
    }
}

fn peel_tag_target_oid(tag: &git2::Tag<'_>) -> Result<git2::Oid> {
    let mut current = tag
        .target()
        .map_err(|err| GitError::Git(format!("failed to read tag target: {err}")))?;
    while current.kind() == Some(git2::ObjectType::Tag) {
        let nested = current
            .into_tag()
            .map_err(|_| GitError::Git("expected nested tag object".to_owned()))?;
        current = nested
            .target()
            .map_err(|err| GitError::Git(format!("failed to peel nested tag target: {err}")))?;
    }
    Ok(current.id())
}
