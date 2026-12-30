import { mkdir, writeFile } from "fs/promises";
import process from "process";
import { computed, mount, platform, Scroll, signal, Text, View, windowSize } from "nsh";
import { DiffView, Input } from "nsh/base";
import { Window } from "nsh/desktop";
import {
  Git,
  type BlameHunk,
  type BranchInfo,
  type CommitDetail,
  type CommitInfo,
  type DiffHunk,
  type DiffLine,
  type DiffResult,
  type FileChangeKind,
  type FileDiff,
  type GitBackend,
  type GitRepo,
  type RemoteInfo,
  type RepoInfo,
  type StatusEntry,
  type StatusSummary,
  type TagInfo,
  type WorktreeInfo,
} from "nsh-git";
import {
  Badge,
  type BadgeTone,
  EmptyState,
  KeyValueRow,
  KpiCard,
  MeterBar,
  NavItem,
  PillButton,
  SectionCard,
} from "./components";

type WorkbenchTab = "overview" | "commits" | "refs" | "blame" | "diff";
type DiffScope = "commit" | "unstaged" | "staged";
type DiffRenderMode = "structured" | "unified";

const REPO_ROOT = process.dataDir ? "${dataDir}/demo-repo" : "${pluginDir}/demo-repo";

async function ensureDir(path: string): Promise<void> {
  try {
    await mkdir(path, { recursive: true });
  } catch (err) {
    const code =
      err && typeof err === "object" && "code" in err ? String((err as { code?: unknown }).code) : "";
    if (code !== "EEXIST") {
      throw err;
    }
  }
}

function changeTone(kind: FileChangeKind): BadgeTone {
  switch (kind) {
    case "added":
      return "good";
    case "deleted":
    case "conflicted":
      return "danger";
    case "renamed":
    case "copied":
      return "accent";
    default:
      return "warn";
  }
}

function formatTimestamp(ts: number): string {
  const date = new Date(ts * 1000);
  if (Number.isNaN(date.getTime())) {
    return `${ts}`;
  }
  return date.toISOString().slice(0, 16).replace("T", " ") + " UTC";
}

function padLineNumber(num?: number | null): string {
  if (num === undefined || num === null) {
    return "   ";
  }
  return String(num).padStart(3, " ");
}

