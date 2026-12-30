//! Backend-agnostic helpers shared across `gix` and `libgit2` implementations.

#![forbid(unsafe_code)]
#![cfg_attr(not(any(feature = "gix", feature = "libgit2")), allow(dead_code))]

use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;

use crate::diff::is_binary_bytes;
use crate::error::{GitError, Result};
use crate::types::{BlobContent, DiffResult, FileDiff, RemoteInfo, SignatureInput};

const MAX_TIMEZONE_OFFSET_SECONDS: i32 = 23 * 3600 + 59 * 60;

pub(crate) fn normalize_path_buf(path: &Path) -> PathBuf {
    #[cfg(unix)]
    if let Ok(canon) = std::fs::canonicalize(path) {
        return canon;
    }
    path.components().collect()
}

pub(crate) fn normalize_path_string(path: &Path) -> String {
    normalize_path_buf(path).to_string_lossy().into_owned()
}

pub(crate) fn short_oid_str(hex: &str) -> String {
    hex.chars().take(7).collect()
}

pub(crate) fn current_unix_seconds() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

pub(crate) fn validate_signature_input(input: &SignatureInput) -> Result<(i64, i32)> {
    if input.name.trim().is_empty() {
        return Err(GitError::InvalidArgument("signature name cannot be empty".to_owned()));
    }
    if input.email.trim().is_empty() {
        return Err(GitError::InvalidArgument("signature email cannot be empty".to_owned()));
    }
    if input
        .name
        .bytes()
        .any(|b| matches!(b, b'\0' | b'\n' | b'\r' | b'<' | b'>'))
    {
        return Err(GitError::InvalidArgument(
            "signature name contains disallowed control or angle-bracket characters".to_owned(),
        ));
    }
    if input
        .email
        .bytes()
        .any(|b| matches!(b, b'\0' | b'\n' | b'\r' | b'<' | b'>'))
    {
        return Err(GitError::InvalidArgument(
            "signature email contains disallowed control or angle-bracket characters".to_owned(),
        ));
    }
    let seconds = input.timestamp.unwrap_or_else(current_unix_seconds);
    let offset_seconds = input.offset_seconds.unwrap_or(0);
    if !(-MAX_TIMEZONE_OFFSET_SECONDS..=MAX_TIMEZONE_OFFSET_SECONDS).contains(&offset_seconds) {
        return Err(GitError::InvalidArgument(format!(
            "signature timezone offset {offset_seconds} is out of valid range (-{MAX_TIMEZONE_OFFSET_SECONDS}..={MAX_TIMEZONE_OFFSET_SECONDS})"
        )));
    }
    Ok((seconds, offset_seconds))
}

pub(crate) fn normalize_repo_path(raw: &str) -> Result<String> {
    if raw.is_empty() || raw.contains('\0') {
        return Err(GitError::InvalidArgument(format!("invalid repository path: '{raw}'")));
    }

    #[cfg(windows)]
    let normalized = raw.replace('\\', "/");
    #[cfg(not(windows))]
    let normalized = raw.to_owned();

    let mut stripped = normalized.as_str();
    while let Some(rest) = stripped.strip_prefix("./") {
        stripped = rest;
    }
    stripped = stripped.trim_end_matches('/');

    if stripped.is_empty()
        || stripped.starts_with('/')
        || Path::new(stripped).is_absolute()
        || has_windows_drive_prefix(stripped)
    {
        return Err(GitError::InvalidArgument(format!("repository path must be relative: '{raw}'")));
    }

    for component in stripped.split('/') {
        if component.is_empty() || component == "." || component == ".." {
            return Err(GitError::InvalidArgument(format!(
                "repository path contains disallowed component: '{raw}'"
            )));
        }
        if component.eq_ignore_ascii_case(".git") {
            return Err(GitError::InvalidArgument(format!(
                "repository path cannot target .git internals: '{raw}'"
            )));
        }
    }

    Ok(stripped.to_owned())
}

fn has_windows_drive_prefix(path: &str) -> bool {
    let bytes = path.as_bytes();
    bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':'
}

pub(crate) fn validate_branch_short_name(name: &str) -> Result<String> {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return Err(GitError::InvalidArgument("branch name cannot be empty".to_owned()));
    }
    let short = trimmed.strip_prefix("refs/heads/").unwrap_or(trimmed);
    validate_ref_suffix(short, "branch", name)?;
    Ok(short.to_owned())
}

pub(crate) fn validate_tag_short_name(name: &str) -> Result<String> {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return Err(GitError::InvalidArgument("tag name cannot be empty".to_owned()));
    }
    let short = trimmed.strip_prefix("refs/tags/").unwrap_or(trimmed);
    validate_ref_suffix(short, "tag", name)?;
    Ok(short.to_owned())
}

