/** The status bar's Resources popover in the harness: memory per workspace and chat, disk per workspace. */
import { type AutoCleanupReport, type AutoCleanupRun, defaultAutoCleanupRules } from "../../shared/auto-cleanup";
import type {
	CleanupScan,
	ResourceProcess,
	ResourceSession,
	ResourceUsage,
	SpaceState,
	SpaceWorktree,
} from "../../shared/ipc-types";

const MB = 1024 * 1024;
const GB = 1024 * MB;

/** A gentle line of `n` readings around `bytes`. */
function line(bytes: number, n = 30): number[] {
	return Array.from({ length: n }, (_, i) => Math.round(bytes * (0.86 + 0.14 * Math.sin(i / 3) ** 2 + i / (n * 12))));
}

function proc(pid: number, name: string, mb: number, omp = false): ResourceProcess {
	return { cpuPercent: mb / 100, pid, ppid: 1, name, bytes: mb * MB, omp, startedMs: Date.now() - pid * 1000 };
}

function session(
	tag: string,
	label: string,
	processes: ResourceProcess[],
	tabId?: string,
	backend: ResourceSession["backend"] = { kind: "omp" },
): ResourceSession {
	const total = processes.reduce((sum, p) => sum + p.bytes, 0);
	return {
		tag,
		label,
		...(tabId ? { tabId } : {}),
		...(backend?.kind === "omp" ? {} : { rootOnly: true }),
		cpuPercent: processes.reduce((n, p) => n + (p.cpuPercent ?? 0), 0),
		backend,
		ompPid: processes[0]?.pid,
		totalBytes: total,
		ompBytes: processes[0]?.bytes ?? 0,
		childrenBytes: total - (processes[0]?.bytes ?? 0),
		stockWorkerBytes: 0,
		totalCpuMs: 4200,
		processCount: processes.length,
		childCount: processes.length - 1,
		stockWorkerCount: 0,
		hasBlockingChildren: processes.length > 1,
		overBudget: false,
		topProcesses: processes,
		history: line(total),
	};
}

export function resourceUsageFixture(): ResourceUsage {
	const fix = session(
		"a".repeat(32),
		"Fix the flaky sidebar test",
		[proc(4101, "bun.exe", 412, true), proc(4122, "node.exe", 268), proc(4130, "esbuild.exe", 41)],
		"tab-1",
	);
	// A provider CLI tab: no omp at all, its lane's `claude` and what it started (`procs.workspaceFootprints`).
	const dark = session(
		"tab:tab-2",
		"Add dark mode to the settings page",
		[proc(4201, "claude", 318), proc(4210, "node", 74)],
		"tab-2",
		{ kind: "provider_cli", provider: "claude_code" },
	);
	const blog = session(
		"c".repeat(32),
		"Migrate the blog to Astro",
		[proc(4301, "bun.exe", 276, true), proc(4320, "node.exe", 520)],
		"tab-3",
	);
	const sum = (sessions: ResourceSession[]) => sessions.reduce((total, s) => total + s.totalBytes, 0);
	const workspaces = [
		{ path: "/work/momo", name: "momo", repo: "/work/momo", repoName: "momo", sessions: [fix] },
		{ path: "/work/website", name: "website", repo: "/work/website", repoName: "website", sessions: [blog] },
		{
			path: "/Users/me/.omp/wt/momo-settings-dark-mode",
			name: "settings-dark-mode",
			repo: "/work/momo",
			repoName: "momo",
			sessions: [dark],
		},
	].map(w => ({
		...w,
		cpuPercent: w.sessions.reduce((n, s) => n + (s.cpuPercent ?? 0), 0),
		known: true,
		terminals: [] as number[],
		bytes: sum(w.sessions),
		cpuMs: 9000,
		processCount: w.sessions.reduce((n, s) => n + s.processCount, 0),
		history: line(sum(w.sessions)),
	}));
	workspaces.sort((a, b) => b.bytes - a.bytes);
	const app = {
		cpuPercent: 2.1,
		pid: 3000,
		bytes: 690 * MB,
		processCount: 6,
		topProcesses: [
			proc(3000, "momo-shell.exe", 96),
			proc(3010, "msedgewebview2.exe", 402),
			proc(3020, "momo-core.exe", 88),
		],
		history: line(690 * MB),
	};
	const closed = {
		cpuPercent: 0,
		bytes: 183 * MB,
		processCount: 1,
		groups: [
			{
				tag: "d".repeat(32),
				totalBytes: 183 * MB,
				totalCpuMs: 0,
				processCount: 1,
				topProcesses: [proc(5101, "next-server", 183)],
			},
		],
		history: line(183 * MB),
	};
	const totalBytes = workspaces.reduce((n, w) => n + w.bytes, 0) + app.bytes + closed.bytes;
	const ptys = [
		{
			id: "fixture-terminal",
			incarnation: "fixture-run",
			// Main's owner key: the owner window's webContents id and the tab id (`terminalOwnerKey`).
			owner: "7:tab-1",
			ownerLabel: "Fix the flaky sidebar test",
			pid: 4732,
			session: null,
			title: "Workspace shell",
			cwd: "/work/momo",
			shell: "zsh",
			attached: true,
			cpuPercent: 0.4,
			bytes: 24 * MB,
		},
		{
			id: "fixture-dev-server",
			incarnation: "fixture-run-2",
			owner: "7:tab-3",
			ownerLabel: "Migrate the blog to Astro",
			pid: 4811,
			session: null,
			title: "bun run dev",
			cwd: "/work/website",
			shell: "zsh",
			attached: true,
			cpuPercent: 3.2,
			bytes: 212 * MB,
		},
	];
	ptys.forEach((pty, i) => {
		const workspace = workspaces.find(w => w.path === pty.cwd);
		if (workspace) {
			workspace.terminals.push(i);
			workspace.bytes += pty.bytes;
			workspace.cpuPercent += pty.cpuPercent;
			workspace.processCount++;
		}
	});
	const groups: ResourceUsage["groups"] = [];
	workspaces.forEach((w, i) => {
		let g = groups.find(g => g.key === w.repo);
		if (!g) {
			g = { key: w.repo, name: w.repoName, bots: false, workspaces: [], bytes: 0, cpuPercent: 0 };
			groups.push(g);
		}
		g.workspaces.push(i);
		g.bytes += w.bytes;
		g.cpuPercent = (g.cpuPercent ?? 0) + w.cpuPercent;
	});
	const terminalBytes = ptys.reduce((n, pty) => n + pty.bytes, 0);
	return {
		sampledAtMs: Date.now(),
		totalBytes: totalBytes + terminalBytes,
		systemBytes: 16 * GB,
		availableBytes: 5.4 * GB,
		cpuCores: 8,
		ptys,
		terminalBytes,
		agentBytes: totalBytes - app.bytes,
		groups,
		workspaces,
		app,
		closed,
		history: line(totalBytes),
		ms: 74,
	};
}