function OverviewStatusTab(props: {
  info: RepoInfo;
  status: StatusSummary;
  commits: CommitInfo[];
  branches: BranchInfo[];
  tags: TagInfo[];
  backend: GitBackend;
  diffEngine: string;
  commitMessage: string;
  onCommitMessageChange: (value: string) => void;
  onStageFile: (path: string) => void;
  onUnstageFile: (path: string) => void;
  onStageAll: () => void;
  onCreateWorktreeEdit: () => void;
  onCommitStaged: () => void;
  onCreateLiveCommit: () => void;
}) {
  const totalChanged =
    props.status.stagedCount + props.status.unstagedCount + props.status.untrackedCount;
  const stagedPct = totalChanged > 0 ? (props.status.stagedCount / totalChanged) * 100 : 100;
  const latestCommit = props.commits[0];

  return (
    <View class="gap-4">
      <View class="rounded-xl border border-border bg-card p-5 gap-3">
        <View class="flex-row flex-wrap items-center justify-between gap-2">
          <View class="gap-1 flex-1 min-w-[200px]">
            <Text class="text-lg font-semibold text-foreground">
              {props.info.branchName ?? (props.info.isDetached ? "Detached HEAD" : "Repository")}
            </Text>
            <Text class="text-xs text-muted-foreground">
              {`${props.info.path} · HEAD ${props.info.headCommit ? props.info.headCommit.slice(0, 7) : "unborn"}`}
            </Text>
          </View>
          <View class="flex-row flex-wrap gap-1.5">
            <Badge label={`backend: ${props.backend}`} tone="accent" />
            <Badge label={props.status.isClean ? "Clean" : `${totalChanged} Changed`} tone={props.status.isClean ? "good" : "warn"} />
            {props.info.isBare ? <Badge label="Bare" tone="warn" /> : <Badge label="Worktree" />}
          </View>
        </View>
        <View class="flex-row flex-wrap gap-2">
          <Badge label={`${props.commits.length} Commits`} tone="accent" />
          <Badge label={`${props.branches.length} Branches`} />
          <Badge label={`${props.tags.length} Tags`} />
          <Badge label={`diff: ${props.diffEngine}`} tone="good" />
        </View>
      </View>

      <View class="flex-row flex-wrap gap-3">
        <KpiCard
          title="Branch"
          value={props.info.branchName ?? (props.info.isDetached ? "detached" : "unborn")}
          subtitle={props.info.headRef ?? "Direct commit checkout"}
          badge={props.info.isUnborn ? "Unborn" : "Active"}
          badgeTone={props.info.isUnborn ? "warn" : "good"}
        />
        <KpiCard
          title="Commits"
          value={`${props.commits.length}`}
          subtitle={
            latestCommit
              ? `${latestCommit.shortOid} · ${latestCommit.author.name}`
              : "No commits recorded"
          }
          badge={latestCommit ? latestCommit.shortOid : "0"}
          badgeTone="accent"
        />
        <KpiCard
          title="Changed Files"
          value={`${totalChanged}`}
          subtitle={`Staged ${props.status.stagedCount} · Unstaged ${props.status.unstagedCount} · Untracked ${props.status.untrackedCount}`}
          badge={props.status.isClean ? "Clean" : "Dirty"}
          badgeTone={props.status.isClean ? "good" : "warn"}
          meterPercent={totalChanged > 0 ? stagedPct : 0}
          meterTone={props.status.stagedCount > 0 ? "good" : "warn"}
        />
        <KpiCard
          title="Active Backend"
          value={props.backend}
          subtitle={`Structured diffs via ${props.diffEngine}`}
          badge="Live"
          badgeTone="accent"
        />
      </View>

      <View class="flex-row flex-wrap gap-3">
        <View class="min-w-[280px] flex-1">
          <SectionCard
            title="Working Tree Status"
            subtitle="Stage or unstage individual files directly against the active backend"
            badge={`${totalChanged} pending`}
            badgeTone={totalChanged === 0 ? "good" : "warn"}
          >
            {totalChanged === 0 ? (
              <EmptyState message="Working tree and index are clean. Edit a demo file or create a live commit below." />
            ) : (
              <View class="gap-2">
                {props.status.staged.map((entry: StatusEntry) => (
                  <View class="flex-row items-center justify-between rounded-lg border border-emerald-500/30 bg-emerald-500/10 px-3 py-2 gap-2">
                    <View class="flex-row items-center gap-2 flex-1">
                      <Badge label={`STAGED · ${entry.kind}`} tone="good" />
                      <Text class="text-xs font-mono text-foreground">{entry.path}</Text>
                    </View>
                    <PillButton label="Unstage" onPress={() => props.onUnstageFile(entry.path)} />
                  </View>
                ))}
                {props.status.unstaged.map((entry: StatusEntry) => (
                  <View class="flex-row items-center justify-between rounded-lg border border-amber-500/30 bg-amber-500/10 px-3 py-2 gap-2">
                    <View class="flex-row items-center gap-2 flex-1">
                      <Badge label={`MODIFIED · ${entry.kind}`} tone={changeTone(entry.kind)} />
                      <Text class="text-xs font-mono text-foreground">{entry.path}</Text>
                    </View>
                    <PillButton label="Stage" tone="good" onPress={() => props.onStageFile(entry.path)} />
                  </View>
                ))}
                {props.status.untracked.map((path: string) => (
                  <View class="flex-row items-center justify-between rounded-lg border border-border bg-secondary/40 px-3 py-2 gap-2">
                    <View class="flex-row items-center gap-2 flex-1">
                      <Badge label="UNTRACKED" tone="neutral" />
                      <Text class="text-xs font-mono text-foreground">{path}</Text>
                    </View>
                    <PillButton label="Stage" tone="good" onPress={() => props.onStageFile(path)} />
                  </View>
                ))}
              </View>
            )}
          </SectionCard>
        </View>

        <View class="min-w-[280px] flex-1">
          <SectionCard
            title="Live Stage & Commit Composer"
            subtitle="Write to working tree, stage into Git index, and commit with active backend"
            badge={`${props.status.stagedCount} staged`}
            badgeTone={props.status.stagedCount > 0 ? "good" : "neutral"}
          >
            <Input
              testID="commit-message-input"
              value={props.commitMessage}
              placeholder="Commit summary (e.g. feat: polish workbench)"
              onChange={({ value }) => props.onCommitMessageChange(value)}
              class="h-8 rounded-lg border border-border bg-background px-3 text-xs text-foreground"
            />
            <View class="flex-row flex-wrap gap-2">
              <PillButton label="Edit Demo File" onPress={props.onCreateWorktreeEdit} />
              <PillButton label="Stage All" tone="good" onPress={props.onStageAll} />
              <PillButton label="Commit Staged" tone="primary" onPress={props.onCommitStaged} />
              <PillButton label="Create Live Commit" onPress={props.onCreateLiveCommit} />
            </View>
            <KeyValueRow label="Git Directory" value={props.info.gitDir} />
            <KeyValueRow label="HEAD Commit" value={props.info.headCommit ?? "unborn"} />
            <KeyValueRow label="Detached / Unborn" value={`${props.info.isDetached} / ${props.info.isUnborn}`} />
          </SectionCard>
        </View>
      </View>
    </View>
  );
}

