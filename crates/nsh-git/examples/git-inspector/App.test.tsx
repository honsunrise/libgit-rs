import process from "process";
import { expect, open, test } from "nsh/test";

const hostPlatform =
  process.platform === "macos" || process.platform === "windows" || process.platform === "linux"
    ? process.platform
    : "linux";

test("initializes Git workbench, inspects status/DAG/refs/blame/diff, and switches between gix and libgit2", async () => {
  const app = await open("./App.tsx", { platform: hostPlatform, width: 1120, height: 760 });

  await app.waitFor("text:Dual-Backend Git Inspector");
  expect(
    app.texts().some((line) => line.includes("Engine: libgit-rs") && line.includes("gix, libgit2")),
  ).toBe(true);

  // Bootstrap real repo via default backend (gix)
  await app.press("Initialize Demo Repo");
  await app.waitUntil(
    () =>
      app
        .texts()
        .some((line) => line.includes("Backend: gix") && line.includes("Commits: 2 · Branches: 2 · Tags: 1")),
    { timeout: 10_000 },
  );
  // KPI strip cards visible on Overview & Status tab
  expect(app.texts().includes("Active Backend")).toBe(true);
  expect(app.texts().includes("Changed Files")).toBe(true);
  expect(app.texts().includes("Working Tree Status")).toBe(true);

  // Exercise live working-tree edit -> stage -> commit composer on Overview & Status tab
  await app.press("Edit Demo File");
  await app.waitUntil(
    () => app.texts().some((line) => line.includes("MODIFIED · modified")),
    { timeout: 5_000 },
  );
  await app.press("Stage All");
  await app.waitUntil(
    () => app.texts().some((line) => line.includes("STAGED · modified")),
    { timeout: 5_000 },
  );
  await app.press("Commit Staged");
  await app.waitUntil(
    () => app.texts().some((line) => line.includes("Backend: gix") && line.includes("Commits: 3 ·")),
    { timeout: 10_000 },
  );

  // Inspect Commit Graph DAG timeline
  await app.press("Commit Graph");
  await app.waitUntil(
    () =>
      app.texts().some((line) => line === "feat: stage and commit from workbench") &&
      app.texts().some((line) => line === "feat: add excited mode to greeter") &&
      app.texts().some((line) => line === "feat: initial greeter module"),
    { timeout: 5_000 },
  );

  // Inspect Structured Diff hunks & DiffView toggle
  await app.press("Structured Diff");
  await app.waitUntil(
    () => app.texts().some((line) => line.startsWith("Changed files: 1 (+")),
    { timeout: 5_000 },
  );
  expect(app.texts().some((line) => line.startsWith("@@ -"))).toBe(true);
  await app.press("Unified DiffView");
  await app.waitUntil(
    () => app.texts().some((line) => line.startsWith("Changed files: 1 (+")),
    { timeout: 5_000 },
  );

  // Inspect multi-commit Blame Viewer
  await app.press("Blame Viewer");
  await app.waitUntil(
    () =>
      app.texts().some((line) => line.includes("Bob (")) &&
      app.texts().some((line) => line.includes("Alice (")),
    { timeout: 5_000 },
  );

  // Inspect Branches, Tags, and Worktrees
  await app.press("Refs & Worktrees");
  await app.waitUntil(
    () =>
      app.texts().some((line) => line.includes("release/v1 (local)")) &&
      app.texts().some((line) => line.includes("v0.1.0 (annotated)")),
    { timeout: 5_000 },
  );

  // Switch active backend to libgit2 and verify full read & write parity
  await app.press("Commit Graph");
  await app.press("Backend: libgit2");
  await app.waitUntil(
    () =>
      app
        .texts()
        .some((line) => line.includes("Backend: libgit2") && line.includes("Commits: 3 · Branches: 2 · Tags: 1")),
    { timeout: 10_000 },
  );

  // Create a live 4th commit using libgit2
  await app.press("Create Live Commit");
  await app.waitUntil(
    () => app.texts().some((line) => line.includes("Backend: libgit2") && line.includes("Commits: 4 ·")),
    { timeout: 10_000 },
  );
  expect(app.texts().some((line) => line === "chore: revision 4")).toBe(true);

  // Switch back to gix and verify it sees the commit written by libgit2
  await app.press("Backend: gix");
  await app.waitUntil(
    () => app.texts().some((line) => line.includes("Backend: gix") && line.includes("Commits: 4 ·")),
    { timeout: 10_000 },
  );
  expect(app.texts().some((line) => line === "chore: revision 4")).toBe(true);
});
