# libgit-rs

Dual-backend Rust Git engine (`libgit-rs`) and Native Shell (`nshm`) module ([`nsh-git`](./crates/nsh-git)) powered by [`gix`](https://github.com/GitoxideLabs/gitoxide) (`gitoxide`), vendored [`libgit2`](https://libgit2.org/) (`git2`), and [`imara-diff`](https://github.com/pascalkuthe/imara-diff).

Zero external `git` binary, zero OpenSSL, and `#![forbid(unsafe_code)]` across the workspace.

## Workspace Layout

| Crate | Path | Description |
| --- | --- | --- |
| `libgit-rs` | `.` | Dual-backend Git repository, DAG, status, blame, staging, committing, and structured diff library (`default = ["gix"]`, zero `nsh-core` dependency by default; optional `libgit2` and `nsh` features). |
| `nsh-git` | `crates/nsh-git` | Native Shell (`nshm`) wrapper (`default = ["nsh", "gix", "libgit2"]`) re-exporting `libgit-rs` and exposing capability-sandboxed `Git` and `GitRepo` bindings under `"nsh-git"`. |

## Dual Backends (`gix` + `libgit2`)

`libgit-rs` and `nsh-git` support selecting a backend per repository handle via `GitBackend` (`"auto" | "gix" | "libgit2"`):

- **`gix`** (pure-Rust `gitoxide`, default for `libgit-rs` and `Auto` when enabled): zero C dependencies.
- **`libgit2`** (vendored `git2` with `default-features = false, features = ["vendored-libgit2"]`): full local Git compatibility with zero OpenSSL/libssh2 linking requirements.
- **`imara-diff`**: shared structured diff engine used by both backends for identical hunks, line numbers, and unified patches.

Query compiled backends via `engine_info()` / `Git.engineInfo()` (`availableBackends`, `defaultBackend`, `gixVersion`, `libgit2Version`), and inspect a handle's active backend via `repo.backend()`.

## Capabilities

- **Repository Lifecycle & Info**: `init(path, bare?, backend?)`, `open(path, backend?)`, `discover(path, backend?)`, `backend()`, `info()`
- **Working Tree & Index Status**: `status(options?)` with staged, unstaged, untracked entries and summary counts
- **Commit Graph (DAG) & History**: `log(options?)` (`rev`, `limit`, `skip`, `path`), `showCommit(rev)`
- **Refs, Remotes, Worktrees & Config**: `branches()`, `createBranch(name, target?)`, `deleteBranch(name)`, `tags()`, `createTag(name, target?, message?, tagger?)`, `remotes()`, `worktrees()`, `configGet(key)`
- **Tree, Blob & Blame**: `listTree(rev?, subdir?)`, `readBlob(path, rev?)` (UTF-8 or Base64 + binary detection), `blame(path, rev?)`
- **Structured Diff Engine (`imara-diff`)**: `diffText(oldText, newText, options?)`, `diffCommits(fromRev, toRev, options?)`, `diffWorkingTree(options?)` — returns structured hunks/lines plus Git-compatible unified patches directly consumable by NSH `DiffView`
- **Write Operations**: `stagePaths(paths)`, `unstagePaths(paths)`, `commit(message, author?, committer?)`

## Standalone Rust Usage (`libgit-rs`)

```toml
[dependencies]
# Pure-Rust gix backend by default; add features = ["gix", "libgit2"] for both
libgit-rs = "0.1"
```

```rust
use libgit_rs::{DiffOptions, GitBackend, GitRepo, LogOptions, StatusOptions, diff_text};

let repo = GitRepo::discover_with_backend(".", GitBackend::Auto)?;
let info = repo.info()?;
let status = repo.status(StatusOptions::default())?;
let log = repo.log(LogOptions { limit: Some(10), ..Default::default() })?;
let patch = diff_text("old\n", "new\n", DiffOptions::default());
```

## Native Shell Capability Security (`nsh-git`)

All filesystem-backed operations in `nsh-git` enforce `nsh_core::access::Access` with canonicalized path resolution, traversal rejection, and symlink escape protection:

- `capabilities.fs.read`: required for `open`, `discover` (checked on both input path and discovered repository root), `info`, `status`, `log`, `showCommit`, `branches`, `tags`, `remotes`, `worktrees`, `configGet`, `listTree`, `readBlob`, `blame`, `diffCommits`, and `diffWorkingTree`.
- `capabilities.fs.write`: required for `init`, `stagePaths`, `unstagePaths`, `commit`, `createBranch`, `deleteBranch`, and `createTag`.

Example `nsh.json` capability declaration:

```json
{
  "capabilities": {
    "windows": true,
    "fs": {
      "read": ["${dataDir}"],
      "write": ["${dataDir}"]
    }
  },
  "dependencies": {
    "nsh-git": "^0.1.0"
  }
}
```

## TSX Usage

```tsx
import { DiffView } from "nsh/base";
import { Git } from "nsh-git";

const engine = Git.engineInfo();
const repo = Git.open("${dataDir}/my-repo", "libgit2"); // or "gix" / "auto"
const info = repo.info();
const commits = repo.log({ limit: 20 });
const diff = repo.diffWorkingTree({ staged: false });

// Pass `diff.patch` directly into NSH's DiffView
<DiffView patch={diff.patch} layout="unified" />;
```

See [`crates/nsh-git/examples/git-inspector/`](./crates/nsh-git/examples/git-inspector) for a complete runnable TSX Git workbench verified headless via `nsh-testing`.

## Development & Verification

```bash
devenv shell
taplo format --check
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo clippy -p libgit-rs --no-default-features --features gix --all-targets -- -D warnings
cargo clippy -p libgit-rs --no-default-features --features libgit2 --all-targets -- -D warnings
cargo clippy -p libgit-rs --features gix,libgit2 --all-targets -- -D warnings
cargo clippy -p nsh-git --no-default-features --features gix --all-targets -- -D warnings
cargo clippy -p nsh-git --no-default-features --features libgit2 --all-targets -- -D warnings
cargo test --workspace
cargo test -p libgit-rs --no-default-features --features gix
cargo test -p libgit-rs --no-default-features --features libgit2
cargo test -p libgit-rs --features gix,libgit2
cargo test -p nsh-git --no-default-features --features gix
cargo test -p nsh-git --no-default-features --features libgit2
RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps
cargo publish --workspace --dry-run --allow-dirty
```

## License

Licensed under the [Apache License, Version 2.0](./LICENSE-APACHE).