function CommitGraphTab(props: {
  commits: CommitInfo[];
  selectedOid: string | null;
  selectedDetail: CommitDetail | null;
  onSelectCommit: (oid: string) => void;
}) {
  return (
    <View class="gap-4">
      <SectionCard
        title={`Commit Graph DAG (${props.commits.length})`}
        subtitle="Reverse-chronological commit timeline with parent topology"
        badge={props.commits[0]?.shortOid ?? "empty"}
        badgeTone="accent"
      >
        {props.commits.length === 0 ? (
          <EmptyState message="No commits in repository yet." />
        ) : (
          <View class="gap-2">
            {props.commits.map((c: CommitInfo, idx: number) => {
              const isSelected = props.selectedOid === c.oid;
              const isMerge = c.parents.length > 1;
              const isRoot = c.parents.length === 0;
              return (
                <View
                  role="button"
                  onPress={() => props.onSelectCommit(c.oid)}
                  class={
                    isSelected
                      ? "flex-row items-start gap-3 rounded-lg border border-primary bg-primary/10 p-3"
                      : "flex-row items-start gap-3 rounded-lg border border-border/70 bg-secondary/30 p-3"
                  }
                >
                  <View class="items-center pt-1 gap-1 w-5">
                    <View
                      style={{
                        width: 10,
                        height: 10,
                        borderRadius: 999,
                        backgroundColor: idx === 0 ? "#10b981" : isMerge ? "#d97706" : "#2563eb",
                      }}
                    />
                    {idx < props.commits.length - 1 ? (
                      <View
                        style={{
                          width: 2,
                          height: 22,
                          backgroundColor: "#64748b",
                        }}
                      />
                    ) : null}
                  </View>
                  <View class="flex-1 gap-1">
                    <View class="flex-row flex-wrap items-center justify-between gap-2">
                      <Text class="text-sm font-semibold text-foreground">{c.summary}</Text>
                      <View class="flex-row flex-wrap gap-1">
                        <Badge label={c.shortOid} tone="accent" />
                        {idx === 0 ? <Badge label="HEAD" tone="good" /> : null}
                        {isRoot ? <Badge label="ROOT" tone="neutral" /> : null}
                        {isMerge ? <Badge label={`MERGE (${c.parents.length})`} tone="warn" /> : null}
                      </View>
                    </View>
                    <Text class="text-[11px] text-muted-foreground">
                      {`${c.author.name} <${c.author.email}> · ${formatTimestamp(c.timestamp)}`}
                    </Text>
                    <Text class="text-[11px] font-mono text-muted-foreground">
                      {c.parents.length > 0
                        ? `Parents: ${c.parents.map((p) => p.slice(0, 7)).join(", ")}`
                        : "Parents: none (initial root commit)"}
                    </Text>
                  </View>
                </View>
              );
            })}
          </View>
        )}
      </SectionCard>

      {props.selectedDetail ? (
        <SectionCard
          title={`Commit Inspector · ${props.selectedDetail.commit.shortOid}`}
          subtitle={props.selectedDetail.commit.summary}
          badge={`+${props.selectedDetail.totalAdditions} / -${props.selectedDetail.totalDeletions}`}
          badgeTone="accent"
        >
          <KeyValueRow label="Object ID" value={props.selectedDetail.commit.oid} />
          <KeyValueRow label="Tree OID" value={props.selectedDetail.commit.treeOid} />
          <KeyValueRow
            label="Author"
            value={`${props.selectedDetail.commit.author.name} <${props.selectedDetail.commit.author.email}>`}
          />
          {props.selectedDetail.files.map((f) => (
            <View class="flex-row items-center justify-between rounded-lg border border-border/60 bg-secondary/30 px-3 py-2 gap-2">
              <View class="flex-row items-center gap-2 flex-1">
                <Badge label={f.status} tone={changeTone(f.status)} />
                <Text class="text-xs font-mono text-foreground">{f.path}</Text>
              </View>
              <Text class="text-xs font-mono text-muted-foreground">
                {f.isBinary ? "binary" : `+${f.additions} / -${f.deletions}`}
              </Text>
            </View>
          ))}
        </SectionCard>
      ) : null}
    </View>
  );
}