function worktree(
	path: string,
	repo: string,
	sizeBytes: number,
	main: boolean,
	extra: Partial<SpaceWorktree> = {},
): SpaceWorktree {
	const items = [
		{ name: "node_modules", kind: "directory" as const, share: 0.62 },
		{ name: "out", kind: "directory" as const, share: 0.18 },
		{ name: "src", kind: "directory" as const, share: 0.12 },
		{ name: ".git", kind: "file" as const, share: 0.05 },
		{ name: "bun.lock", kind: "file" as const, share: 0.03 },
	];
	return {
		id: path,
		path,
		repo,
		repoName: repo.split("/").pop(),
		main,
		status: "ok",
		scannedAt: Date.now() - 3 * 60_000,
		sizeBytes,
		reclaimableBytes: main ? 0 : sizeBytes,
		skippedEntryCount: 0,
		topLevelItems: items.map(item => ({
			name: item.name,
			path: `${path}/${item.name}`,
			kind: item.kind,
			sizeBytes: Math.round(sizeBytes * item.share),
		})),
		omittedTopLevelItemCount: 0,
		omittedTopLevelSizeBytes: 0,
		ms: 1800,
		...extra,
	};
}

export function spaceStateFixture(): SpaceState {
	const worktrees = [
		worktree("/work/momo", "/work/momo", 4.6 * GB, true),
		worktree("/Users/me/.omp/wt/momo-settings-dark-mode", "/work/momo", 1.9 * GB, false, {
			branch: "settings-dark-mode",
		}),
		worktree("/Users/me/.omp/wt/momo-flaky-sidebar", "/work/momo", 1.2 * GB, false, { branch: "fix/flaky-sidebar" }),
		worktree("/work/website", "/work/website", 820 * MB, true),
		worktree("/Users/me/.omp/wt/website-astro", "/work/website", 0, false, {
			status: "missing",
			error: "ENOENT",
			sizeBytes: 0,
			reclaimableBytes: 0,
			topLevelItems: [],
		}),
	];
	const repos = ["/work/momo", "/work/website"].map(repo => {
		const rows = worktrees.filter(w => w.repo === repo);
		return {
			repo,
			name: repo.split("/").pop() ?? repo,
			worktreeCount: rows.length,
			scannedWorktreeCount: rows.filter(w => w.status === "ok").length,
			unavailableWorktreeCount: rows.filter(w => w.status !== "ok").length,
			totalBytes: rows.reduce((n, w) => n + w.sizeBytes, 0),
			reclaimableBytes: rows.reduce((n, w) => n + w.reclaimableBytes, 0),
		};
	});
	return {
		scanning: false,
		snapshot: {
			version: 1,
			analysis: {
				scannedAt: Date.now() - 3 * 60_000,
				totalBytes: worktrees.reduce((n, w) => n + w.sizeBytes, 0),
				reclaimableBytes: worktrees.reduce((n, w) => n + w.reclaimableBytes, 0),
				worktreeCount: worktrees.length,
				scannedWorktreeCount: 4,
				unavailableWorktreeCount: 1,
				repos,
				worktrees,
				ms: 9400,
			},
			history: {
				measuredAt: Date.now() - 3 * 60_000,
				totalBytes: 2.3 * GB,
				rows: [
					{ source: "omp", paths: ["~/.omp/agent/sessions"], status: "ok", bytes: 640 * MB },
					{
						source: "direct-api",
						paths: ["~/Library/Application Support/momo/agent-journals"],
						status: "ok",
						bytes: 12 * MB,
					},
					{ source: "claude", paths: ["~/.claude/projects"], status: "ok", bytes: 1.4 * GB },
					{
						source: "codex",
						paths: ["~/.codex/sessions", "~/.codex/archived_sessions"],
						status: "ok",
						bytes: 280 * MB,
					},
					{ source: "gemini", paths: ["~/.gemini/tmp"], status: "missing", bytes: 0 },
				],
				ms: 2100,
			},
		},
	};
}

