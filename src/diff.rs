//! Pure-Rust structured diff engine backed by `imara-diff`.
//!
//! Produces both structured [`DiffHunk`] / [`DiffLine`] records and Git-compatible unified patch
//! strings directly consumable by Native Shell's `DiffView`.

#![forbid(unsafe_code)]

use std::fmt::Write as _;

use imara_diff::{Algorithm, Diff, InternedInput};

use crate::types::{
    DiffAlgorithm, DiffHunk, DiffLine, DiffLineKind, DiffOptions, FileChangeKind, FileDiff, TextDiffResult,
};

const BINARY_SNIFF_LEN: usize = 8000;
const DEFAULT_CONTEXT_LINES: u32 = 3;

/// Returns `true` if `data` appears to be binary (contains a NUL byte in the first 8000 bytes),
/// matching Git's `buffer_is_binary` heuristic.
pub fn is_binary_bytes(data: &[u8]) -> bool {
    let probe = &data[..data.len().min(BINARY_SNIFF_LEN)];
    probe.contains(&0)
}

fn to_imara_algorithm(alg: DiffAlgorithm) -> Algorithm {
    match alg {
        DiffAlgorithm::Histogram => Algorithm::Histogram,
        DiffAlgorithm::Myers => Algorithm::Myers,
        DiffAlgorithm::MyersMinimal => Algorithm::MyersMinimal,
    }
}

fn strip_line_ending(line: &str) -> String {
    line.strip_suffix("\r\n")
        .or_else(|| line.strip_suffix('\n'))
        .unwrap_or(line)
        .to_owned()
}

fn needs_git_quoting(path: &str) -> bool {
    path.bytes()
        .any(|b| b < 0x20 || b == 0x7f || b == b'"' || b == b'\\')
}