function RefsWorktreesTab(props: {
  branches: BranchInfo[];
  tags: TagInfo[];
  remotes: RemoteInfo[];
  worktrees: WorktreeInfo[];
}) {
  return (
    <View class="gap-4">
      <SectionCard
        title={`Branches (${props.branches.length})`}
        subtitle="Local and remote-tracking refs"
        badge="Refs"
        badgeTone="accent"
      >
        {props.branches.length === 0 ? (
          <EmptyState message="No branches found." />
        ) : (
          props.branches.map((b: BranchInfo) => (
            <View class="flex-row flex-wrap items-center justify-between rounded-lg border border-border/60 bg-secondary/30 px-3 py-2.5 gap-2">
              <View class="gap-0.5 flex-1">
                <Text class="text-xs font-semibold text-foreground">
                  {`${b.isCurrent ? "* " : ""}${b.name} (${b.kind})`}
                </Text>
                <Text class="text-[11px] font-mono text-muted-foreground">{b.fullName}</Text>
              </View>
              <View class="flex-row items-center gap-1.5">
                {b.isCurrent ? <Badge label="CURRENT" tone="good" /> : null}
                <Badge label={b.kind} tone="accent" />
                <Badge label={b.targetOid.slice(0, 7)} />
              </View>
            </View>
          ))
        )}
      </SectionCard>

      <SectionCard
        title={`Tags (${props.tags.length})`}
        subtitle="Lightweight and annotated tags"
        badge="Releases"
      >
        {props.tags.length === 0 ? (
          <EmptyState message="No tags defined in repository." />
        ) : (
          props.tags.map((t: TagInfo) => (
            <View class="rounded-lg border border-border/60 bg-secondary/30 p-3 gap-1">
              <View class="flex-row flex-wrap items-center justify-between gap-2">
                <Text class="text-xs font-semibold text-foreground">
                  {`${t.name} (${t.isAnnotated ? "annotated" : "lightweight"})`}
                </Text>
                <View class="flex-row items-center gap-1.5">
                  <Badge label={t.isAnnotated ? "annotated" : "lightweight"} tone={t.isAnnotated ? "good" : "neutral"} />
                  <Badge label={t.targetOid.slice(0, 7)} tone="accent" />
                </View>
              </View>
              {t.message ? (
                <Text class="text-xs text-muted-foreground">{t.message.trim()}</Text>
              ) : null}
              {t.tagger ? (
                <Text class="text-[11px] text-muted-foreground">
                  {`Tagger: ${t.tagger.name} <${t.tagger.email}> · ${formatTimestamp(t.tagger.timestamp)}`}
                </Text>
              ) : null}
            </View>
          ))
        )}
      </SectionCard>

      <SectionCard
        title={`Worktrees (${props.worktrees.length}) & Remotes (${props.remotes.length})`}
        subtitle="Primary repository, linked worktrees, and configured remotes"
      >
        {props.worktrees.map((wt: WorktreeInfo) => (
          <View class="rounded-lg border border-border/60 bg-secondary/30 p-3 gap-1">
            <View class="flex-row flex-wrap items-center justify-between gap-2">
              <Text class="text-xs font-semibold text-foreground">{wt.name}</Text>
              <View class="flex-row gap-1">
                <Badge label={wt.isMain ? "MAIN" : "LINKED"} tone={wt.isMain ? "accent" : "neutral"} />
                {wt.isLocked ? <Badge label="LOCKED" tone="warn" /> : null}
                {wt.headCommit ? <Badge label={wt.headCommit.slice(0, 7)} tone="good" /> : null}
              </View>
            </View>
            <Text class="text-[11px] font-mono text-muted-foreground">{wt.path}</Text>
            <Text class="text-[11px] text-muted-foreground">
              {`HEAD: ${wt.headRef ?? "detached"} · git_dir: ${wt.gitDir}`}
            </Text>
          </View>
        ))}
        {props.remotes.length === 0 ? (
          <EmptyState message="No external Git remotes configured." />
        ) : (
          props.remotes.map((r: RemoteInfo) => (
            <KeyValueRow label={`Remote: ${r.name}`} value={r.fetchUrl ?? r.pushUrl ?? "no url"} />
          ))
        )}
      </SectionCard>
    </View>
  );
}

function BlameViewerTab(props: { filePath: string; hunks: BlameHunk[] }) {
  const totalLines = props.hunks.reduce((acc, h) => acc + h.lineCount, 0);

  return (
    <SectionCard
      title={`Annotated Blame · ${props.filePath}`}
      subtitle={`${props.hunks.length} attribution hunk(s) covering ${totalLines} line(s)`}
      badge="Blame"
      badgeTone="accent"
    >
      {props.hunks.length === 0 ? (
        <EmptyState message="No blame attribution available for this file." />
      ) : (
        <View class="gap-2">
          {props.hunks.map((hunk: BlameHunk) => (
            <View class="rounded-lg border border-border/70 bg-secondary/20 overflow-hidden">
              <View class="flex-row flex-wrap items-center justify-between border-b border-border/60 bg-secondary/50 px-3 py-1.5 gap-2">
                <View class="flex-row flex-wrap items-center gap-1.5">
                  <Badge label={hunk.shortOid} tone="accent" />
                  <Text class="text-xs font-semibold text-foreground">
                    {`${hunk.authorName} (${hunk.shortOid})`}
                  </Text>
                  <Text class="text-[11px] text-muted-foreground">{hunk.summary}</Text>
                </View>
                <Badge
                  label={`L${hunk.startLine}–${hunk.startLine + hunk.lineCount - 1}`}
                  tone="neutral"
                />
              </View>
              <View class="p-2 gap-0.5">
                {hunk.lines.map((line: string, offset: number) => (
                  <View class="flex-row items-center gap-3 px-1 py-0.5">
                    <Text class="text-[11px] font-mono text-muted-foreground w-8">
                      {padLineNumber(hunk.startLine + offset)}
                    </Text>
                    <Text class="text-xs font-mono text-foreground flex-1">{line || " "}</Text>
                  </View>
                ))}
              </View>
            </View>
          ))}
        </View>
      )}
    </SectionCard>
  );
}

