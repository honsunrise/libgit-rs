//! Zero-mock integration tests for the dual-backend `libgit-rs` engine (`gix` + `libgit2`).
//!
//! Creates real temporary Git repositories, performs real file writes, staging, unstaging,
//! committing, multi-commit DAG traversal, branch/tag operations, remote/config/worktree
//! inspection, tree/blob/blame queries, and `imara-diff` structured diffs, and verifies
//! cross-backend parity between `gix` and `libgit2`.

#[cfg(any(feature = "gix", feature = "libgit2"))]
use base64::Engine as _;
#[cfg(any(feature = "gix", feature = "libgit2"))]
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
#[cfg(any(feature = "gix", feature = "libgit2"))]
use libgit_rs::{
    BranchKind, FileChangeKind, GitError, GitRepo, LogOptions, SignatureInput, StatusOptions, TreeEntryKind,
};
use libgit_rs::{
    DiffAlgorithm, DiffLineKind, DiffOptions, GitBackend, diff_text, engine_info, is_binary_bytes,
};

#[cfg(any(feature = "gix", feature = "libgit2"))]
fn sig(name: &str, email: &str, ts: i64) -> SignatureInput {
    SignatureInput {
        name: name.to_owned(),
        email: email.to_owned(),
        timestamp: Some(ts),
        offset_seconds: Some(0),
    }
}

#[test]
fn engine_metadata_and_pure_text_diff_algorithms() {
    let info = engine_info();
    assert_eq!(info.name, "libgit-rs");
    assert_eq!(info.diff_engine, "imara-diff");

    #[cfg(feature = "gix")]
    {
        assert!(info.available_backends.contains(&GitBackend::Gix));
        assert!(info.gix_version.is_some());
        assert_eq!(info.default_backend, Some(GitBackend::Gix));
    }
    #[cfg(not(feature = "gix"))]
    {
        assert!(!info.available_backends.contains(&GitBackend::Gix));
        assert!(info.gix_version.is_none());
    }

    #[cfg(feature = "libgit2")]
    {
        assert!(info.available_backends.contains(&GitBackend::Libgit2));
        assert!(info.libgit2_version.is_some());
    }
    #[cfg(not(feature = "libgit2"))]
    {
        assert!(!info.available_backends.contains(&GitBackend::Libgit2));
        assert!(info.libgit2_version.is_none());
    }

    #[cfg(all(not(feature = "gix"), feature = "libgit2"))]
    assert_eq!(info.default_backend, Some(GitBackend::Libgit2));

    let old_text = "alpha\nbeta\ngamma\ndelta\nepsilon\n";
    let new_text = "alpha\nbeta-updated\ngamma\ndelta\nepsilon\nzeta\n";

    for alg in [
        DiffAlgorithm::Histogram,
        DiffAlgorithm::Myers,
        DiffAlgorithm::MyersMinimal,
    ] {
        let res = diff_text(
            old_text,
            new_text,
            DiffOptions {
                algorithm: Some(alg),
                context_lines: Some(1),
                ..DiffOptions::default()
            },
        );
        assert_eq!(res.additions, 2);
        assert_eq!(res.deletions, 1);
        assert!(!res.hunks.is_empty());
        assert!(res.patch.contains("@@ "));
        assert!(res.patch.contains("-beta\n"));
        assert!(res.patch.contains("+beta-updated\n"));
        assert!(res.patch.contains("+zeta\n"));

        let has_delete = res.hunks.iter().any(|h| {
            h.lines
                .iter()
                .any(|l| l.kind == DiffLineKind::Delete && l.content == "beta" && l.old_line == Some(2))
        });
        let has_insert = res.hunks.iter().any(|h| {
            h.lines
                .iter()
                .any(|l| l.kind == DiffLineKind::Insert && l.content == "zeta" && l.new_line == Some(6))
        });
        assert!(has_delete);
        assert!(has_insert);
    }

    assert!(!is_binary_bytes(b"hello utf8\n"));
    assert!(is_binary_bytes(b"\x89PNG\r\n\x1a\n\0\0\0IHDR"));
}

#[cfg(not(feature = "libgit2"))]
#[test]
fn disabled_libgit2_backend_returns_unsupported() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let err = libgit_rs::GitRepo::init_with_backend(tmp.path().join("r"), false, GitBackend::Libgit2)
        .expect_err("libgit2 disabled");
    assert!(matches!(err, libgit_rs::GitError::Unsupported(_)));
}

#[cfg(not(feature = "gix"))]
#[test]
fn disabled_gix_backend_returns_unsupported() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let err = libgit_rs::GitRepo::init_with_backend(tmp.path().join("r"), false, GitBackend::Gix)
        .expect_err("gix disabled");
    assert!(matches!(err, libgit_rs::GitError::Unsupported(_)));
}