fn validate_ref_suffix(short: &str, kind: &str, original: &str) -> Result<()> {
    if short.is_empty()
        || short == "@"
        || short.starts_with('/')
        || short.ends_with('/')
        || short.ends_with('.')
        || short.contains("//")
        || short.contains("..")
        || short.contains("@{")
    {
        return Err(GitError::InvalidArgument(format!("invalid {kind} name '{original}'")));
    }
    for byte in short.bytes() {
        if byte < 0x20
            || byte == 0x7f
            || matches!(byte, b' ' | b'~' | b'^' | b':' | b'?' | b'*' | b'[' | b'\\')
        {
            return Err(GitError::InvalidArgument(format!("invalid {kind} name '{original}'")));
        }
    }
    for component in short.split('/') {
        if component.is_empty()
            || component.starts_with('.')
            || component.ends_with('.')
            || component.ends_with(".lock")
        {
            return Err(GitError::InvalidArgument(format!("invalid {kind} name '{original}'")));
        }
    }
    Ok(())
}

pub(crate) fn encode_blob_content(path: String, oid: String, data: &[u8]) -> BlobContent {
    let size = data.len() as u64;
    if !is_binary_bytes(data)
        && let Ok(text) = std::str::from_utf8(data)
    {
        return BlobContent {
            path,
            oid,
            size,
            is_binary: false,
            encoding: "utf8".to_owned(),
            content: text.to_owned(),
        };
    }

    BlobContent {
        path,
        oid,
        size,
        is_binary: true,
        encoding: "base64".to_owned(),
        content: BASE64_STANDARD.encode(data),
    }
}

pub(crate) fn aggregate_file_diffs(files: Vec<FileDiff>) -> DiffResult {
    let mut total_additions = 0u32;
    let mut total_deletions = 0u32;
    let mut patch = String::new();

    for file in &files {
        total_additions = total_additions.saturating_add(file.additions);
        total_deletions = total_deletions.saturating_add(file.deletions);
        patch.push_str(&file.patch);
    }

    DiffResult {
        total_files: files.len() as u32,
        total_additions,
        total_deletions,
        files,
        patch,
    }
}

pub(crate) fn verify_parent_inside_workdir(
    full_path: &Path,
    canon_workdir: &Path,
    rela_path: &str,
) -> Result<()> {
    let Some(parent) = full_path.parent() else {
        return Err(GitError::InvalidArgument(format!(
            "path '{rela_path}' resolves outside repository working tree"
        )));
    };
    let canon_parent = std::fs::canonicalize(parent)?;
    if !canon_parent.starts_with(canon_workdir) {
        return Err(GitError::InvalidArgument(format!(
            "path '{rela_path}' resolves outside repository working tree"
        )));
    }
    Ok(())
}

pub(crate) enum WorktreeRead {
    Missing,
    File { bytes: Vec<u8>, mode: u32 },
    Symlink { target_bytes: Vec<u8> },
    Other,
}

/// Safely reads a working-tree entry without following terminal symlinks and while verifying that
/// parent directories and regular files resolve strictly within `canon_workdir`.
pub(crate) fn read_worktree_entry_safe(
    workdir: &Path,
    canon_workdir: &Path,
    rela_path: &str,
) -> Result<WorktreeRead> {
    let norm = normalize_repo_path(rela_path)?;
    let full = workdir.join(&norm);

    if let Some(parent) = full.parent() {
        match std::fs::canonicalize(parent) {
            Ok(canon_parent) => {
                if !canon_parent.starts_with(canon_workdir) {
                    return Err(GitError::InvalidArgument(format!(
                        "path '{norm}' resolves outside repository working tree"
                    )));
                }
            },
            Err(err)
                if matches!(err.kind(), std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory) =>
            {
                return Ok(WorktreeRead::Missing);
            },
            Err(err) => return Err(GitError::from(err)),
        }
    }

    match std::fs::symlink_metadata(&full) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                let target_bytes = std::fs::read_link(&full)?.to_string_lossy().as_bytes().to_vec();
                Ok(WorktreeRead::Symlink { target_bytes })
            } else if meta.is_file() {
                let canon_file = std::fs::canonicalize(&full)?;
                if !canon_file.starts_with(canon_workdir) {
                    return Err(GitError::InvalidArgument(format!(
                        "path '{norm}' resolves outside repository working tree"
                    )));
                }
                let bytes = std::fs::read(&canon_file)?;
                let mode = if is_executable(&meta) { 0o100755 } else { 0o100644 };
                Ok(WorktreeRead::File { bytes, mode })
            } else {
                Ok(WorktreeRead::Other)
            }
        },
        Err(err)
            if matches!(err.kind(), std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory) =>
        {
            Ok(WorktreeRead::Missing)
        },
        Err(err) => Err(GitError::from(err)),
    }
}

