//! Zero-mock integration tests for the `nsh-git` NSH module wrapper.
//!
//! Verifies re-exported `libgit-rs` APIs (`gix` + `libgit2`), NSH capability sandboxing
//! (`capabilities.fs.read`, `capabilities.fs.write`, `discover()` parent escape prevention,
//! path traversal & symlink escape blocking), dual-backend switching, and generated TypeScript
//! declarations.

use nsh_git::{DiffOptions, diff_text, engine_info};
#[cfg(any(feature = "gix", feature = "libgit2"))]
use nsh_git::{GitBackend, GitRepo, SignatureInput};

#[test]
fn reexported_libgit_rs_engine_works_standalone() {
    let info = engine_info();
    assert_eq!(info.name, "libgit-rs");
    assert_eq!(info.diff_engine, "imara-diff");

    let d = diff_text("line1\nline2\n", "line1\nline2-mod\nline3\n", DiffOptions::default());
    assert_eq!(d.additions, 2);
    assert_eq!(d.deletions, 1);

    #[cfg(any(feature = "gix", feature = "libgit2"))]
    {
        for backend in info.available_backends {
            let tmp = tempfile::tempdir().expect("tempdir");
            let repo = GitRepo::init_with_backend(tmp.path().join("r"), false, backend).expect("init");
            assert_eq!(repo.backend(), backend);
            std::fs::write(tmp.path().join("r/hello.txt"), "hello\n").expect("write");
            repo.stage_paths(&["hello.txt".to_owned()]).expect("stage");
            let commit = repo
                .commit(
                    "feat: standalone check",
                    Some(SignatureInput {
                        name: "Tester".to_owned(),
                        email: "tester@example.com".to_owned(),
                        timestamp: Some(1_700_000_000),
                        offset_seconds: Some(0),
                    }),
                    None,
                )
                .expect("commit");
            assert_eq!(repo.info().expect("info").head_commit, Some(commit.oid));
        }

        let tmp_auto = tempfile::tempdir().expect("tempdir auto");
        let auto_repo = GitRepo::init_with_backend(tmp_auto.path().join("a"), false, GitBackend::Auto)
            .expect("init auto");
        assert_eq!(Some(auto_repo.backend()), info.default_backend);
    }
}

#[cfg(all(feature = "nsh", any(feature = "gix", feature = "libgit2")))]
mod nsh_sandbox_tests {
    use std::path::Path;
    use std::sync::Arc;

    use nsh_core::access::{Access, Capabilities, FileGrants, TrustedPaths};
    use nsh_core::element::{Quotas, System, codes, declarations};
    use nsh_git::{
        DiffOptions, Git, GitBackend, LogOptions, NshGitRepo, SignatureInput, StatusOptions,
        authorize_git_path,
    };

    fn make_restricted_system(root: &Path, read: Vec<&str>, write: Vec<&str>) -> System {
        let mut declared = Capabilities::default();
        declared.fs = FileGrants::default();
        declared.fs.read = read.into_iter().map(str::to_owned).collect();
        declared.fs.write = write.into_iter().map(str::to_owned).collect();

        let mut paths = TrustedPaths::default();
        paths.plugin_dir = Some(root.to_path_buf());
        paths.home_dir = Some(root.to_path_buf());
        paths.cache_dir = Some(root.join("cache"));

        System::new(
            Arc::new(Access {
                declared,
                granted: None,
            }),
            Some(root.join("data")),
            paths,
            Quotas::default(),
        )
    }

    fn test_sig() -> SignatureInput {
        SignatureInput {
            name: "Sandbox Tester".to_owned(),
            email: "sandbox@example.com".to_owned(),
            timestamp: Some(1_700_000_500),
            offset_seconds: Some(0),
        }
    }

    #[test]
    fn capability_enforcement_guards_read_write_discover_and_symlinks() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let data_dir = tmp.path().join("data");
        let outside_dir = tmp.path().join("outside");
        std::fs::create_dir_all(&data_dir).expect("mkdir data");
        std::fs::create_dir_all(&outside_dir).expect("mkdir outside");

        let sys_ro = make_restricted_system(tmp.path(), vec!["${dataDir}"], vec![]);
        let sys_rw = make_restricted_system(tmp.path(), vec!["${dataDir}"], vec!["${dataDir}"]);

        // 1. init requires fs.write (denied with fs.read only)
        let init_denied = Git::init("${dataDir}/repo".to_owned(), None, None, sys_ro.clone());
        assert!(init_denied.is_err(), "init must fail without fs.write");

        let err = authorize_git_path(&sys_ro, "${dataDir}/repo", true).expect_err("must deny write");
        assert_eq!(err.code(), codes::ACCESS_DENIED);

