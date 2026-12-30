//! Branches and tags inspection, creation, and deletion backed by `gix`.

#![forbid(unsafe_code)]

use gix::bstr::ByteSlice;
use gix::date::parse::TimeBuf;
use gix::refs::FullName;
use gix::refs::transaction::PreviousValue;

use super::{GixRepo, resolve_commit_id, signature_from_input, signature_info_from_ref};
use crate::common::{validate_branch_short_name, validate_tag_short_name};
use crate::error::{GitError, Result};
use crate::types::{BranchInfo, BranchKind, SignatureInput, TagInfo};

impl GixRepo {
    pub(crate) fn branches(&self) -> Result<Vec<BranchInfo>> {
        let repo = self.local();
        let current_ref = repo
            .head_name()
            .ok()
            .flatten()
            .map(|n| n.as_bstr().to_str_lossy().into_owned());

        let platform = repo
            .references()
            .map_err(|err| GitError::Git(format!("failed to open reference platform: {err}")))?;

        let mut branches = Vec::new();

        for reference in platform
            .local_branches()
            .map_err(|err| GitError::Git(format!("failed to list local branches: {err}")))?
        {
            let mut reference =
                reference.map_err(|err| GitError::Git(format!("failed to read local branch ref: {err}")))?;
            let full_name = reference.name().as_bstr().to_str_lossy().into_owned();
            let name = full_name
                .strip_prefix("refs/heads/")
                .unwrap_or(&full_name)
                .to_owned();
            let target_oid = reference
                .peel_to_id()
                .map_err(|err| GitError::Git(format!("failed to peel branch '{name}': {err}")))?
                .to_string();
            let is_current = current_ref.as_deref() == Some(full_name.as_str());
            branches.push(BranchInfo {
                name,
                full_name,
                kind: BranchKind::Local,
                is_current,
                target_oid,
            });
        }

        for reference in platform
            .remote_branches()
            .map_err(|err| GitError::Git(format!("failed to list remote branches: {err}")))?
        {
            let mut reference =
                reference.map_err(|err| GitError::Git(format!("failed to read remote branch ref: {err}")))?;
            let full_name = reference.name().as_bstr().to_str_lossy().into_owned();
            let name = full_name
                .strip_prefix("refs/remotes/")
                .unwrap_or(&full_name)
                .to_owned();
            let Ok(peeled) = reference.peel_to_id() else {
                continue;
            };
            branches.push(BranchInfo {
                name,
                full_name,
                kind: BranchKind::Remote,
                is_current: false,
                target_oid: peeled.to_string(),
            });
        }

        branches.sort_by(|a, b| a.full_name.cmp(&b.full_name));
        Ok(branches)
    }

    pub(crate) fn create_branch(&self, name: &str, target: Option<&str>) -> Result<BranchInfo> {
        let short = validate_branch_short_name(name)?;
        let repo = self.local();
        let target_id = resolve_commit_id(&repo, target)?;
        let full_name_str = format!("refs/heads/{short}");
        let full_name = FullName::try_from(full_name_str.as_str())
            .map_err(|err| GitError::InvalidArgument(format!("invalid branch name '{short}': {err}")))?;

        if repo
            .try_find_reference(full_name.as_ref())
            .ok()
            .flatten()
            .is_some()
        {
            return Err(GitError::Conflict(format!("branch '{short}' already exists")));
        }

        let log_msg = format!("branch: Created from {}", target.unwrap_or("HEAD"));
        let fallback_sig = gix::actor::Signature {
            name: "libgit-rs".into(),
            email: "libgit-rs@localhost".into(),
            time: gix::date::Time::now_local_or_utc(),
        };
        let mut time_buf = TimeBuf::default();
        let committer = repo
            .committer()
            .and_then(std::result::Result::ok)
            .unwrap_or_else(|| fallback_sig.to_ref(&mut time_buf));
        let edit = gix::refs::transaction::RefEdit::update(
            full_name,
            target_id,
            PreviousValue::MustNotExist,
            log_msg,
        );
        repo.edit_references_as(Some(edit), Some(committer))
            .map_err(|err| {
                let msg = err.to_string();
                if msg.contains("exist") || msg.contains("conflict") || msg.contains("must not exist") {
                    GitError::Conflict(format!("branch '{short}' already exists: {msg}"))
                } else {
                    GitError::Git(format!("failed to create branch '{short}': {msg}"))
                }
            })?;

        let current_ref = repo
            .head_name()
            .ok()
            .flatten()
            .map(|n| n.as_bstr().to_str_lossy().into_owned());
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
        let mut repo = self.local();
        let full_name_str = format!("refs/heads/{short}");
        let full_name = FullName::try_from(full_name_str.as_str())
            .map_err(|err| GitError::InvalidArgument(format!("invalid branch name '{short}': {err}")))?;

        if repo
            .try_find_reference(full_name.as_ref())
            .ok()
            .flatten()
            .is_none()
        {
            return Err(GitError::NotFound(format!("local branch '{short}' does not exist")));
        }

        let deleted = repo.delete_local_branches([full_name]).map_err(|err| {
            let msg = err.to_string();
            if msg.contains("checked out") {
                GitError::Conflict(format!("cannot delete checked-out branch '{short}': {msg}"))
            } else {
                GitError::Git(format!("failed to delete branch '{short}': {msg}"))
            }
        })?;

        if deleted.is_empty() {
            return Err(GitError::NotFound(format!("local branch '{short}' does not exist")));
        }
        Ok(())
    }