pub(crate) fn collect_dir_files(
    dir: &Path,
    rela_prefix: &str,
    canon_workdir: &Path,
    out: &mut Vec<String>,
) -> Result<()> {
    let canon_dir = std::fs::canonicalize(dir)?;
    if !canon_dir.starts_with(canon_workdir) {
        return Err(GitError::InvalidArgument(format!(
            "directory '{rela_prefix}' resolves outside repository working tree"
        )));
    }
    for entry in std::fs::read_dir(&canon_dir)? {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.eq_ignore_ascii_case(".git") {
            continue;
        }
        let child_path = entry.path();
        let child_rela = format!("{rela_prefix}/{name}");
        let meta = std::fs::symlink_metadata(&child_path)?;
        if meta.is_dir() {
            collect_dir_files(&child_path, &child_rela, canon_workdir, out)?;
        } else {
            out.push(child_rela);
        }
    }
    Ok(())
}

/// Reads a single key strictly from a repository-local Git config file without loading global,
/// XDG, or system config files and without following `[include]` or `[includeIf]` directives.
pub(crate) fn read_local_git_config_value(config_path: &Path, key: &str) -> Result<Option<String>> {
    let trimmed_key = key.trim();
    if trimmed_key.is_empty() {
        return Err(GitError::InvalidArgument("config key cannot be empty".to_owned()));
    }
    let Some((target_section, target_subsection, target_var)) = parse_config_lookup_key(trimmed_key) else {
        return Err(GitError::InvalidArgument(format!(
            "invalid config key '{key}' (expected section.key or section.subsection.key)"
        )));
    };

    let content = match std::fs::read_to_string(config_path) {
        Ok(text) => text,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(GitError::from(err)),
    };

    let mut current_section: Option<(String, Option<String>)> = None;
    let mut matched_value: Option<String> = None;
    let mut logical_lines = Vec::new();
    let mut acc = String::new();

    for raw_line in content.lines() {
        let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
        if let Some(continued) = strip_line_continuation(line) {
            acc.push_str(continued);
        } else {
            acc.push_str(line);
            logical_lines.push(std::mem::take(&mut acc));
        }
    }
    if !acc.is_empty() {
        logical_lines.push(acc);
    }

    for line in logical_lines {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') || trimmed.starts_with(';') {
            continue;
        }
        if trimmed.starts_with('[') {
            current_section = parse_section_header(trimmed);
            continue;
        }

        let Some((ref sec, ref sub)) = current_section else {
            continue;
        };
        if sec.eq_ignore_ascii_case("include") || sec.eq_ignore_ascii_case("includeif") {
            continue;
        }
        if !sec.eq_ignore_ascii_case(&target_section) || sub.as_deref() != target_subsection.as_deref() {
            continue;
        }

        if let Some((var, val)) = parse_config_assignment(trimmed)
            && var.eq_ignore_ascii_case(&target_var)
        {
            matched_value = Some(val);
        }
    }

    Ok(matched_value)
}

/// Lists configured remotes strictly from a repository-local Git config file without loading
/// host user/system config files or following `[include]` / `[includeIf]` directives.
pub(crate) fn read_local_git_remotes(config_path: &Path) -> Result<Vec<RemoteInfo>> {
    use std::collections::BTreeMap;

    let content = match std::fs::read_to_string(config_path) {
        Ok(text) => text,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(err) => return Err(GitError::from(err)),
    };

    let mut logical_lines = Vec::new();
    let mut acc = String::new();
    for raw_line in content.lines() {
        let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
        if let Some(continued) = strip_line_continuation(line) {
            acc.push_str(continued);
        } else {
            acc.push_str(line);
            logical_lines.push(std::mem::take(&mut acc));
        }
    }
    if !acc.is_empty() {
        logical_lines.push(acc);
    }

    let mut remotes: BTreeMap<String, (Option<String>, Option<String>)> = BTreeMap::new();
    let mut current_section: Option<(String, Option<String>)> = None;

    for line in logical_lines {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') || trimmed.starts_with(';') {
            continue;
        }
        if trimmed.starts_with('[') {
            current_section = parse_section_header(trimmed);
            continue;
        }
        let Some((ref sec, Some(ref remote_name))) = current_section else {
            continue;
        };
        if !sec.eq_ignore_ascii_case("remote") {
            continue;
        }
        if let Some((var, val)) = parse_config_assignment(trimmed) {
            let entry = remotes.entry(remote_name.clone()).or_insert((None, None));
            if var.eq_ignore_ascii_case("url") {
                entry.0 = Some(val);
            } else if var.eq_ignore_ascii_case("pushurl") {
                entry.1 = Some(val);
            }
        }
    }

    Ok(remotes
        .into_iter()
        .map(|(name, (fetch_url, push_url))| RemoteInfo {
            name,
            push_url: push_url.or_else(|| fetch_url.clone()),
            fetch_url,
        })
        .collect())
}