function StructuredDiffLineRow(props: { line: DiffLine }) {
  const rowBg = () => {
    switch (props.line.kind) {
      case "insert":
        return "bg-emerald-500/15 border-l-2 border-emerald-500";
      case "delete":
        return "bg-rose-500/15 border-l-2 border-rose-500";
      default:
        return "bg-transparent border-l-2 border-transparent";
    }
  };
  const gutterSymbol = () => {
    switch (props.line.kind) {
      case "insert":
        return "+";
      case "delete":
        return "-";
      default:
        return " ";
    }
  };
  const textTone = () => {
    switch (props.line.kind) {
      case "insert":
        return "text-emerald-600";
      case "delete":
        return "text-rose-600";
      default:
        return "text-foreground";
    }
  };

  return (
    <View class={`flex-row items-center gap-2 px-2 py-0.5 ${rowBg()}`}>
      <Text class="text-[11px] font-mono text-muted-foreground w-7">
        {padLineNumber(props.line.oldLine)}
      </Text>
      <Text class="text-[11px] font-mono text-muted-foreground w-7">
        {padLineNumber(props.line.newLine)}
      </Text>
      <Text class={`text-xs font-mono font-semibold w-3 ${textTone()}`}>{gutterSymbol()}</Text>
      <Text class={`text-xs font-mono flex-1 ${textTone()}`}>{props.line.content || " "}</Text>
    </View>
  );
}

function StructuredDiffTab(props: {
  diff: DiffResult | null;
  scope: DiffScope;
  renderMode: DiffRenderMode;
  onScopeChange: (next: DiffScope) => void;
  onRenderModeChange: (next: DiffRenderMode) => void;
}) {
  const summaryText = () =>
    props.diff
      ? `Changed files: ${props.diff.totalFiles} (+${props.diff.totalAdditions} / -${props.diff.totalDeletions})`
      : "No diff computed";
  const addRatio = () => {
    if (!props.diff) return 0;
    const total = props.diff.totalAdditions + props.diff.totalDeletions;
    return total > 0 ? (props.diff.totalAdditions / total) * 100 : 0;
  };

  return (
    <View class="gap-4">
      <SectionCard
        title="Structured Diff Inspector"
        subtitle={summaryText()}
        badge={props.scope.toUpperCase()}
        badgeTone="accent"
      >
        <View class="flex-row flex-wrap items-center justify-between gap-2">
          <View class="flex-row flex-wrap gap-1.5">
            <PillButton
              label="Latest Commit"
              active={props.scope === "commit"}
              onPress={() => props.onScopeChange("commit")}
            />
            <PillButton
              label="Unstaged"
              active={props.scope === "unstaged"}
              onPress={() => props.onScopeChange("unstaged")}
            />
            <PillButton
              label="Staged"
              active={props.scope === "staged"}
              onPress={() => props.onScopeChange("staged")}
            />
          </View>
          <View class="flex-row flex-wrap gap-1.5">
            <PillButton
              label="Structured Hunks"
              active={props.renderMode === "structured"}
              onPress={() => props.onRenderModeChange("structured")}
            />
            <PillButton
              label="Unified DiffView"
              active={props.renderMode === "unified"}
              onPress={() => props.onRenderModeChange("unified")}
            />
          </View>
        </View>
        {props.diff && props.diff.totalAdditions + props.diff.totalDeletions > 0 ? (
          <MeterBar
            percent={addRatio()}
            tone="good"
            label="Additions vs Deletions Balance"
            valueLabel={`+${props.diff.totalAdditions} / -${props.diff.totalDeletions}`}
            height={6}
          />
        ) : null}
      </SectionCard>

      {!props.diff || props.diff.files.length === 0 ? (
        <EmptyState message="No differences for the selected diff scope." />
      ) : props.renderMode === "unified" && props.diff.patch.length > 0 ? (
        <View class="rounded-xl border border-border bg-card overflow-hidden" style={{ minHeight: 340 }}>
          <DiffView patch={props.diff.patch} layout="unified" class="flex-1" />
        </View>
      ) : (
        <View class="gap-3">
          {props.diff.files.map((file: FileDiff) => (
            <SectionCard
              title={file.path}
              subtitle={file.oldPath ? `Renamed from ${file.oldPath}` : file.isBinary ? "Binary payload" : `${file.hunks.length} hunk(s)`}
              badge={`+${file.additions} / -${file.deletions}`}
              badgeTone={changeTone(file.status)}
            >
              {file.hunks.map((hunk: DiffHunk) => (
                <View class="rounded-lg border border-border/70 bg-background overflow-hidden">
                  <View class="border-b border-border/60 bg-secondary/50 px-3 py-1">
                    <Text class="text-[11px] font-mono text-primary">{hunk.header}</Text>
                  </View>
                  <View class="py-1">
                    {hunk.lines.map((line: DiffLine) => (
                      <StructuredDiffLineRow line={line} />
                    ))}
                  </View>
                </View>
              ))}
            </SectionCard>
          ))}
        </View>
      )}
    </View>
  );
}