        // 2. init + stage + commit + branch + tag succeed with fs.write
        let repo_rw = Git::init("${dataDir}/repo".to_owned(), Some(false), None, sys_rw.clone())
            .expect("init inside dataDir");
        assert_eq!(Some(repo_rw.backend()), Git::engine_info().default_backend);
        std::fs::create_dir_all(data_dir.join("repo/sub")).expect("mkdir sub");
        std::fs::write(data_dir.join("repo/sub/app.ts"), "export const v = 1;\n").expect("write app.ts");

        repo_rw
            .stage_paths(vec!["sub/app.ts".to_owned()], sys_rw.clone())
            .expect("stage with write");
        let c1 = repo_rw
            .commit(
                "feat: initial sandbox commit".to_owned(),
                Some(test_sig()),
                None,
                sys_rw.clone(),
            )
            .expect("commit with write");
        repo_rw
            .create_branch("dev".to_owned(), None, sys_rw.clone())
            .expect("create branch with write");
        repo_rw
            .create_tag(
                "v1.0.0".to_owned(),
                None,
                Some("first tag".to_owned()),
                Some(test_sig()),
                sys_rw.clone(),
            )
            .expect("create tag with write");

        // 3. Reopen with read-only system across every compiled backend:
        //    all read operations work, all write operations are denied
        for backend in Git::engine_info().available_backends {
            let repo_ro = Git::open("${dataDir}/repo".to_owned(), Some(backend), sys_ro.clone())
                .expect("open read-only");
            assert_eq!(repo_ro.backend(), backend);
            assert_eq!(repo_ro.info(sys_ro.clone()).expect("info").head_commit, Some(c1.oid.clone()));
            assert!(
                repo_ro
                    .status(Some(StatusOptions::default()), sys_ro.clone())
                    .expect("status")
                    .is_clean
            );
            assert_eq!(
                repo_ro
                    .log(Some(LogOptions::default()), sys_ro.clone())
                    .expect("log")
                    .len(),
                1
            );
            assert_eq!(repo_ro.branches(sys_ro.clone()).expect("branches").len(), 2);
            assert_eq!(repo_ro.tags(sys_ro.clone()).expect("tags").len(), 1);
            assert_eq!(
                repo_ro
                    .read_blob("sub/app.ts".to_owned(), None, sys_ro.clone())
                    .expect("blob")
                    .encoding,
                "utf8"
            );
            assert_eq!(
                repo_ro
                    .blame("sub/app.ts".to_owned(), None, sys_ro.clone())
                    .expect("blame")
                    .len(),
                1
            );
            assert_eq!(
                repo_ro
                    .diff_working_tree(Some(DiffOptions::default()), sys_ro.clone())
                    .expect("diff working tree")
                    .total_files,
                0
            );

            assert!(
                repo_ro
                    .stage_paths(vec!["sub/app.ts".to_owned()], sys_ro.clone())
                    .is_err()
            );
            assert!(
                repo_ro
                    .unstage_paths(vec!["sub/app.ts".to_owned()], sys_ro.clone())
                    .is_err()
            );
            assert!(
                repo_ro
                    .commit("blocked".to_owned(), Some(test_sig()), None, sys_ro.clone())
                    .is_err()
            );
            assert!(
                repo_ro
                    .create_branch("blocked".to_owned(), None, sys_ro.clone())
                    .is_err()
            );
            assert!(repo_ro.delete_branch("dev".to_owned(), sys_ro.clone()).is_err());
            assert!(
                repo_ro
                    .create_tag("blocked".to_owned(), None, None, None, sys_ro.clone())
                    .is_err()
            );
        }

        // 4. discover works within granted root, and blocks upward discovery outside granted root
        for backend in Git::engine_info().available_backends {
            let discovered_ok =
                Git::discover("${dataDir}/repo/sub".to_owned(), Some(backend), sys_ro.clone())
                    .expect("discover inside dataDir");
            assert_eq!(discovered_ok.backend(), backend);
            assert_eq!(
                discovered_ok.info(sys_ro.clone()).expect("info").head_commit,
                Some(c1.oid.clone())
            );
        }

        // Create a git repository in tmp.path() OUTSIDE dataDir, and try discovering from a granted subdir inside it
        let outer_repo_dir = tmp.path().join("outer-repo");
        let granted_child = outer_repo_dir.join("child");
        let _outer = nsh_git::GitRepo::init(&outer_repo_dir, false).expect("init outer repo");
        std::fs::create_dir_all(&granted_child).expect("mkdir granted child");
        let sys_child_only = make_restricted_system(tmp.path(), vec!["${homeDir}/outer-repo/child"], vec![]);
        for backend in Git::engine_info().available_backends {
            assert!(
                Git::discover(
                    "${homeDir}/outer-repo/child".to_owned(),
                    Some(backend),
                    sys_child_only.clone()
                )
                .is_err(),
                "discover ({backend:?}) must refuse parent repo outside granted fs.read root"
            );
        }