#[cfg(any(feature = "gix", feature = "libgit2"))]
fn assert_full_repository_lifecycle(backend: GitBackend) {
    let tmp = tempfile::tempdir().expect("tempdir");
    let repo_dir = tmp.path().join("repo");
    let bare_dir = tmp.path().join("bare.git");

    // 1. Initialize standard & bare repos and inspect unborn state
    let repo = GitRepo::init_with_backend(&repo_dir, false, backend).expect("init repo");
    assert_eq!(repo.backend(), backend);
    let info_unborn = repo.info().expect("info unborn");
    assert!(!info_unborn.is_bare);
    assert!(info_unborn.is_unborn);
    assert!(!info_unborn.is_detached);
    assert!(info_unborn.head_commit.is_none());
    assert!(
        info_unborn
            .head_ref
            .as_deref()
            .is_some_and(|r| r.starts_with("refs/heads/"))
    );
    assert!(repo.log(LogOptions::default()).expect("unborn log").is_empty());

    let bare = GitRepo::init_with_backend(&bare_dir, true, backend).expect("init bare");
    assert_eq!(bare.backend(), backend);
    let bare_info = bare.info().expect("bare info");
    assert!(bare_info.is_bare);
    assert!(bare_info.workdir.is_none());
    assert!(matches!(bare.status(StatusOptions::default()), Err(GitError::BareRepo(_))));

    // 2. Write real files (nested dir + binary blob) and verify status, stage, unstage, commit
    std::fs::create_dir_all(repo_dir.join("src")).expect("mkdir src");
    std::fs::write(repo_dir.join("src/main.rs"), "fn main() {\n    println!(\"v1\");\n}\n")
        .expect("write main.rs");
    std::fs::write(repo_dir.join("README.md"), "# Demo Repo\nInitial docs.\n").expect("write readme");
    let bin_bytes: Vec<u8> = vec![0x00, 0x01, 0x02, 0xff, 0xfe, b'G', b'I', b'T'];
    std::fs::write(repo_dir.join("assets.bin"), &bin_bytes).expect("write binary");

    let st_untracked = repo.status(StatusOptions::default()).expect("status untracked");
    assert!(!st_untracked.is_clean);
    assert_eq!(st_untracked.staged_count, 0);
    assert_eq!(st_untracked.untracked_count, 3);
    assert!(st_untracked.untracked.contains(&"src/main.rs".to_owned()));

    // Stage directory + files
    let staged_list = repo
        .stage_paths(&["src".to_owned(), "README.md".to_owned(), "assets.bin".to_owned()])
        .expect("stage initial files");
    assert_eq!(staged_list, vec!["README.md", "assets.bin", "src/main.rs"]);

    // Verify unstage removes from index on unborn HEAD
    repo.unstage_paths(&["assets.bin".to_owned()])
        .expect("unstage assets.bin");
    let st_after_unstage = repo
        .status(StatusOptions::default())
        .expect("status after unstage");
    assert_eq!(st_after_unstage.staged_count, 2);
    assert!(st_after_unstage.untracked.contains(&"assets.bin".to_owned()));

    // Re-stage assets.bin and inspect staged diff
    repo.stage_paths(&["assets.bin".to_owned()])
        .expect("restage assets.bin");
    let staged_diff = repo
        .diff_working_tree(DiffOptions {
            staged: Some(true),
            ..DiffOptions::default()
        })
        .expect("staged diff");
    assert_eq!(staged_diff.total_files, 3);
    assert!(
        staged_diff
            .files
            .iter()
            .any(|f| f.path == "assets.bin" && f.is_binary)
    );
    assert!(
        staged_diff
            .patch
            .contains("diff --git a/src/main.rs b/src/main.rs")
    );

    // Commit #1 (root commit)
    let c1 = repo
        .commit(
            "feat: initial commit\n\nAdds main.rs, README.md, and binary asset.",
            Some(sig("Alice", "alice@example.com", 1_700_000_100)),
            Some(sig("Alice", "alice@example.com", 1_700_000_100)),
        )
        .expect("commit 1");
    assert!(c1.parents.is_empty());
    assert_eq!(c1.short_oid.len(), 7);

    let info_c1 = repo.info().expect("info after c1");
    assert!(!info_c1.is_unborn);
    assert_eq!(info_c1.head_commit.as_deref(), Some(c1.oid.as_str()));

    let st_clean = repo.status(StatusOptions::default()).expect("clean status");
    assert!(st_clean.is_clean);

    // 3. Discover from nested directory and open directly
    let discovered =
        GitRepo::discover_with_backend(repo_dir.join("src"), backend).expect("discover from src");
    assert_eq!(discovered.backend(), backend);
    assert_eq!(discovered.info().expect("discovered info").head_commit, Some(c1.oid.clone()));
    let reopened = GitRepo::open_with_backend(&repo_dir, backend).expect("reopen repo");
    assert_eq!(reopened.backend(), backend);
    assert_eq!(reopened.info().expect("reopened info").head_commit, Some(c1.oid.clone()));

    // 4. Commit #2: modify src/main.rs by Bob, verify unstaged diff before staging, then commit
    std::fs::write(
        repo_dir.join("src/main.rs"),
        "fn main() {\n    println!(\"v2\");\n    println!(\"second line\");\n}\n",
    )
    .expect("modify main.rs");

    let st_mod = repo.status(StatusOptions::default()).expect("status modified");
    assert_eq!(st_mod.unstaged_count, 1);
    assert_eq!(st_mod.unstaged[0].path, "src/main.rs");
    assert_eq!(st_mod.unstaged[0].kind, FileChangeKind::Modified);

    let unstaged_diff = repo
        .diff_working_tree(DiffOptions::default())
        .expect("unstaged diff");
    assert_eq!(unstaged_diff.total_files, 1);
    assert_eq!(unstaged_diff.total_additions, 2);
    assert_eq!(unstaged_diff.total_deletions, 1);

    repo.stage_paths(&["src/main.rs".to_owned()]).expect("stage c2");
    // Verify unstage restores HEAD entry for modified tracked file, then re-stage
    repo.unstage_paths(&["src/main.rs".to_owned()])
        .expect("unstage c2");
    let st_unstaged_back = repo
        .status(StatusOptions::default())
        .expect("status after unstage tracked");
    assert_eq!(st_unstaged_back.staged_count, 0);
    assert_eq!(st_unstaged_back.unstaged_count, 1);
    repo.stage_paths(&["src/main.rs".to_owned()]).expect("restage c2");

    let c2 = repo
        .commit(
            "fix: update greeting in main.rs",
            Some(sig("Bob", "bob@example.com", 1_700_000_200)),
            Some(sig("Bob", "bob@example.com", 1_700_000_200)),
        )
        .expect("commit 2");
    assert_eq!(c2.parents, vec![c1.oid.clone()]);

    // 5. Commit #3: delete README.md and add docs/notes.md
    std::fs::remove_file(repo_dir.join("README.md")).expect("delete readme");
    std::fs::create_dir_all(repo_dir.join("docs")).expect("mkdir docs");
    std::fs::write(repo_dir.join("docs/notes.md"), "Architecture notes\n").expect("write notes");
    repo.stage_paths(&["README.md".to_owned(), "docs/notes.md".to_owned()])
        .expect("stage c3");
    let c3 = repo
        .commit(
            "docs: replace README with docs/notes.md",
            Some(sig("Alice", "alice@example.com", 1_700_000_300)),
            Some(sig("Alice", "alice@example.com", 1_700_000_300)),
        )
        .expect("commit 3");
    assert_eq!(c3.parents, vec![c2.oid.clone()]);

    // 6. Commit graph (DAG) log with limit, skip, and path filter
    let full_log = repo.log(LogOptions::default()).expect("full log");
    assert_eq!(full_log.len(), 3);
    assert_eq!(full_log[0].oid, c3.oid);
    assert_eq!(full_log[1].oid, c2.oid);
    assert_eq!(full_log[2].oid, c1.oid);
    assert_eq!(full_log[0].summary, "docs: replace README with docs/notes.md");

    let paged_log = repo
        .log(LogOptions {
            limit: Some(1),
            skip: Some(1),
            ..LogOptions::default()
        })
        .expect("paged log");
    assert_eq!(paged_log.len(), 1);
    assert_eq!(paged_log[0].oid, c2.oid);

    let main_log = repo
        .log(LogOptions {
            path: Some("src/main.rs".to_owned()),
            ..LogOptions::default()
        })
        .expect("path filtered log");
    assert_eq!(main_log.len(), 2);
    assert_eq!(main_log[0].oid, c2.oid);
    assert_eq!(main_log[1].oid, c1.oid);

    // 7. show_commit and diff_commits
    let detail_c2 = repo.show_commit(&c2.oid).expect("show commit 2");
    assert_eq!(detail_c2.commit.oid, c2.oid);
    assert_eq!(detail_c2.files.len(), 1);
    assert_eq!(detail_c2.files[0].path, "src/main.rs");
    assert_eq!(detail_c2.total_additions, 2);
    assert_eq!(detail_c2.total_deletions, 1);

    let diff_1_to_3 = repo
        .diff_commits(&c1.oid, &c3.oid, DiffOptions::default())
        .expect("diff c1..c3");
    assert_eq!(diff_1_to_3.total_files, 3);
    assert!(
        diff_1_to_3
            .files
            .iter()
            .any(|f| f.path == "README.md" && f.status == FileChangeKind::Deleted)
    );
    assert!(
        diff_1_to_3
            .files
            .iter()
            .any(|f| f.path == "docs/notes.md" && f.status == FileChangeKind::Added)
    );
    assert!(
        diff_1_to_3
            .files
            .iter()
            .any(|f| f.path == "src/main.rs" && f.status == FileChangeKind::Modified)
    );

    // 8. Tree listing, UTF-8 + Base64 blob reading, and multi-commit blame
    let root_entries = repo.list_tree(None, None).expect("list root tree");
    assert!(
        root_entries
            .iter()
            .any(|e| e.name == "src" && e.kind == TreeEntryKind::Tree)
    );
    assert!(
        root_entries
            .iter()
            .any(|e| e.name == "assets.bin" && e.kind == TreeEntryKind::Blob)
    );

    let src_entries = repo.list_tree(Some("HEAD"), Some("src")).expect("list src tree");
    assert_eq!(src_entries.len(), 1);
    assert_eq!(src_entries[0].path, "src/main.rs");

    let text_blob = repo.read_blob("src/main.rs", None).expect("read text blob");
    assert!(!text_blob.is_binary);
    assert_eq!(text_blob.encoding, "utf8");
    assert!(text_blob.content.contains("println!(\"v2\")"));

    let bin_blob = repo.read_blob("assets.bin", None).expect("read binary blob");
    assert!(bin_blob.is_binary);
    assert_eq!(bin_blob.encoding, "base64");
    assert_eq!(bin_blob.size, bin_bytes.len() as u64);
    let decoded_bin = BASE64_STANDARD.decode(&bin_blob.content).expect("decode base64");
    assert_eq!(decoded_bin, bin_bytes);

    let blame_hunks = repo.blame("src/main.rs", None).expect("blame main.rs");
    assert!(!blame_hunks.is_empty());
    let total_blamed_lines: u32 = blame_hunks.iter().map(|h| h.line_count).sum();
    assert_eq!(total_blamed_lines, 4);
    assert!(
        blame_hunks
            .iter()
            .any(|h| h.commit_oid == c1.oid && h.author_name == "Alice" && h.start_line == 1)
    );
    assert!(
        blame_hunks.iter().any(|h| h.commit_oid == c2.oid
            && h.author_name == "Bob"
            && h.start_line == 2
            && h.line_count == 2)
    );

    // 9. Branches & tags (lightweight + annotated)
    let created_branch = repo
        .create_branch("feature/inspector", Some(&c2.oid))
        .expect("create branch");
    assert_eq!(created_branch.name, "feature/inspector");
    assert_eq!(created_branch.kind, BranchKind::Local);
    assert_eq!(created_branch.target_oid, c2.oid);
    assert!(!created_branch.is_current);

    assert!(matches!(
        repo.create_branch("feature/inspector", None),
        Err(GitError::Conflict(_))
    ));

    let branches = repo.branches().expect("list branches");
    assert!(branches.iter().any(|b| b.is_current && b.target_oid == c3.oid));
    assert!(branches.iter().any(|b| b.name == "feature/inspector"));

    // Deleting current branch must be refused
    let current_branch = branches
        .iter()
        .find(|b| b.is_current)
        .expect("current branch")
        .name
        .clone();
    assert!(matches!(repo.delete_branch(&current_branch), Err(GitError::Conflict(_))));
    repo.delete_branch("feature/inspector")
        .expect("delete feature branch");
    assert!(
        !repo
            .branches()
            .expect("branches after delete")
            .iter()
            .any(|b| b.name == "feature/inspector")
    );

    let lw_tag = repo
        .create_tag("v0.1.0-lw", Some(&c1.oid), None, None)
        .expect("create lightweight tag");
    assert!(!lw_tag.is_annotated);
    assert_eq!(lw_tag.target_oid, c1.oid);

    let ann_tag = repo
        .create_tag(
            "v0.1.0",
            Some(&c3.oid),
            Some("Release v0.1.0"),
            Some(sig("Release Bot", "bot@example.com", 1_700_000_400)),
        )
        .expect("create annotated tag");
    assert!(ann_tag.is_annotated);
    assert_eq!(ann_tag.target_oid, c3.oid);
    assert!(ann_tag.tag_oid.is_some());

    let tags = repo.tags().expect("list tags");
    assert_eq!(tags.len(), 2);
    let found_ann = tags.iter().find(|t| t.name == "v0.1.0").expect("annotated tag");
    assert!(found_ann.is_annotated);
    assert_eq!(found_ann.message.as_deref(), Some("Release v0.1.0"));
    assert_eq!(found_ann.tagger.as_ref().map(|t| t.name.as_str()), Some("Release Bot"));

    // 10. Config, remotes, and linked worktrees
    let config_path = repo.git_dir().join("config");
    let mut config_text = std::fs::read_to_string(&config_path).expect("read config");
    config_text.push_str(
        "\n[user]\n\tname = Config User\n\temail = cfg@example.com\n\
         [remote \"origin\"]\n\turl = https://git.example.com/honsunrise/nsh-git.git\n\
         \tfetch = +refs/heads/*:refs/remotes/origin/*\n",
    );
    std::fs::write(&config_path, config_text).expect("write config");

    let repo_reloaded = GitRepo::open_with_backend(&repo_dir, backend).expect("reopen with config");
    assert_eq!(
        repo_reloaded
            .config_get("user.name")
            .expect("config user.name")
            .as_deref(),
        Some("Config User")
    );
    let remotes = repo_reloaded.remotes().expect("remotes");
    assert_eq!(remotes.len(), 1);
    assert_eq!(remotes[0].name, "origin");
    assert_eq!(
        remotes[0].fetch_url.as_deref(),
        Some("https://git.example.com/honsunrise/nsh-git.git")
    );
    assert_eq!(
        remotes[0].push_url.as_deref(),
        Some("https://git.example.com/honsunrise/nsh-git.git")
    );

    // Create a real linked worktree registration under .git/worktrees/linked-wt
    let wt_checkout = tmp.path().join("linked-wt-dir");
    let wt_private_git_dir = repo_reloaded.git_dir().join("worktrees").join("linked-wt");
    std::fs::create_dir_all(&wt_checkout).expect("mkdir linked worktree checkout");
    std::fs::create_dir_all(&wt_private_git_dir).expect("mkdir linked worktree private git dir");
    std::fs::write(
        wt_private_git_dir.join("gitdir"),
        format!("{}\n", wt_checkout.join(".git").display()),
    )
    .expect("write gitdir");
    std::fs::write(wt_private_git_dir.join("commondir"), "../..\n").expect("write commondir");
    std::fs::write(wt_private_git_dir.join("HEAD"), format!("{}\n", c2.oid)).expect("write wt HEAD");
    std::fs::write(wt_private_git_dir.join("locked"), "maintenance lock\n").expect("write wt locked");
    std::fs::write(wt_checkout.join(".git"), format!("gitdir: {}\n", wt_private_git_dir.display()))
        .expect("write .git file");

    let worktrees = repo_reloaded.worktrees().expect("worktrees");
    assert_eq!(worktrees.len(), 2);
    assert!(worktrees.iter().any(|w| w.is_main && w.name == "main"));
    let linked = worktrees.iter().find(|w| !w.is_main).expect("linked worktree");
    assert_eq!(linked.name, "linked-wt");
    assert!(linked.is_locked);
    assert_eq!(linked.lock_reason.as_deref(), Some("maintenance lock"));
    assert_eq!(linked.head_commit.as_deref(), Some(c2.oid.as_str()));
}