function App() {
  const engine = Git.engineInfo();
  const activeTab = signal<WorkbenchTab>("overview");
  const activeBackend = signal<GitBackend>(engine.defaultBackend ?? "auto");
  const statusMessage = signal("Click Initialize Demo Repo to bootstrap a Git workbench");
  const repoInfo = signal<RepoInfo | null>(null);
  const statusSummary = signal<StatusSummary | null>(null);
  const commits = signal<CommitInfo[]>([]);
  const branches = signal<BranchInfo[]>([]);
  const tags = signal<TagInfo[]>([]);
  const remotes = signal<RemoteInfo[]>([]);
  const worktrees = signal<WorktreeInfo[]>([]);
  const blameHunks = signal<BlameHunk[]>([]);
  const selectedCommitOid = signal<string | null>(null);
  const selectedCommitDetail = signal<CommitDetail | null>(null);
  const diffScope = signal<DiffScope>("commit");
  const diffRenderMode = signal<DiffRenderMode>("structured");
  const activeDiff = signal<DiffResult | null>(null);
  const commitMessageInput = signal("feat: stage and commit from workbench");
  const commitCount = signal<number>(0);

  let repoHandle: GitRepo | null = null;
  let editCounter = 0;

  const computeDiffForScope = (repo: GitRepo, log: CommitInfo[], scope: DiffScope): DiffResult => {
    if (scope === "staged") {
      return repo.diffWorkingTree({ staged: true, algorithm: "histogram", contextLines: 2 });
    }
    if (scope === "unstaged") {
      return repo.diffWorkingTree({
        staged: false,
        includeUntracked: true,
        algorithm: "histogram",
        contextLines: 2,
      });
    }
    if (log.length >= 2) {
      return repo.diffCommits(log[1].oid, log[0].oid, { algorithm: "histogram", contextLines: 2 });
    }
    return repo.diffWorkingTree({ staged: false, algorithm: "histogram", contextLines: 2 });
  };

  const refreshRepo = (repo: GitRepo) => {
    const info = repo.info();
    const st = repo.status({ includeUntracked: true });
    const log = repo.log({ limit: 30 });
    const br = repo.branches();
    const tg = repo.tags();
    const rm = repo.remotes();
    const wt = repo.worktrees();

    activeBackend.set(repo.backend());
    repoInfo.set(info);
    statusSummary.set(st);
    commits.set(log);
    branches.set(br);
    tags.set(tg);
    remotes.set(rm);
    worktrees.set(wt);
    commitCount.set(log.length);

    if (log.length > 0) {
      const targetOid =
        selectedCommitOid() && log.some((c) => c.oid === selectedCommitOid())
          ? selectedCommitOid()!
          : log[0].oid;
      selectedCommitOid.set(targetOid);
      selectedCommitDetail.set(repo.showCommit(targetOid));
      try {
        blameHunks.set(repo.blame("src/greeter.ts"));
      } catch {
        blameHunks.set([]);
      }
    } else {
      selectedCommitOid.set(null);
      selectedCommitDetail.set(null);
      blameHunks.set([]);
    }

    activeDiff.set(computeDiffForScope(repo, log, diffScope()));
  };

  const initializeDemoRepo = async () => {
    try {
      await ensureDir(`${REPO_ROOT}/src`);
      const repo = Git.init(REPO_ROOT, false, activeBackend());
      repoHandle = repo;

      await writeFile(
        `${REPO_ROOT}/src/greeter.ts`,
        "export function greet(name: string): string {\n  return `Hello, ${name}!`;\n}\n",
      );
      await writeFile(`${REPO_ROOT}/README.md`, "# Dual-Backend Git Workbench\n");
      repo.stagePaths(["src/greeter.ts", "README.md"]);
      const c1 = repo.commit(
        "feat: initial greeter module",
        { name: "Alice", email: "alice@example.com", timestamp: 1700001000 },
        undefined,
      );

      await writeFile(
        `${REPO_ROOT}/src/greeter.ts`,
        'export function greet(name: string, excited = false): string {\n  const suffix = excited ? "!!!" : "!";\n  return `Hello, ${name}${suffix}`;\n}\n',
      );
      repo.stagePaths(["src/greeter.ts"]);
      const c2 = repo.commit(
        "feat: add excited mode to greeter",
        { name: "Bob", email: "bob@example.com", timestamp: 1700002000 },
        undefined,
      );

      repo.createBranch("release/v1", c1.oid);
      repo.createTag("v0.1.0", c2.oid, "Initial demo release", {
        name: "Release Bot",
        email: "release@example.com",
        timestamp: 1700003000,
      });

      refreshRepo(repo);
      statusMessage.set(`Initialized repo with ${repo.backend()} (${c2.shortOid})`);
    } catch (err) {
      statusMessage.set(`Error: ${String(err)}`);
    }
  };

  const switchBackend = (backend: GitBackend) => {
    try {
      activeBackend.set(backend);
      if (repoHandle) {
        const reopened = Git.open(REPO_ROOT, backend);
        repoHandle = reopened;
        refreshRepo(reopened);
        statusMessage.set(`Switched active backend to ${reopened.backend()}`);
      } else {
        statusMessage.set(`Selected backend: ${backend}`);
      }
    } catch (err) {
      statusMessage.set(`Error: ${String(err)}`);
    }
  };

  const createWorktreeEdit = async () => {
    if (!repoHandle) {
      statusMessage.set("Initialize demo repo first");
      return;
    }
    try {
      editCounter += 1;
      await writeFile(
        `${REPO_ROOT}/src/greeter.ts`,
        `export function greet(name: string, excited = false): string {\n  const suffix = excited ? "!!!" : "!";\n  // draft edit ${editCounter}\n  return \`Hello, \${name}\${suffix}\`;\n}\n`,
      );
      refreshRepo(repoHandle);
      statusMessage.set(`Edited src/greeter.ts (draft #${editCounter})`);
    } catch (err) {
      statusMessage.set(`Error: ${String(err)}`);
    }
  };

  const stageFile = (path: string) => {
    if (!repoHandle) return;
    try {
      repoHandle.stagePaths([path]);
      refreshRepo(repoHandle);
      statusMessage.set(`Staged ${path} via ${repoHandle.backend()}`);
    } catch (err) {
      statusMessage.set(`Error: ${String(err)}`);
    }
  };

  const unstageFile = (path: string) => {
    if (!repoHandle) return;
    try {
      repoHandle.unstagePaths([path]);
      refreshRepo(repoHandle);
      statusMessage.set(`Unstaged ${path} via ${repoHandle.backend()}`);
    } catch (err) {
      statusMessage.set(`Error: ${String(err)}`);
    }
  };

  const stageAll = () => {
    if (!repoHandle) return;
    const st = statusSummary();
    if (!st) return;
    const paths = [...st.unstaged.map((e) => e.path), ...st.untracked];
    if (paths.length === 0) {
      statusMessage.set("No unstaged or untracked files to stage");
      return;
    }
    try {
      repoHandle.stagePaths(paths);
      refreshRepo(repoHandle);
      statusMessage.set(`Staged ${paths.length} file(s) via ${repoHandle.backend()}`);
    } catch (err) {
      statusMessage.set(`Error: ${String(err)}`);
    }
  };

  const commitStaged = () => {
    if (!repoHandle) return;
    const msg = commitMessageInput().trim();
    if (!msg) {
      statusMessage.set("Enter a commit message first");
      return;
    }
    try {
      const nextNum = commitCount() + 1;
      const created = repoHandle.commit(
        msg,
        { name: "Workbench User", email: "dev@example.com", timestamp: 1700003000 + nextNum * 60 },
        undefined,
      );
      refreshRepo(repoHandle);
      statusMessage.set(`Committed ${created.shortOid} via ${repoHandle.backend()}`);
    } catch (err) {
      statusMessage.set(`Error: ${String(err)}`);
    }
  };

  const createLiveCommit = async () => {
    if (!repoHandle) {
      statusMessage.set("Initialize demo repo first");
      return;
    }
    try {
      const nextNum = commitCount() + 1;
      await writeFile(
        `${REPO_ROOT}/src/greeter.ts`,
        `export function greet(name: string, excited = false): string {\n  const suffix = excited ? "!!!" : "!";\n  // revision ${nextNum}\n  return \`Hello, \${name}\${suffix}\`;\n}\n`,
      );
      repoHandle.stagePaths(["src/greeter.ts"]);
      const created = repoHandle.commit(
        `chore: revision ${nextNum}`,
        { name: "Carol", email: "carol@example.com", timestamp: 1700003000 + nextNum * 60 },
        undefined,
      );
      refreshRepo(repoHandle);
      statusMessage.set(
        `Committed ${created.shortOid} via ${repoHandle.backend()} (revision ${nextNum})`,
      );
    } catch (err) {
      statusMessage.set(`Error: ${String(err)}`);
    }
  };

  const selectCommit = (oid: string) => {
    selectedCommitOid.set(oid);
    if (repoHandle) {
      try {
        selectedCommitDetail.set(repoHandle.showCommit(oid));
      } catch (err) {
        statusMessage.set(`Error: ${String(err)}`);
      }
    }
  };

  const changeDiffScope = (next: DiffScope) => {
    diffScope.set(next);
    if (repoHandle) {
      try {
        activeDiff.set(computeDiffForScope(repoHandle, commits(), next));
      } catch (err) {
        statusMessage.set(`Error: ${String(err)}`);
      }
    }
  };

  const isCompact = computed(() => windowSize().width < (platform.desktop ? 760 : 900));

  const headerSummary = computed(() => {
    const info = repoInfo();
    const st = statusSummary();
    if (!info || !st) {
      return `Engine: ${engine.name} ${engine.version} · Backends: ${engine.availableBackends.join(", ")} · Active: ${activeBackend()}`;
    }
    const changed = st.stagedCount + st.unstagedCount + st.untrackedCount;
    return `Backend: ${activeBackend()} · Branch: ${info.branchName ?? "detached"} · Commits: ${commitCount()} · Branches: ${branches().length} · Tags: ${tags().length} · Changed: ${changed}`;
  });

  const navTabs = (): Array<{ id: WorkbenchTab; label: string; count?: string }> => {
    const st = statusSummary();
    const changed = st ? st.stagedCount + st.unstagedCount + st.untrackedCount : 0;
    return [
      { id: "overview", label: "Overview & Status", count: st ? `${changed}` : undefined },
      { id: "commits", label: "Commit Graph", count: `${commits().length}` },
      { id: "refs", label: "Refs & Worktrees", count: `${branches().length + tags().length}` },
      { id: "blame", label: "Blame Viewer", count: `${blameHunks().length}` },
      {
        id: "diff",
        label: "Structured Diff",
        count: activeDiff() ? `${activeDiff()!.totalFiles}` : undefined,
      },
    ];
  };

  const renderContent = () => {
    const info = repoInfo();
    const st = statusSummary();
    if (!info || !st) {
      return (
        <SectionCard
          title="Git Workbench Ready"
          subtitle={`Engine: ${engine.name} ${engine.version} · Backends: ${engine.availableBackends.join(", ")} · Diff: ${engine.diffEngine}`}
          badge={activeBackend()}
          badgeTone="accent"
        >
          <EmptyState message={statusMessage()} />
        </SectionCard>
      );
    }

    switch (activeTab()) {
      case "overview":
        return (
          <OverviewStatusTab
            info={info}
            status={st}
            commits={commits()}
            branches={branches()}
            tags={tags()}
            backend={activeBackend()}
            diffEngine={engine.diffEngine}
            commitMessage={commitMessageInput()}
            onCommitMessageChange={(v) => commitMessageInput.set(v)}
            onStageFile={stageFile}
            onUnstageFile={unstageFile}
            onStageAll={stageAll}
            onCreateWorktreeEdit={createWorktreeEdit}
            onCommitStaged={commitStaged}
            onCreateLiveCommit={createLiveCommit}
          />
        );
      case "commits":
        return (
          <CommitGraphTab
            commits={commits()}
            selectedOid={selectedCommitOid()}
            selectedDetail={selectedCommitDetail()}
            onSelectCommit={selectCommit}
          />
        );
      case "refs":
        return (
          <RefsWorktreesTab
            branches={branches()}
            tags={tags()}
            remotes={remotes()}
            worktrees={worktrees()}
          />
        );
      case "blame":
        return <BlameViewerTab filePath="src/greeter.ts" hunks={blameHunks()} />;
      case "diff":
        return (
          <StructuredDiffTab
            diff={activeDiff()}
            scope={diffScope()}
            renderMode={diffRenderMode()}
            onScopeChange={changeDiffScope}
            onRenderModeChange={(m) => diffRenderMode.set(m)}
          />
        );
    }
  };

  return (
    <View class="flex-1 bg-background">
      <View class="border-b border-border bg-card px-5 py-3.5 gap-2.5">
        <View class="flex-row flex-wrap items-center justify-between gap-2">
          <View class="gap-0.5 flex-1 min-w-[220px]">
            <Text class="text-lg font-semibold text-foreground">Dual-Backend Git Inspector</Text>
            <Text class="text-xs text-primary">{headerSummary()}</Text>
            <Text class="text-xs text-muted-foreground">{statusMessage()}</Text>
          </View>
          <View class="flex-row flex-wrap items-center gap-1.5">
            {engine.availableBackends.map((backend: GitBackend) => (
              <PillButton
                label={`Backend: ${backend}`}
                active={activeBackend() === backend}
                onPress={() => switchBackend(backend)}
              />
            ))}
            <PillButton label="Initialize Demo Repo" tone="primary" onPress={initializeDemoRepo} />
            <PillButton label="Create Live Commit" onPress={createLiveCommit} />
          </View>
        </View>
      </View>

      {isCompact() ? (
        <View class="flex-1">
          <View class="border-b border-border bg-card/60 px-4 py-2">
            <View class="flex-row flex-wrap gap-1.5">
              {navTabs().map((tab) => (
                <NavItem
                  label={tab.label}
                  count={tab.count}
                  active={activeTab() === tab.id}
                  compact
                  onPress={() => activeTab.set(tab.id)}
                />
              ))}
            </View>
          </View>
          <Scroll class="flex-1">
            <View class="p-4 pb-[env(safe-area-inset-bottom)]">{renderContent()}</View>
          </Scroll>
        </View>
      ) : (
        <View class="flex-1 flex-row">
          <View class="w-56 border-r border-border bg-card/50 p-3 gap-1.5">
            <Text class="px-2 pb-1 text-[11px] font-semibold text-muted-foreground">WORKBENCH</Text>
            {navTabs().map((tab) => (
              <NavItem
                label={tab.label}
                count={tab.count}
                active={activeTab() === tab.id}
                compact={false}
                onPress={() => activeTab.set(tab.id)}
              />
            ))}
          </View>
          <Scroll class="flex-1">
            <View class="p-5">{renderContent()}</View>
          </Scroll>
        </View>
      )}
    </View>
  );
}

mount(() => (
  <Window id="main" title="nsh-git Dual-Backend Git Workbench" width={1120} height={760}>
    {App}
  </Window>
));