        // 5. Path traversal and symlink escape checks
        assert!(authorize_git_path(&sys_rw, "${dataDir}/../outside", false).is_err());
        assert!(authorize_git_path(&sys_rw, "../outside", false).is_err());
        assert!(
            NshGitRepo::open(outside_dir.display().to_string(), Some(GitBackend::Auto), sys_rw.clone())
                .is_err()
        );

        #[cfg(unix)]
        {
            let link_path = data_dir.join("escape-link");
            std::os::unix::fs::symlink(&outside_dir, &link_path).expect("create symlink");
            assert!(
                authorize_git_path(&sys_rw, "${dataDir}/escape-link", false).is_err(),
                "symlink escaping granted root must be denied"
            );
            assert!(
                authorize_git_path(&sys_rw, "${dataDir}/escape-link/nested", true).is_err(),
                "nested path under escaping symlink must be denied"
            );
        }

        // 6. NSH sandbox regressions: local-only configGet/remotes (no [include] escape),
        //    linked worktree external commondir denial, objects/info/alternates denial,
        //    symlinked .git/config denial, .git pointer swap denial, and read-only staged diff.
        let outside_cfg = outside_dir.join("host-secret.gitconfig");
        std::fs::write(
            &outside_cfg,
            "[user]\n\tname = Outside Secret User\n[remote \"leaked\"]\n\turl = https://token@secret.example.com/repo.git\n",
        )
        .expect("write outside cfg");
        let local_cfg = data_dir.join("repo/.git/config");
        let mut cfg_body = std::fs::read_to_string(&local_cfg).expect("read local config");
        cfg_body.push_str(&format!(
            "\n[include]\n\tpath = {}\n[core]\n\tsandboxMarker = local-ok\n[remote \"origin\"]\n\turl = https://example.com/local.git\n",
            outside_cfg.display()
        ));
        std::fs::write(&local_cfg, cfg_body).expect("write local config with include");

        for backend in Git::engine_info().available_backends {
            let repo_ro = Git::open("${dataDir}/repo".to_owned(), Some(backend), sys_ro.clone())
                .expect("open repo for config check");
            assert_eq!(
                repo_ro
                    .config_get("core.sandboxMarker".to_owned(), sys_ro.clone())
                    .expect("read local key"),
                Some("local-ok".to_owned())
            );
            assert_eq!(
                repo_ro
                    .config_get("user.name".to_owned(), sys_ro.clone())
                    .expect("config_get must ignore external [include]"),
                None,
                "config_get ({backend:?}) must not follow [include] outside repository"
            );
            let local_remotes = repo_ro.remotes(sys_ro.clone()).expect("read local remotes");
            assert_eq!(local_remotes.len(), 1);
            assert_eq!(local_remotes[0].name, "origin");
            assert!(
                !local_remotes.iter().any(|r| r.name == "leaked"),
                "remotes ({backend:?}) must not leak external [include] remotes"
            );
            // Staged diff with fs.read only must succeed without writing objects
            let _ = repo_ro
                .diff_working_tree(
                    Some(DiffOptions {
                        staged: Some(true),
                        ..DiffOptions::default()
                    }),
                    sys_ro.clone(),
                )
                .expect("read-only staged diff");
        }

        // Linked worktree inside dataDir whose commondir points to outside_dir must be denied
        let outside_main = outside_dir.join("secret-main");
        let _outside_repo = nsh_git::GitRepo::init(&outside_main, false).expect("init outside main");
        let sneaky_wt = data_dir.join("sneaky-wt");
        let sneaky_gitdir = data_dir.join("sneaky-wt-gitdir");
        std::fs::create_dir_all(&sneaky_wt).expect("mkdir sneaky wt");
        std::fs::create_dir_all(&sneaky_gitdir).expect("mkdir sneaky gitdir");
        std::fs::write(sneaky_wt.join(".git"), format!("gitdir: {}\n", sneaky_gitdir.display()))
            .expect("write .git file");
        std::fs::write(sneaky_gitdir.join("HEAD"), "ref: refs/heads/main\n").expect("write HEAD");
        std::fs::write(
            sneaky_gitdir.join("commondir"),
            format!("{}\n", outside_main.join(".git").display()),
        )
        .expect("write external commondir");
        std::fs::write(sneaky_gitdir.join("gitdir"), format!("{}\n", sneaky_wt.join(".git").display()))
            .expect("write gitdir backpointer");