#[cfg(feature = "gix")]
#[test]
fn full_repository_lifecycle_gix_backend() {
    assert_full_repository_lifecycle(GitBackend::Gix);
}

#[cfg(feature = "libgit2")]
#[test]
fn full_repository_lifecycle_libgit2_backend() {
    assert_full_repository_lifecycle(GitBackend::Libgit2);
}

#[cfg(all(feature = "gix", feature = "libgit2"))]
#[test]
fn cross_backend_parity_between_gix_and_libgit2() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let repo_dir = tmp.path().join("parity-repo");

    // 1. Initialize and make initial commits/branch/tag using gix
    let gix_repo = GitRepo::init_with_backend(&repo_dir, false, GitBackend::Gix).expect("init with gix");
    assert_eq!(gix_repo.backend(), GitBackend::Gix);

    std::fs::create_dir_all(repo_dir.join("src")).expect("mkdir src");
    std::fs::write(repo_dir.join("src/lib.rs"), "pub fn alpha() -> i32 {\n    1\n}\n").expect("write lib.rs");
    std::fs::write(repo_dir.join("README.md"), "# Parity Test\n").expect("write README.md");
    gix_repo
        .stage_paths(&["src/lib.rs".to_owned(), "README.md".to_owned()])
        .expect("gix stage 1");
    let c1 = gix_repo
        .commit(
            "feat: initial gix commit",
            Some(sig("Alice", "alice@example.com", 1_700_001_000)),
            Some(sig("Alice", "alice@example.com", 1_700_001_000)),
        )
        .expect("gix commit 1");
    gix_repo
        .create_branch("from-gix", Some(&c1.oid))
        .expect("gix create branch");
    gix_repo
        .create_tag(
            "v1.0-gix",
            Some(&c1.oid),
            Some("Tag created by gix"),
            Some(sig("Alice", "alice@example.com", 1_700_001_050)),
        )
        .expect("gix create tag");

    // 2. Open the SAME repository with libgit2 and verify full read parity
    let lg2_repo = GitRepo::open_with_backend(&repo_dir, GitBackend::Libgit2).expect("open with libgit2");
    assert_eq!(lg2_repo.backend(), GitBackend::Libgit2);

    assert_eq!(lg2_repo.info().expect("lg2 info"), gix_repo.info().expect("gix info"));
    assert_eq!(
        lg2_repo.status(StatusOptions::default()).expect("lg2 status"),
        gix_repo.status(StatusOptions::default()).expect("gix status")
    );
    assert_eq!(
        lg2_repo.log(LogOptions::default()).expect("lg2 log"),
        gix_repo.log(LogOptions::default()).expect("gix log")
    );
    assert_eq!(
        lg2_repo.show_commit(&c1.oid).expect("lg2 show"),
        gix_repo.show_commit(&c1.oid).expect("gix show")
    );
    assert_eq!(
        lg2_repo.branches().expect("lg2 branches"),
        gix_repo.branches().expect("gix branches")
    );
    assert_eq!(lg2_repo.tags().expect("lg2 tags"), gix_repo.tags().expect("gix tags"));
    assert_eq!(
        lg2_repo.list_tree(None, None).expect("lg2 tree"),
        gix_repo.list_tree(None, None).expect("gix tree")
    );
    assert_eq!(
        lg2_repo.read_blob("src/lib.rs", None).expect("lg2 blob"),
        gix_repo.read_blob("src/lib.rs", None).expect("gix blob")
    );
    assert_eq!(
        lg2_repo.blame("src/lib.rs", None).expect("lg2 blame"),
        gix_repo.blame("src/lib.rs", None).expect("gix blame")
    );

    // 3. Modify files, stage, commit, branch, and tag using libgit2
    std::fs::write(
        repo_dir.join("src/lib.rs"),
        "pub fn alpha() -> i32 {\n    1\n}\n\npub fn beta() -> i32 {\n    2\n}\n",
    )
    .expect("modify lib.rs");
    std::fs::write(repo_dir.join("untracked.txt"), "scratch\n").expect("write untracked");

    // Verify unstaged status and working-tree diff parity before staging
    assert_eq!(
        lg2_repo
            .status(StatusOptions::default())
            .expect("lg2 unstaged status"),
        gix_repo
            .status(StatusOptions::default())
            .expect("gix unstaged status")
    );
    assert_eq!(
        lg2_repo
            .diff_working_tree(DiffOptions {
                include_untracked: Some(true),
                ..DiffOptions::default()
            })
            .expect("lg2 unstaged diff"),
        gix_repo
            .diff_working_tree(DiffOptions {
                include_untracked: Some(true),
                ..DiffOptions::default()
            })
            .expect("gix unstaged diff")
    );

    lg2_repo
        .stage_paths(&["src/lib.rs".to_owned()])
        .expect("lg2 stage");
    // Verify staged diff parity
    assert_eq!(
        lg2_repo
            .diff_working_tree(DiffOptions {
                staged: Some(true),
                ..DiffOptions::default()
            })
            .expect("lg2 staged diff"),
        gix_repo
            .diff_working_tree(DiffOptions {
                staged: Some(true),
                ..DiffOptions::default()
            })
            .expect("gix staged diff")
    );

    let c2 = lg2_repo
        .commit(
            "feat: add beta via libgit2",
            Some(sig("Bob", "bob@example.com", 1_700_002_000)),
            Some(sig("Bob", "bob@example.com", 1_700_002_000)),
        )
        .expect("lg2 commit 2");
    lg2_repo
        .create_branch("from-libgit2", Some(&c2.oid))
        .expect("lg2 create branch");
    lg2_repo
        .create_tag("v2.0-lg2", Some(&c2.oid), None, None)
        .expect("lg2 create lw tag");

    // 4. Inspect everything written by libgit2 using gix and verify byte-for-byte parity
    std::fs::remove_file(repo_dir.join("untracked.txt")).expect("cleanup untracked");
    assert_eq!(gix_repo.info().expect("gix info 2"), lg2_repo.info().expect("lg2 info 2"));
    assert_eq!(
        gix_repo.status(StatusOptions::default()).expect("gix status 2"),
        lg2_repo.status(StatusOptions::default()).expect("lg2 status 2")
    );
    assert_eq!(
        gix_repo.log(LogOptions::default()).expect("gix log 2"),
        lg2_repo.log(LogOptions::default()).expect("lg2 log 2")
    );
    assert_eq!(
        gix_repo.show_commit(&c2.oid).expect("gix show 2"),
        lg2_repo.show_commit(&c2.oid).expect("lg2 show 2")
    );
    assert_eq!(
        gix_repo
            .diff_commits(&c1.oid, &c2.oid, DiffOptions::default())
            .expect("gix diff commits"),
        lg2_repo
            .diff_commits(&c1.oid, &c2.oid, DiffOptions::default())
            .expect("lg2 diff commits")
    );
    assert_eq!(
        gix_repo.blame("src/lib.rs", None).expect("gix blame 2"),
        lg2_repo.blame("src/lib.rs", None).expect("lg2 blame 2")
    );
    assert_eq!(
        gix_repo.branches().expect("gix branches 2"),
        lg2_repo.branches().expect("lg2 branches 2")
    );
    assert_eq!(gix_repo.tags().expect("gix tags 2"), lg2_repo.tags().expect("lg2 tags 2"));
}