    pub(crate) fn tags(&self) -> Result<Vec<TagInfo>> {
        let repo = self.local();
        let platform = repo
            .references()
            .map_err(|err| GitError::Git(format!("failed to open reference platform: {err}")))?;

        let mut tags = Vec::new();
        for reference in platform
            .tags()
            .map_err(|err| GitError::Git(format!("failed to list tags: {err}")))?
        {
            let mut reference =
                reference.map_err(|err| GitError::Git(format!("failed to read tag ref: {err}")))?;
            let full_name = reference.name().as_bstr().to_str_lossy().into_owned();
            let name = full_name
                .strip_prefix("refs/tags/")
                .unwrap_or(&full_name)
                .to_owned();

            let direct_id = reference
                .follow_to_object()
                .map_err(|err| GitError::Git(format!("failed to resolve tag '{name}': {err}")))?
                .detach();
            let obj = repo
                .find_object(direct_id)
                .map_err(|err| GitError::Git(format!("failed to load tag object for '{name}': {err}")))?;

            if obj.kind == gix::object::Kind::Tag {
                let tag_obj = obj.into_tag();
                let decoded = tag_obj.decode().map_err(|err| {
                    GitError::Git(format!("failed to decode annotated tag '{name}': {err}"))
                })?;
                let tagger = decoded.tagger().ok().flatten().map(signature_info_from_ref);
                let message = Some(decoded.message.to_str_lossy().into_owned());
                let peeled = reference
                    .peel_to_id()
                    .map(|id| id.to_string())
                    .unwrap_or_else(|_| decoded.target().to_string());
                tags.push(TagInfo {
                    name,
                    full_name,
                    target_oid: peeled,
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
        let repo = self.local();
        let target_id = resolve_commit_id(&repo, target)?;
        let full_name_str = format!("refs/tags/{short}");

        if repo
            .try_find_reference(full_name_str.as_str())
            .ok()
            .flatten()
            .is_some()
        {
            return Err(GitError::Conflict(format!("tag '{short}' already exists")));
        }

        if let Some(msg) = message {
            let owned_sig = match tagger {
                Some(sig) => signature_from_input(&sig)?,
                None => match repo.committer().and_then(std::result::Result::ok) {
                    Some(sig) => sig.into(),
                    None => gix::actor::Signature {
                        name: "libgit-rs".into(),
                        email: "libgit-rs@localhost".into(),
                        time: gix::date::Time::now_local_or_utc(),
                    },
                },
            };
            let mut time_buf = TimeBuf::default();
            let sig_ref = owned_sig.to_ref(&mut time_buf);
            let mut tag_ref = repo
                .tag(
                    short.as_str(),
                    target_id,
                    gix::object::Kind::Commit,
                    Some(sig_ref),
                    msg,
                    PreviousValue::MustNotExist,
                )
                .map_err(|err| GitError::Git(format!("failed to create annotated tag '{short}': {err}")))?;
            let tag_oid = tag_ref
                .follow_to_object()
                .map_err(|err| GitError::Git(format!("failed to read created tag '{short}': {err}")))?
                .detach()
                .to_string();
            return Ok(TagInfo {
                name: short,
                full_name: full_name_str,
                target_oid: target_id.to_string(),
                is_annotated: true,
                tag_oid: Some(tag_oid),
                tagger: Some(signature_info_from_ref(sig_ref)),
                message: Some(msg.to_owned()),
            });
        }

        repo.tag_reference(short.as_str(), target_id, PreviousValue::MustNotExist)
            .map_err(|err| GitError::Git(format!("failed to create lightweight tag '{short}': {err}")))?;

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