        for backend in Git::engine_info().available_backends {
            assert!(
                Git::open("${dataDir}/sneaky-wt".to_owned(), Some(backend), sys_ro.clone()).is_err(),
                "open ({backend:?}) must refuse linked worktree whose commondir escapes fs.read"
            );
        }

        // objects/info/alternates pointing outside granted root must be denied
        let alt_repo_dir = data_dir.join("alt-repo");
        let _alt_init = nsh_git::GitRepo::init(&alt_repo_dir, false).expect("init alt repo");
        std::fs::create_dir_all(alt_repo_dir.join(".git/objects/info")).expect("mkdir objects/info");
        std::fs::write(
            alt_repo_dir.join(".git/objects/info/alternates"),
            format!("{}\n", outside_main.join(".git/objects").display()),
        )
        .expect("write alternates");
        for backend in Git::engine_info().available_backends {
            assert!(
                Git::open("${dataDir}/alt-repo".to_owned(), Some(backend), sys_ro.clone()).is_err(),
                "open ({backend:?}) must deny repo with objects/info/alternates escaping fs.read"
            );
        }

        // Post-open `.git` pointer swap to an outside repository must be rejected by libgit2 handle
        let swap_wt = data_dir.join("swap-wt");
        let swap_gitdir = data_dir.join("swap-gitdir");
        std::fs::create_dir_all(&swap_wt).expect("mkdir swap wt");
        let _swap_bare = nsh_git::GitRepo::init(&swap_gitdir, true).expect("init swap gitdir");
        std::fs::write(
            swap_gitdir.join("config"),
            "[core]\n\trepositoryformatversion = 0\n\tbare = false\n",
        )
        .expect("set non-bare swap gitdir");
        std::fs::write(swap_wt.join(".git"), format!("gitdir: {}\n", swap_gitdir.display()))
            .expect("write initial .git pointer");
        for backend in Git::engine_info().available_backends {
            let handle = Git::open("${dataDir}/swap-wt".to_owned(), Some(backend), sys_rw.clone())
                .expect("open swap-wt");
            std::fs::write(
                swap_wt.join(".git"),
                format!("gitdir: {}\n", outside_main.join(".git").display()),
            )
            .expect("swap .git pointer to outside repo");
            if backend == GitBackend::Libgit2 {
                assert!(
                    handle.info(sys_rw.clone()).is_err(),
                    "libgit2 handle must refuse operations after .git pointer swap"
                );
            }
            std::fs::write(swap_wt.join(".git"), format!("gitdir: {}\n", swap_gitdir.display()))
                .expect("restore .git pointer");
        }

        // Symlinked `.git/config` pointing outside granted root must be denied
        #[cfg(unix)]
        {
            let sym_cfg_repo = data_dir.join("sym-cfg-repo");
            let _ = nsh_git::GitRepo::init(&sym_cfg_repo, false).expect("init sym-cfg-repo");
            let cfg_file = sym_cfg_repo.join(".git/config");
            std::fs::remove_file(&cfg_file).expect("rm config");
            std::os::unix::fs::symlink(&outside_cfg, &cfg_file).expect("symlink config outside");
            for backend in Git::engine_info().available_backends {
                assert!(
                    Git::open("${dataDir}/sym-cfg-repo".to_owned(), Some(backend), sys_ro.clone()).is_err(),
                    "open ({backend:?}) must deny repo with symlinked .git/config outside fs.read"
                );
            }
        }
    }

    #[test]
    fn typescript_declarations_export_git_and_gitrepo_api() {
        let ui_set = nsh_git::registry();
        let dts = declarations(&ui_set, &[]);
        for symbol in [
            "Git",
            "GitRepo",
            "GitBackend",
            "engineInfo",
            "availableBackends",
            "defaultBackend",
            "backend",
            "diffText",
            "init",
            "open",
            "discover",
            "info",
            "status",
            "log",
            "showCommit",
            "branches",
            "createBranch",
            "deleteBranch",
            "tags",
            "createTag",
            "remotes",
            "worktrees",
            "configGet",
            "listTree",
            "readBlob",
            "blame",
            "diffCommits",
            "diffWorkingTree",
            "stagePaths",
            "unstagePaths",
            "commit",
            "RepoInfo",
            "StatusSummary",
            "CommitInfo",
            "CommitDetail",
            "BlameHunk",
            "DiffResult",
            "TextDiffResult",
        ] {
            assert!(dts.contains(symbol), "declarations must export `{symbol}`:\n{dts}");
        }
    }
}