#[cfg(any(feature = "gix", feature = "libgit2"))]
fn count_odb_files(objects_dir: &std::path::Path) -> usize {
    fn walk(dir: &std::path::Path) -> usize {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return 0;
        };
        let mut count = 0;
        for entry in entries.flatten() {
            let p = entry.path();
            if p.is_dir() {
                count += walk(&p);
            } else if p.is_file() {
                count += 1;
            }
        }
        count
    }
    walk(objects_dir)
}

#[cfg(any(feature = "gix", feature = "libgit2"))]
fn assert_round1_bug_regressions(backend: GitBackend) {
    let tmp = tempfile::tempdir().expect("tempdir");
    let repo_dir = tmp.path().join("reg-repo");
    let secret_file = tmp.path().join("outside-secret.txt");
    std::fs::write(&secret_file, "TOP_SECRET_OUTSIDE_CONTENT\n").expect("write secret");

    let repo = GitRepo::init_with_backend(&repo_dir, false, backend).expect("init repo");
    std::fs::create_dir_all(repo_dir.join("dir")).expect("mkdir dir");
    std::fs::write(repo_dir.join(".gitignore"), "*.secret\n").expect("write .gitignore");
    std::fs::write(repo_dir.join("dir/keep.txt"), "keep v1\n").expect("write keep");
    std::fs::write(repo_dir.join("dir/remove.txt"), "remove me\n").expect("write remove");
    std::fs::write(repo_dir.join("dir/local.secret"), "ignored-secret\n").expect("write ignored");
    std::fs::write(repo_dir.join("report"), "no-space\n").expect("write report");
    std::fs::write(repo_dir.join("report "), "trailing-space\n").expect("write report space");

    // 1. Recursive stage_paths skips .gitignore'd untracked files while staging normal files
    let staged = repo
        .stage_paths(&[
            ".gitignore".to_owned(),
            "dir".to_owned(),
            "report".to_owned(),
            "report ".to_owned(),
        ])
        .expect("stage initial files");
    assert!(staged.contains(&"dir/keep.txt".to_owned()));
    assert!(staged.contains(&"dir/remove.txt".to_owned()));
    assert!(
        !staged.contains(&"dir/local.secret".to_owned()),
        "recursive stage_paths must respect .gitignore"
    );
    assert!(staged.contains(&"report".to_owned()));
    assert!(
        staged.contains(&"report ".to_owned()),
        "trailing space filename must not be trimmed"
    );

    // 2. Staged diff_working_tree MUST NOT write any objects into .git/objects
    let odb_dir = repo.git_dir().join("objects");
    let before_objs = count_odb_files(&odb_dir);
    let staged_diff = repo
        .diff_working_tree(DiffOptions {
            staged: Some(true),
            ..DiffOptions::default()
        })
        .expect("staged diff");
    let after_objs = count_odb_files(&odb_dir);
    assert_eq!(
        before_objs, after_objs,
        "staged diff_working_tree must be read-only and write zero tree objects"
    );
    assert!(staged_diff.files.iter().any(|f| f.path == "report "));

    // 3. Out-of-range timezone offset must return InvalidArgument (never panic in gix-date)
    let bad_sig = SignatureInput {
        name: "Alice".to_owned(),
        email: "alice@example.com".to_owned(),
        timestamp: Some(1_700_000_000),
        offset_seconds: Some(360_000),
    };
    assert!(matches!(
        repo.commit("bad tz", Some(bad_sig), None),
        Err(GitError::InvalidArgument(_))
    ));

    // Commit initial state
    let c1 = repo
        .commit(
            "feat: initial regression fixture",
            Some(sig("Alice", "alice@example.com", 1_700_010_000)),
            Some(sig("Alice", "alice@example.com", 1_700_010_000)),
        )
        .expect("commit c1");

    // Verify trailing-space blob is distinct from trimmed name
    assert_eq!(repo.read_blob("report", None).expect("read report").content, "no-space\n");
    assert_eq!(
        repo.read_blob("report ", None)
            .expect("read report space")
            .content,
        "trailing-space\n"
    );

    // 4. Blame on directory path returns InvalidArgument on both backends
    assert!(matches!(repo.blame("dir", None), Err(GitError::InvalidArgument(_))));

    // 5. Recursive stage_paths on directory also stages deleted tracked files
    std::fs::remove_file(repo_dir.join("dir/remove.txt")).expect("delete tracked file");
    std::fs::write(repo_dir.join("dir/keep.txt"), "keep v2\n").expect("update keep");
    let staged_dir = repo
        .stage_paths(&["dir".to_owned()])
        .expect("stage dir with deletion");
    assert!(staged_dir.contains(&"dir/keep.txt".to_owned()));
    assert!(
        staged_dir.contains(&"dir/remove.txt".to_owned()),
        "recursive stage_paths must stage deletion of removed tracked file"
    );
    let _c2 = repo
        .commit(
            "chore: update dir and remove tracked file",
            Some(sig("Bob", "bob@example.com", 1_700_010_100)),
            Some(sig("Bob", "bob@example.com", 1_700_010_100)),
        )
        .expect("commit c2");
    assert!(matches!(repo.read_blob("dir/remove.txt", None), Err(GitError::NotFound(_))));

    // 6. Symbolic ref under refs/tags/ must not panic in tags()
    repo.create_tag(
        "v1.0.0",
        Some(&c1.oid),
        Some("Annotated v1"),
        Some(sig("Alice", "alice@example.com", 1_700_010_200)),
    )
    .expect("create annotated tag");
    std::fs::write(repo.git_dir().join("refs/tags/latest"), "ref: refs/tags/v1.0.0\n")
        .expect("write symbolic tag ref");
    let tags = repo.tags().expect("list tags with symbolic ref");
    let sym_tag = tags
        .iter()
        .find(|t| t.name == "latest")
        .expect("symbolic tag found");
    assert!(sym_tag.is_annotated);
    assert_eq!(sym_tag.target_oid, c1.oid);

    // 7. Merge in progress (MERGE_HEAD present) refuses regular commit
    std::fs::write(repo.git_dir().join("MERGE_HEAD"), format!("{}\n", c1.oid)).expect("write MERGE_HEAD");
    assert!(matches!(
        repo.commit(
            "should fail during merge",
            Some(sig("Alice", "alice@example.com", 1_700_010_300)),
            None
        ),
        Err(GitError::Conflict(_))
    ));
    std::fs::remove_file(repo.git_dir().join("MERGE_HEAD")).expect("remove MERGE_HEAD");

    // 8. Staged rename + worktree edit reports new path in unstaged status
    std::fs::remove_file(repo_dir.join("dir/keep.txt")).expect("remove old keep");
    std::fs::write(repo_dir.join("dir/kept-renamed.txt"), "keep v2\n").expect("write renamed keep");
    repo.stage_paths(&["dir/keep.txt".to_owned(), "dir/kept-renamed.txt".to_owned()])
        .expect("stage rename");
    std::fs::write(repo_dir.join("dir/kept-renamed.txt"), "keep v2\nextra worktree line\n")
        .expect("edit renamed file in worktree");
    let st_rename = repo
        .status(StatusOptions::default())
        .expect("status staged rename + wt edit");
    assert!(
        st_rename
            .unstaged
            .iter()
            .any(|e| e.path == "dir/kept-renamed.txt"),
        "unstaged status must reference renamed target path, got: {:?}",
        st_rename.unstaged
    );
    repo.unstage_paths(&["dir/keep.txt".to_owned(), "dir/kept-renamed.txt".to_owned()])
        .expect("unstage rename");
    std::fs::remove_file(repo_dir.join("dir/kept-renamed.txt")).expect("cleanup renamed");
    std::fs::write(repo_dir.join("dir/keep.txt"), "keep v2\n").expect("restore keep");

    // 9. Unix-specific regressions: symlink safety in diff_working_tree + executable mode-only diff & log
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;

        // Untracked symlink pointing outside repo must NOT read outside file content
        let leak_link = repo_dir.join("leak-link");
        std::os::unix::fs::symlink(&secret_file, &leak_link).expect("create symlink to secret");
        let diff_untracked = repo
            .diff_working_tree(DiffOptions {
                staged: Some(false),
                include_untracked: Some(true),
                ..DiffOptions::default()
            })
            .expect("diff working tree with untracked symlink");
        assert!(
            !diff_untracked.patch.contains("TOP_SECRET_OUTSIDE_CONTENT"),
            "diff_working_tree must never follow untracked symlinks outside workdir"
        );
        assert!(
            diff_untracked.patch.contains("new file mode 120000"),
            "untracked symlink diff must record mode 120000"
        );
        std::fs::remove_file(&leak_link).expect("remove leak link");

        // Mode-only change (chmod +x): detected by diff_working_tree, commit diff, and log(path)
        let keep_path = repo_dir.join("dir/keep.txt");
        let mut perms = std::fs::metadata(&keep_path).expect("meta").permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&keep_path, perms).expect("chmod +x");

        let mode_diff = repo
            .diff_working_tree(DiffOptions {
                staged: Some(false),
                ..DiffOptions::default()
            })
            .expect("unstaged mode-only diff");
        assert_eq!(mode_diff.total_files, 1);
        assert!(mode_diff.patch.contains("old mode 100644"));
        assert!(mode_diff.patch.contains("new mode 100755"));

        repo.stage_paths(&["dir/keep.txt".to_owned()])
            .expect("stage mode change");
        let c_mode = repo
            .commit(
                "chore: mark keep.txt executable",
                Some(sig("Carol", "carol@example.com", 1_700_010_400)),
                Some(sig("Carol", "carol@example.com", 1_700_010_400)),
            )
            .expect("commit mode change");
        let path_log = repo
            .log(LogOptions {
                path: Some("dir/keep.txt".to_owned()),
                ..LogOptions::default()
            })
            .expect("log filtered by mode-changed path");
        assert_eq!(
            path_log.first().map(|c| c.oid.as_str()),
            Some(c_mode.oid.as_str()),
            "log(path) must include mode-only commit"
        );
    }

    // 10. Patch quoting for paths containing newlines
    let quoted_diff = libgit_rs::diff_file_bytes(
        "weird\nname.txt".to_owned(),
        None,
        FileChangeKind::Added,
        None,
        Some(b"hello\n"),
        DiffOptions::default(),
    );
    let first_line = quoted_diff.patch.lines().next().expect("diff header line");
    assert!(
        first_line.contains("\"a/weird\\nname.txt\"") && first_line.contains("\"b/weird\\nname.txt\""),
        "paths with newlines must be C-quoted in unified patch header, got: {first_line}"
    );

    // 11. Round 2: File <-> Directory (D/F) replacement resolves cleanly in index
    std::fs::write(repo_dir.join("df"), "file before dir\n").expect("write df file");
    repo.stage_paths(&["df".to_owned()]).expect("stage df file");
    let _c_df1 = repo
        .commit(
            "feat: add df file",
            Some(sig("Alice", "alice@example.com", 1_700_010_500)),
            Some(sig("Alice", "alice@example.com", 1_700_010_500)),
        )
        .expect("commit df file");
    std::fs::remove_file(repo_dir.join("df")).expect("rm df file");
    std::fs::create_dir_all(repo_dir.join("df")).expect("mkdir df dir");
    std::fs::write(repo_dir.join("df/child.txt"), "inside dir\n").expect("write df/child.txt");
    repo.stage_paths(&["df".to_owned()])
        .expect("stage df dir replacement");
    let _c_df2 = repo
        .commit(
            "feat: replace df file with dir",
            Some(sig("Alice", "alice@example.com", 1_700_010_600)),
            Some(sig("Alice", "alice@example.com", 1_700_010_600)),
        )
        .expect("commit df dir");
    assert_eq!(
        repo.read_blob("df/child.txt", None)
            .expect("read df/child.txt")
            .content,
        "inside dir\n"
    );
    std::fs::remove_dir_all(repo_dir.join("df")).expect("rm df dir");
    std::fs::write(repo_dir.join("df"), "file again\n").expect("write df file again");
    repo.stage_paths(&["df".to_owned()])
        .expect("stage df file replacement");
    let _c_df3 = repo
        .commit(
            "feat: replace df dir back with file",
            Some(sig("Alice", "alice@example.com", 1_700_010_700)),
            Some(sig("Alice", "alice@example.com", 1_700_010_700)),
        )
        .expect("commit df file again");
    assert_eq!(repo.read_blob("df", None).expect("read df file").content, "file again\n");
    assert!(matches!(repo.read_blob("df/child.txt", None), Err(GitError::NotFound(_))));

    // 12. Round 2: CRLF normalization via .gitattributes (`text eol=crlf`)
    std::fs::write(repo_dir.join(".gitattributes"), "*.crlf text eol=crlf\n").expect("write .gitattributes");
    std::fs::write(repo_dir.join("sample.crlf"), "line1\r\nline2\r\n").expect("write sample.crlf");
    repo.stage_paths(&[".gitattributes".to_owned(), "sample.crlf".to_owned()])
        .expect("stage crlf file");
    let _c_crlf = repo
        .commit(
            "feat: add crlf normalized file",
            Some(sig("Alice", "alice@example.com", 1_700_010_800)),
            Some(sig("Alice", "alice@example.com", 1_700_010_800)),
        )
        .expect("commit crlf file");
    assert_eq!(
        repo.read_blob("sample.crlf", None)
            .expect("read crlf blob")
            .content,
        "line1\nline2\n",
        "text eol=crlf file must be stored as LF in git ODB"
    );
    let clean_crlf_diff = repo
        .diff_working_tree(DiffOptions::default())
        .expect("diff clean crlf worktree");
    assert_eq!(
        clean_crlf_diff.total_files, 0,
        "clean CRLF checkout under .gitattributes must produce empty unstaged diff"
    );

    // 13. Round 2: Staging a FIFO must fail immediately without blocking
    #[cfg(unix)]
    {
        let fifo_path = repo_dir.join("test.fifo");
        if std::process::Command::new("mkfifo")
            .arg(&fifo_path)
            .status()
            .is_ok_and(|s| s.success())
        {
            assert!(
                matches!(repo.stage_paths(&["test.fifo".to_owned()]), Err(GitError::InvalidArgument(_))),
                "staging a FIFO must immediately return InvalidArgument"
            );
            let _ = std::fs::remove_file(&fifo_path);
        }
    }
}