fn quote_git_path(path: &str) -> String {
    if !needs_git_quoting(path) {
        return path.to_owned();
    }
    let mut out = String::with_capacity(path.len() + 4);
    out.push('"');
    for ch in path.chars() {
        match ch {
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            c if (c as u32) < 0x20 || c as u32 == 0x7f => {
                let _ = write!(out, "\\{:03o}", c as u32);
            },
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn format_prefixed_git_path(prefix: &str, path: &str) -> String {
    let combined = format!("{prefix}{path}");
    quote_git_path(&combined)
}

/// Computes a structured diff and unified patch between `old_text` and `new_text` using `imara-diff`.
pub fn diff_text(old_text: &str, new_text: &str, options: DiffOptions) -> TextDiffResult {
    let alg = to_imara_algorithm(options.algorithm.unwrap_or_default());
    let context_len = options.context_lines.unwrap_or(DEFAULT_CONTEXT_LINES);

    let input = InternedInput::new(old_text, new_text);
    let mut diff = Diff::compute(alg, &input);
    diff.postprocess_lines(&input);

    let raw_hunks: Vec<_> = diff.hunks().collect();
    if raw_hunks.is_empty() {
        return TextDiffResult {
            hunks: Vec::new(),
            additions: 0,
            deletions: 0,
            patch: String::new(),
        };
    }

    let before_total = input.before.len() as u32;
    let after_total = input.after.len() as u32;

    // Group raw edit hunks whose gap is at most 2 * context_len into unified hunks.
    let mut groups: Vec<(usize, usize)> = Vec::new();
    let mut group_start = 0usize;
    for idx in 1..raw_hunks.len() {
        let prev_end = raw_hunks[idx - 1].before.end;
        let curr_start = raw_hunks[idx].before.start;
        if curr_start.saturating_sub(prev_end) > context_len.saturating_mul(2) {
            groups.push((group_start, idx));
            group_start = idx;
        }
    }
    groups.push((group_start, raw_hunks.len()));

    let mut hunks = Vec::with_capacity(groups.len());
    let mut patch = String::new();
    let mut total_additions = 0u32;
    let mut total_deletions = 0u32;

    for (start_idx, end_idx) in groups {
        let first = &raw_hunks[start_idx];
        let last = &raw_hunks[end_idx - 1];

        let old_ctx_start = first.before.start.saturating_sub(context_len);
        let new_ctx_start = first.after.start.saturating_sub(context_len);
        let old_ctx_end = last.before.end.saturating_add(context_len).min(before_total);
        let new_ctx_end = last.after.end.saturating_add(context_len).min(after_total);

        let old_lines_count = old_ctx_end.saturating_sub(old_ctx_start);
        let new_lines_count = new_ctx_end.saturating_sub(new_ctx_start);

        let old_start_1 = if old_lines_count == 0 {
            old_ctx_start
        } else {
            old_ctx_start + 1
        };
        let new_start_1 = if new_lines_count == 0 {
            new_ctx_start
        } else {
            new_ctx_start + 1
        };

        let header = format!("@@ -{old_start_1},{old_lines_count} +{new_start_1},{new_lines_count} @@");
        let _ = writeln!(patch, "{header}");

        let mut lines = Vec::new();
        let mut old_pos = old_ctx_start;
        let mut new_pos = new_ctx_start;

        for raw in &raw_hunks[start_idx..end_idx] {
            while old_pos < raw.before.start {
                let raw_str = input.interner[input.before[old_pos as usize]];
                write_patch_line(&mut patch, ' ', raw_str);
                lines.push(DiffLine {
                    kind: DiffLineKind::Context,
                    content: strip_line_ending(raw_str),
                    old_line: Some(old_pos + 1),
                    new_line: Some(new_pos + 1),
                });
                old_pos += 1;
                new_pos += 1;
            }

            for b_idx in raw.before.start..raw.before.end {
                let raw_str = input.interner[input.before[b_idx as usize]];
                write_patch_line(&mut patch, '-', raw_str);
                lines.push(DiffLine {
                    kind: DiffLineKind::Delete,
                    content: strip_line_ending(raw_str),
                    old_line: Some(b_idx + 1),
                    new_line: None,
                });
                total_deletions += 1;
            }
            old_pos = raw.before.end;

            for a_idx in raw.after.start..raw.after.end {
                let raw_str = input.interner[input.after[a_idx as usize]];
                write_patch_line(&mut patch, '+', raw_str);
                lines.push(DiffLine {
                    kind: DiffLineKind::Insert,
                    content: strip_line_ending(raw_str),
                    old_line: None,
                    new_line: Some(a_idx + 1),
                });
                total_additions += 1;
            }
            new_pos = raw.after.end;
        }

        while old_pos < old_ctx_end {
            let raw_str = input.interner[input.before[old_pos as usize]];
            write_patch_line(&mut patch, ' ', raw_str);
            lines.push(DiffLine {
                kind: DiffLineKind::Context,
                content: strip_line_ending(raw_str),
                old_line: Some(old_pos + 1),
                new_line: Some(new_pos + 1),
            });
            old_pos += 1;
            new_pos += 1;
        }

        hunks.push(DiffHunk {
            old_start: old_start_1,
            old_lines: old_lines_count,
            new_start: new_start_1,
            new_lines: new_lines_count,
            header,
            lines,
        });
    }

    TextDiffResult {
        hunks,
        additions: total_additions,
        deletions: total_deletions,
        patch,
    }
}

fn write_patch_line(out: &mut String, prefix: char, raw_line: &str) {
    out.push(prefix);
    out.push_str(raw_line);
    if !raw_line.ends_with('\n') {
        out.push('\n');
        out.push_str("\\ No newline at end of file\n");
    }
}

/// Computes a structured [`FileDiff`] with a Git-compatible unified patch header from raw bytes.
pub fn diff_file_bytes(
    path: String,
    old_path: Option<String>,
    status: FileChangeKind,
    old_bytes: Option<&[u8]>,
    new_bytes: Option<&[u8]>,
    options: DiffOptions,
) -> FileDiff {
    diff_file_bytes_with_modes(path, old_path, status, old_bytes, new_bytes, None, None, options)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn diff_file_bytes_with_modes(
    path: String,
    old_path: Option<String>,
    status: FileChangeKind,
    old_bytes: Option<&[u8]>,
    new_bytes: Option<&[u8]>,
    old_mode: Option<u32>,
    new_mode: Option<u32>,
    options: DiffOptions,
) -> FileDiff {
    let header_old = old_path.as_deref().unwrap_or(&path);
    let header_new = path.as_str();
    let fmt_a = format_prefixed_git_path("a/", header_old);
    let fmt_b = format_prefixed_git_path("b/", header_new);

    let old_slice = old_bytes.unwrap_or(&[]);
    let new_slice = new_bytes.unwrap_or(&[]);

    let binary = is_binary_bytes(old_slice)
        || is_binary_bytes(new_slice)
        || std::str::from_utf8(old_slice).is_err()
        || std::str::from_utf8(new_slice).is_err();

    let mut patch = String::new();
    let _ = writeln!(patch, "diff --git {fmt_a} {fmt_b}");
    match status {
        FileChangeKind::Added => {
            let mode = new_mode.unwrap_or(0o100644);
            let _ = writeln!(patch, "new file mode {mode:06o}");
        },
        FileChangeKind::Deleted => {
            let mode = old_mode.unwrap_or(0o100644);
            let _ = writeln!(patch, "deleted file mode {mode:06o}");
        },
        FileChangeKind::Renamed => {
            if let (Some(om), Some(nm)) = (old_mode, new_mode)
                && om != nm
            {
                let _ = writeln!(patch, "old mode {om:06o}");
                let _ = writeln!(patch, "new mode {nm:06o}");
            }
            if let Some(src) = old_path.as_deref() {
                let _ = writeln!(patch, "rename from {}", quote_git_path(src));
                let _ = writeln!(patch, "rename to {}", quote_git_path(header_new));
            }
        },
        FileChangeKind::Copied => {
            if let (Some(om), Some(nm)) = (old_mode, new_mode)
                && om != nm
            {
                let _ = writeln!(patch, "old mode {om:06o}");
                let _ = writeln!(patch, "new mode {nm:06o}");
            }
            if let Some(src) = old_path.as_deref() {
                let _ = writeln!(patch, "copy from {}", quote_git_path(src));
                let _ = writeln!(patch, "copy to {}", quote_git_path(header_new));
            }
        },
        _ => {
            if let (Some(om), Some(nm)) = (old_mode, new_mode)
                && om != nm
            {
                let _ = writeln!(patch, "old mode {om:06o}");
                let _ = writeln!(patch, "new mode {nm:06o}");
            }
        },
    }

    if binary {
        let from_disp = match status {
            FileChangeKind::Added => "/dev/null".to_owned(),
            _ => fmt_a.clone(),
        };
        let to_disp = match status {
            FileChangeKind::Deleted => "/dev/null".to_owned(),
            _ => fmt_b.clone(),
        };
        let _ = writeln!(patch, "Binary files {from_disp} and {to_disp} differ");
        return FileDiff {
            path,
            old_path,
            status,
            is_binary: true,
            additions: 0,
            deletions: 0,
            hunks: Vec::new(),
            patch,
        };
    }

    let old_text = std::str::from_utf8(old_slice).unwrap_or("");
    let new_text = std::str::from_utf8(new_slice).unwrap_or("");
    let text_diff = diff_text(old_text, new_text, options);

    if !text_diff.patch.is_empty() {
        match status {
            FileChangeKind::Added => {
                let _ = writeln!(patch, "--- /dev/null");
                let _ = writeln!(patch, "+++ {fmt_b}");
            },
            FileChangeKind::Deleted => {
                let _ = writeln!(patch, "--- {fmt_a}");
                let _ = writeln!(patch, "+++ /dev/null");
            },
            _ => {
                let _ = writeln!(patch, "--- {fmt_a}");
                let _ = writeln!(patch, "+++ {fmt_b}");
            },
        }
        patch.push_str(&text_diff.patch);
    }

    FileDiff {
        path,
        old_path,
        status,
        is_binary: false,
        additions: text_diff.additions,
        deletions: text_diff.deletions,
        hunks: text_diff.hunks,
        patch,
    }
}