/** The cleanup scan over the storage fixture: one removable, others kept by named protections. */
export function cleanupFixture(): CleanupScan {
	const base = {
		repo: "/work/momo",
		repoName: "momo",
		main: false,
		dirtyFileCount: 0,
		atRiskFiles: [],
		atRiskCount: 0,
		processesKnown: true,
	};
	return {
		scannedAt: Date.now(),
		ms: 1200,
		candidates: [
			{ ...base, path: "/work/momo", main: true, reasons: [], blockers: ["main-worktree"], removable: false },
			{
				...base,
				path: "/Users/me/.omp/wt/momo-flaky-sidebar",
				branch: "fix/flaky-sidebar",
				reasons: ["merged"],
				blockers: [],
				removable: true,
			},
			{
				...base,
				path: "/Users/me/.omp/wt/momo-settings-dark-mode",
				branch: "settings-dark-mode",
				reasons: [],
				blockers: ["live-agent", "open-tab", "dirty-files", "unpushed-commits"],
				removable: false,
				dirtyFileCount: 3,
				unpushedCount: 2,
			},
			{
				...base,
				path: "/Users/me/.omp/wt/momo-env-only",
				branch: "spike/env",
				reasons: ["unchanged"],
				blockers: ["ignored-files"],
				removable: false,
				atRiskFiles: [".env"],
				atRiskCount: 1,
			},
		],
	};
}

/** Automatic cleanup as the first run after the update left it: a preview nobody has seen yet. */
export function autoCleanupFixture(previewSeen = false): AutoCleanupReport {
	const now = Date.now();
	const preview: AutoCleanupRun = {
		id: "preview-1",
		trigger: "startup",
		startedAt: now - 3 * 60_000,
		finishedAt: now - 3 * 60_000 + 4200,
		preview: true,
		counts: { "would-remove": 2, kept: 1 },
		freedBytes: 0,
		rows: [
			{
				path: "/Users/me/.omp/wt/momo-flaky-sidebar",
				repoName: "momo",
				branch: "fix/flaky-sidebar",
				outcome: "would-remove",
				reason: "merged",
				sizeBytes: 1.2 * 1024 ** 3,
			},
			{
				path: "/Users/me/.omp/wt/momo-nightly-routine",
				repoName: "momo",
				branch: "omp/agent/nightly",
				outcome: "would-remove",
				reason: "automation-run",
				sizeBytes: 340 * 1024 ** 2,
			},
			{
				path: "/Users/me/.omp/wt/momo-env-only",
				repoName: "momo",
				branch: "spike/env",
				outcome: "kept",
				reason: "unchanged",
				keepCause: "ignored-files",
			},
		],
	};
	const removed: AutoCleanupRun = {
		...preview,
		id: "run-2",
		trigger: "run-now",
		startedAt: now - 60_000,
		finishedAt: now - 55_000,
		preview: false,
		counts: { removed: 2, kept: 1 },
		freedBytes: 1.2 * 1024 ** 3 + 340 * 1024 ** 2,
		rows: preview.rows.map(row =>
			row.outcome === "would-remove"
				? { ...row, outcome: "removed", ...(row.reason === "merged" ? {} : { branchKept: row.branch }) }
				: row,
		),
	};
	return {
		rules: defaultAutoCleanupRules(),
		projects: {},
		runs: previewSeen ? [removed, preview] : [preview],
		running: false,
		nextRunAt: now + 57 * 60_000,
		automatic: true,
		previewPending: previewSeen ? null : preview,
		previewSeen,
		upgradeAt: now - 5 * 60_000,
		knownProjects: [
			{ path: "/work/momo", name: "momo" },
			{ path: "/work/site", name: "site" },
		],
	};
}

/** A paired host's reading (`host.resources.get`): a larger machine holding the same work. */
export function hostResourceUsageFixture(): ResourceUsage {
	return { ...resourceUsageFixture(), systemBytes: 64 * GB, availableBytes: 40.5 * GB };
}