#[cfg(feature = "gix")]
#[test]
fn round1_bug_regressions_gix() {
    assert_round1_bug_regressions(GitBackend::Gix);

    // Verify corrupt .git/index is NOT silently treated as an empty index in gix
    let tmp = tempfile::tempdir().expect("tempdir");
    let repo_dir = tmp.path().join("corrupt-idx");
    let repo = GitRepo::init_with_backend(&repo_dir, false, GitBackend::Gix).expect("init");
    std::fs::write(repo_dir.join("a.txt"), "hello\n").expect("write a.txt");
    repo.stage_paths(&["a.txt".to_owned()]).expect("stage a.txt");
    std::fs::write(repo.git_dir().join("index"), b"CORRUPT_INDEX_DATA").expect("corrupt index");
    assert!(
        matches!(repo.stage_paths(&["a.txt".to_owned()]), Err(GitError::Git(_))),
        "corrupt index must fail instead of silently resetting to empty index"
    );
    assert!(
        matches!(repo.diff_working_tree(DiffOptions::default()), Err(GitError::Git(_))),
        "corrupt index must fail diff_working_tree"
    );
}

#[cfg(feature = "libgit2")]
#[test]
fn round1_bug_regressions_libgit2() {
    assert_round1_bug_regressions(GitBackend::Libgit2);
}