fn parse_config_lookup_key(key: &str) -> Option<(String, Option<String>, String)> {
    let first_dot = key.find('.')?;
    let last_dot = key.rfind('.')?;
    let section = key[..first_dot].trim();
    let var = key[last_dot + 1..].trim();
    if section.is_empty() || var.is_empty() {
        return None;
    }
    let subsection = if first_dot == last_dot {
        None
    } else {
        Some(key[first_dot + 1..last_dot].to_owned())
    };
    Some((section.to_ascii_lowercase(), subsection, var.to_ascii_lowercase()))
}

fn strip_line_continuation(line: &str) -> Option<&str> {
    let bytes = line.as_bytes();
    let mut backslashes = 0usize;
    for &b in bytes.iter().rev() {
        if b == b'\\' {
            backslashes += 1;
        } else {
            break;
        }
    }
    if backslashes % 2 == 1 {
        Some(&line[..line.len() - 1])
    } else {
        None
    }
}

fn parse_section_header(line: &str) -> Option<(String, Option<String>)> {
    let inner = line.strip_prefix('[')?;
    let close_idx = find_unquoted_char(inner, ']')?;
    let header = inner[..close_idx].trim();
    if header.is_empty() {
        return None;
    }
    if let Some(quote_start) = header.find('"') {
        let section = header[..quote_start].trim();
        let rest = &header[quote_start + 1..];
        let mut sub = String::new();
        let mut chars = rest.chars();
        let mut closed = false;
        while let Some(ch) = chars.next() {
            if ch == '\\' {
                if let Some(escaped) = chars.next() {
                    sub.push(escaped);
                }
            } else if ch == '"' {
                closed = true;
                break;
            } else {
                sub.push(ch);
            }
        }
        if !closed || section.is_empty() {
            return None;
        }
        Some((section.to_ascii_lowercase(), Some(sub)))
    } else if let Some((section, sub)) = header.split_once('.') {
        if section.is_empty() || sub.is_empty() {
            return None;
        }
        Some((section.to_ascii_lowercase(), Some(sub.to_ascii_lowercase())))
    } else {
        Some((header.to_ascii_lowercase(), None))
    }
}

fn find_unquoted_char(s: &str, needle: char) -> Option<usize> {
    let mut in_quotes = false;
    let mut escaped = false;
    for (idx, ch) in s.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        if ch == '\\' {
            escaped = true;
            continue;
        }
        if ch == '"' {
            in_quotes = !in_quotes;
            continue;
        }
        if !in_quotes && ch == needle {
            return Some(idx);
        }
    }
    None
}

fn parse_config_assignment(line: &str) -> Option<(String, String)> {
    let (raw_var, raw_val) = match line.split_once('=') {
        Some((k, v)) => (k.trim(), Some(v)),
        None => {
            let k = strip_unquoted_comment(line).trim();
            if k.is_empty() {
                return None;
            }
            return Some((k.to_ascii_lowercase(), "true".to_owned()));
        },
    };
    if raw_var.is_empty() {
        return None;
    }
    let val = decode_config_value(raw_val.unwrap_or(""));
    Some((raw_var.to_ascii_lowercase(), val))
}

fn strip_unquoted_comment(s: &str) -> &str {
    let mut in_quotes = false;
    let mut escaped = false;
    for (idx, ch) in s.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        if ch == '\\' {
            escaped = true;
            continue;
        }
        if ch == '"' {
            in_quotes = !in_quotes;
            continue;
        }
        if !in_quotes && (ch == '#' || ch == ';') {
            return &s[..idx];
        }
    }
    s
}

fn decode_config_value(raw: &str) -> String {
    let without_comment = strip_unquoted_comment(raw).trim();
    let mut out = String::with_capacity(without_comment.len());
    let mut in_quotes = false;
    let mut chars = without_comment.chars();
    while let Some(ch) = chars.next() {
        if ch == '"' {
            in_quotes = !in_quotes;
            continue;
        }
        if ch == '\\' {
            match chars.next() {
                Some('n') => out.push('\n'),
                Some('t') => out.push('\t'),
                Some('b') => out.push('\u{0008}'),
                Some(other) => out.push(other),
                None => {},
            }
            continue;
        }
        out.push(ch);
    }
    let _ = in_quotes;
    out
}

#[cfg(unix)]
pub(crate) fn is_executable(meta: &std::fs::Metadata) -> bool {
    use std::os::unix::fs::PermissionsExt as _;
    meta.permissions().mode() & 0o111 != 0
}

#[cfg(not(unix))]
pub(crate) fn is_executable(_meta: &std::fs::Metadata) -> bool {
    false
}