#[cfg(all(feature = "gix", feature = "libgit2"))]
#[test]
fn submodule_gitlink_unstaged_diff_and_unstage_preserved() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let repo_dir = tmp.path().join("submod-repo");
    let repo_lg2 = GitRepo::init_with_backend(&repo_dir, false, GitBackend::Libgit2).expect("init");
    let repo_gix = GitRepo::open_with_backend(&repo_dir, GitBackend::Gix).expect("open gix");

    // Seed a real gitlink (mode 160000) directly in the index and commit via git2
    let raw = git2::Repository::open(&repo_dir).expect("raw open");
    let fake_sub_oid = git2::Oid::from_str("1111111111111111111111111111111111111111").expect("oid");
    let fake_sub_oid_v2 = git2::Oid::from_str("2222222222222222222222222222222222222222").expect("oid2");
    std::fs::write(repo_dir.join("README.md"), "root\n").expect("write readme");
    let mut index = raw.index().expect("index");
    index
        .add_path(std::path::Path::new("README.md"))
        .expect("add readme");
    index
        .add(&git2::IndexEntry {
            ctime: git2::IndexTime::new(0, 0),
            mtime: git2::IndexTime::new(0, 0),
            dev: 0,
            ino: 0,
            mode: 0o160000,
            uid: 0,
            gid: 0,
            file_size: 0,
            id: fake_sub_oid,
            flags: 0,
            flags_extended: 0,
            path: b"vendor/sub".to_vec(),
        })
        .expect("add gitlink");
    index.write().expect("write index");

    let c1 = repo_lg2
        .commit(
            "feat: add submodule gitlink",
            Some(sig("Alice", "alice@example.com", 1_700_020_000)),
            Some(sig("Alice", "alice@example.com", 1_700_020_000)),
        )
        .expect("commit with gitlink");
    assert!(!c1.oid.is_empty());

    // 1. Unstaged diff_working_tree must succeed on both backends even with a submodule present
    std::fs::write(repo_dir.join("README.md"), "root modified\n").expect("edit readme");
    let gix_diff = repo_gix
        .diff_working_tree(DiffOptions::default())
        .expect("gix unstaged diff with submodule");
    let lg2_diff = repo_lg2
        .diff_working_tree(DiffOptions::default())
        .expect("lg2 unstaged diff with submodule");
    assert_eq!(gix_diff.total_files, 1);
    assert_eq!(gix_diff, lg2_diff);

    // 2. Stage an updated gitlink OID and then unstage_paths: must restore HEAD's 160000 entry!
    for repo in [&repo_gix, &repo_lg2] {
        let mut idx = raw.index().expect("reopen index");
        idx.add(&git2::IndexEntry {
            ctime: git2::IndexTime::new(0, 0),
            mtime: git2::IndexTime::new(0, 0),
            dev: 0,
            ino: 0,
            mode: 0o160000,
            uid: 0,
            gid: 0,
            file_size: 0,
            id: fake_sub_oid_v2,
            flags: 0,
            flags_extended: 0,
            path: b"vendor/sub".to_vec(),
        })
        .expect("update gitlink");
        idx.write().expect("write updated index");

        repo.unstage_paths(&["vendor/sub".to_owned()])
            .expect("unstage gitlink");
        let fresh = git2::Repository::open(&repo_dir).expect("reopen repo after unstage");
        let idx_after = fresh.index().expect("index after unstage");
        let restored = idx_after
            .get_path(std::path::Path::new("vendor/sub"), 0)
            .expect("submodule gitlink must remain in index after unstage");
        assert_eq!(restored.mode, 0o160000);
        assert_eq!(restored.id, fake_sub_oid);
    }
}
