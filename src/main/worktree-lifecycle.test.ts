import * as fs from "node:fs/promises";
import * as os from "node:os";
import * as path from "node:path";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { IPC_EVENTS, type IpcTabWorktree, type IpcWorktreeNotice, type IpcWorktreePrompt } from "../shared/ipc-types";
import type { LifecycleWorktree } from "./local/git/session-worktree";
import { gitSync, initRepo, pathExists, stockShapedWorktree } from "./local/git/test-repos";
import type { BridgeClient } from "./local/types";
import {
	decideWorktreeStart,
	isWorktreeStartCandidate,
	type LifecycleSettings,
	type TabSpawnFacts,
	WorktreeLifecycle,
	type WorktreeLifecycleOptions,
	type WorktreePromptCall,
	WorktreePrompts,
	type WorktreeWindows,
} from "./worktree-lifecycle";

const WIN = 1;
/**
 * A question appears after the lifecycle's git reads (status, rev-list, merge-base). expect.poll's 1 s default is
 * shorter than those on a loaded windows-latest runner, where one git process can pass a second (win-platform,
 * run 40111321215).
 */
const ASKED = { timeout: 20_000 };

/** One live window that records what main pushes to it. */
function fakeWindows(live: number[] = [WIN]) {
	const sent: Array<{ winId: number; channel: string; payload: unknown }> = [];
	const windows: WorktreeWindows = {
		live: () => live,
		send: (winId, channel, payload) => sent.push({ winId, channel, payload }),
	};
	const prompts = () =>
		(sent.filter(entry => entry.channel === IPC_EVENTS.WORKTREE_PROMPTS).at(-1)?.payload ??
			[]) as IpcWorktreePrompt[];
	const notices = () =>
		sent
			.filter(entry => entry.channel === IPC_EVENTS.WORKTREE_NOTICE)
			.map(entry => entry.payload as IpcWorktreeNotice);
	return { windows, sent, prompts, notices, live };
}

/**
 * momo-core's question list (`crates/core/src/worktree_prompts.rs`, which has its own tests), reduced to what the
 * lifecycle hears: an ask held until `answer` or a withdrawal, the window's open list pushed on every change.
 */
function fakePromptCore(windows: WorktreeWindows) {
	const open: Array<{ win: number; prompt: IpcWorktreePrompt; tab?: string; resolve(accept: boolean): void }> = [];
	let next = 0;
	const push = (win: number) =>
		windows.send(
			win,
			IPC_EVENTS.WORKTREE_PROMPTS,
			open.filter(entry => entry.win === win).map(entry => entry.prompt),
		);
	const settle = (accept: boolean, matches: (entry: (typeof open)[number]) => boolean) => {
		for (const entry of open.filter(matches)) {
			open.splice(open.indexOf(entry), 1);
			entry.resolve(accept);
			push(entry.win);
		}
	};
	const call: WorktreePromptCall = (method, params) => {
		if (method === "worktree.promptWithdraw") {
			settle(false, entry => entry.tab === params.tab || entry.win === params.win);
			return Promise.resolve(null);
		}
		const { promise, resolve } = Promise.withResolvers<boolean>();
		const win = params.win as number;
		const prompt = { id: `wt-${++next}`, ...(params.prompt as object) } as IpcWorktreePrompt;
		open.push({ win, prompt, tab: params.tab as string | undefined, resolve });
		push(win);
		return promise;
	};
	return {
		call,
		answer: (win: number, id: string, accept: boolean) =>
			settle(accept, entry => entry.win === win && entry.prompt.id === id),
	};
}

function fakeBridge(handlers: Record<string, () => unknown>) {
	const calls: string[] = [];
	const params: Array<{ method: string; params: unknown }> = [];
	let connected = true;
	const bridge: BridgeClient = {
		get connected() {
			return connected;
		},
		request: async <T>(method: string, payload?: unknown): Promise<T> => {
			calls.push(method);
			params.push({ method, params: payload });
			const handler = handlers[method];
			if (!handler) throw new Error(`unsupported_omp: ${method}`);
			return (await handler()) as T;
		},
	};
	return {
		bridge,
		calls,
		params,
		disconnect: () => {
			connected = false;
		},
	};
}

const settings = (patch: Partial<LifecycleSettings> = {}): LifecycleSettings => ({
	onStart: "create",
	onExit: "keep",
	eligible: true,
	...patch,
});

describe("decideWorktreeStart (interactive-mode.ts 7716-7720)", () => {
	it.each([
		[null, "skip"],
		[settings({ onStart: "off" }), "skip"],
		[settings({ onStart: "create", eligible: false }), "skip"],
		[settings({ onStart: "ask", eligible: false }), "skip"],
		[settings({ onStart: "create" }), "create"],
		[settings({ onStart: "ask" }), "ask"],
	])("%o → %s", (input, action) => {
		expect(decideWorktreeStart(input)).toBe(action);
	});
});

describe("isWorktreeStartCandidate", () => {
	const fresh: TabSpawnFacts = { kind: "agent", fresh: true, placeholder: false, deferStart: false };
	const binding: IpcTabWorktree = { name: "fix", branch: "omp/gui/fix", baseCwd: "/repo", path: "/wt/gui-fix" };

	it("takes a new agent tab on this machine", () => {
		expect(isWorktreeStartCandidate(fresh)).toBe(true);
	});

	it.each<[string, Partial<TabSpawnFacts>]>([
		["a chat tab", { kind: "chat" }],
		["a resumed session", { sessionPath: "/s/one.jsonl" }],
		["a non-fresh spawn", { fresh: false }],
		["a paired host's tab", { device: "host-1" }],
		["a worktree-dialog tab", { worktree: binding }],
		["the startup placeholder", { placeholder: true }],
		["a restored tab", { deferStart: true }],
	])("skips %s", (_label, patch) => {
		expect(isWorktreeStartCandidate({ ...fresh, ...patch })).toBe(false);
	});
});

describe("WorktreePrompts", () => {
	function recording(answer: () => Promise<unknown> = () => Promise.resolve(true)) {
		const calls: Array<{ method: string; params: Record<string, unknown> }> = [];
		const call: WorktreePromptCall = (method, params) => {
			calls.push({ method, params });
			return answer();
		};
		return { calls, call };
	}

	it("asks the core in the window, holds the answer, and withdraws a tab's or a window's questions", async () => {
		const core = recording();
		const prompts = new WorktreePrompts(fakeWindows([WIN, 2]).windows, core.call);
		expect(await prompts.ask(2, { kind: "start", cwd: "/repo" }, "tab-2")).toBe(true);
		prompts.withdrawTab("tab-2");
		prompts.windowClosed(2);
		expect(core.calls).toEqual([
			{ method: "worktree.promptAsk", params: { win: 2, prompt: { kind: "start", cwd: "/repo" }, tab: "tab-2" } },
			{ method: "worktree.promptWithdraw", params: { tab: "tab-2" } },
			{ method: "worktree.promptWithdraw", params: { win: 2 } },
		]);
	});

	it("falls back to another live window, and says no when none is left or the core ends first", async () => {
		const core = recording();
		void new WorktreePrompts(fakeWindows([2]).windows, core.call).ask(WIN, { kind: "start", cwd: "/repo" });
		expect(core.calls[0]?.params.win).toBe(2);
		const nobody = recording();
		expect(
			await new WorktreePrompts(fakeWindows([]).windows, nobody.call).ask(WIN, { kind: "start", cwd: "/r" }),
		).toBe(false);
		expect(nobody.calls).toEqual([]);
		const gone = recording(() => Promise.reject(new Error("core exited")));
		expect(await new WorktreePrompts(fakeWindows().windows, gone.call).ask(WIN, { kind: "start", cwd: "/r" })).toBe(
			false,
		);
	});
});

describe("WorktreeLifecycle", () => {
	let scratch: string;
	let repo: string;
	let root: string;
	let bound: Map<string, IpcTabWorktree>;
	let liveTabs: Set<string>;

	beforeEach(async () => {
		scratch = await fs.realpath(await fs.mkdtemp(path.join(os.tmpdir(), "omp-wt-lifecycle-")));
		repo = path.join(scratch, "repo");
		root = path.join(scratch, "wt");
		await initRepo(repo);
		bound = new Map();
		liveTabs = new Set(["tab"]);
	});

	afterEach(async () => {
		await fs.rm(scratch, { recursive: true, force: true });
	});

	function setup(live: number[] = [WIN], options: WorktreeLifecycleOptions = {}) {
		const ui = fakeWindows(live);
		const core = fakePromptCore(ui.windows);
		const lifecycle = new WorktreeLifecycle(
			{
				bind: (tabId, worktree) => {
					if (!liveTabs.has(tabId)) return false;
					bound.set(tabId, worktree);
					return true;
				},
			},
			new WorktreePrompts(ui.windows, core.call),
			ui.windows,
			options,
		);
		/** Waits for every exit under way. */
		const settle = () => lifecycle.finalize({ prepare: async () => {}, release: async () => {} });
		return { ui, core, lifecycle, settle };
	}

	/** A bridge whose create step makes a stock-shaped worktree in the temp repo. */
	function creatingBridge(policy: LifecycleSettings, name = "20261009-120000") {
		let created: LifecycleWorktree | undefined;
		const fake = fakeBridge({
			worktree_lifecycle_settings: () => policy,
			worktree_lifecycle_create: async () => {
				created = await stockShapedWorktree(repo, root, name);
				return created;
			},
		});
		return { ...fake, created: () => created };
	}

	it("starts an onStart=create tab in a new worktree bound to it", async () => {
		const { lifecycle } = setup();
		const fake = creatingBridge(settings({ onStart: "create" }));
		const cwd = await lifecycle.startGate("tab", WIN)(fake.bridge, repo);
		const created = fake.created();
		expect(cwd).toBe(created?.path);
		expect(bound.get("tab")).toEqual({
			name: created?.branch,
			branch: created?.branch,
			baseCwd: repo,
			path: created?.path,
			lifecycle: true,
		});
		expect(lifecycle.owns("tab")).toBe(true);
	});

	it("asks stock for the user's branch prefix when one is set, and for stock's own name otherwise", async () => {
		const prefixed = setup([WIN], { branchPrefix: () => "alice/" });
		const withPrefix = creatingBridge(settings({ onStart: "create" }));
		await prefixed.lifecycle.startGate("tab", WIN)(withPrefix.bridge, repo);
		expect(withPrefix.params.find(call => call.method === "worktree_lifecycle_create")?.params).toEqual({
			branchPrefix: "alice/",
		});

		const plain = setup();
		const withoutPrefix = creatingBridge(settings({ onStart: "create" }), "20261009-120001");
		await plain.lifecycle.startGate("tab2", WIN)(withoutPrefix.bridge, repo);
		expect(withoutPrefix.params.find(call => call.method === "worktree_lifecycle_create")?.params).toBeUndefined();
	});

	it("does nothing when onStart is off, the cwd is not eligible, or omp lacks the feature", async () => {
		const { lifecycle } = setup();
		for (const policy of [settings({ onStart: "off" }), settings({ eligible: false })]) {
			const fake = creatingBridge(policy);
			expect(await lifecycle.startGate("tab", WIN)(fake.bridge, repo)).toBeNull();
			expect(fake.calls).toEqual(["worktree_lifecycle_settings"]);
		}
		const old = fakeBridge({});
		expect(await lifecycle.startGate("tab", WIN)(old.bridge, repo)).toBeNull();
		expect(bound.size).toBe(0);
	});

	it("asks under onStart=ask and creates nothing on no", async () => {
		const { lifecycle, core, ui } = setup();
		const fake = creatingBridge(settings({ onStart: "ask" }));
		const gate = lifecycle.startGate("tab", WIN)(fake.bridge, repo);
		await expect.poll(() => ui.prompts(), ASKED).toEqual([expect.objectContaining({ kind: "start", cwd: repo })]);
		core.answer(WIN, ui.prompts()[0]?.id ?? "", false);
		expect(await gate).toBeNull();
		expect(fake.calls).toEqual(["worktree_lifecycle_settings"]);

		const yes = creatingBridge(settings({ onStart: "ask" }), "20261009-120001");
		const accepted = lifecycle.startGate("tab", WIN)(yes.bridge, repo);
		await expect.poll(() => ui.prompts(), ASKED).toHaveLength(1);
		core.answer(WIN, ui.prompts()[0]?.id ?? "", true);
		expect(await accepted).toBe(yes.created()?.path);
	});

	it("reports a failed creation and starts in the checkout", async () => {
		const { lifecycle, ui } = setup();
		const fake = fakeBridge({
			worktree_lifecycle_settings: () => settings(),
			worktree_lifecycle_create: () => {
				throw new Error("Branch 'wt/x' already exists; pick another name.");
			},
		});
		expect(await lifecycle.startGate("tab", WIN)(fake.bridge, repo)).toBeNull();
		expect(ui.notices()).toEqual([
			{ kind: "create-failed", cwd: repo, message: "Branch 'wt/x' already exists; pick another name." },
		]);
	});

	it("creates nothing for a tab closed while it was asked about", async () => {
		const { lifecycle, ui } = setup();
		const fake = creatingBridge(settings({ onStart: "ask" }));
		const gate = lifecycle.startGate("tab", WIN)(fake.bridge, repo);
		await expect.poll(() => ui.prompts(), ASKED).toHaveLength(1);
		fake.disconnect();
		lifecycle.released("tab", Promise.resolve());
		expect(await gate).toBeNull();
		expect(ui.prompts()).toEqual([]);
		expect(fake.calls).toEqual(["worktree_lifecycle_settings"]);
	});

	async function startOwned(lifecycle: WorktreeLifecycle, onExit: LifecycleSettings["onExit"]) {
		const fake = creatingBridge(settings({ onExit }));
		await lifecycle.startGate("tab", WIN)(fake.bridge, repo);
		const created = fake.created();
		if (!created) throw new Error("no worktree");
		return created;
	}

	it("keeps the worktree under onExit=keep, dirty or not, without asking", async () => {
		const { lifecycle, settle, ui } = setup();
		const wt = await startOwned(lifecycle, "keep");
		lifecycle.released("tab", Promise.resolve());
		await settle();
		expect(await pathExists(wt.path)).toBe(true);
		expect(ui.prompts()).toEqual([]);
	});

	it("removes a clean worktree and its branch silently under onExit=remove, once the omp exited", async () => {
		const { lifecycle, settle, ui } = setup();
		const wt = await startOwned(lifecycle, "remove");
		const exited = Promise.withResolvers<void>();
		lifecycle.released("tab", exited.promise);
		expect(await pathExists(wt.path)).toBe(true);
		exited.resolve();
		await settle();
		expect(await pathExists(wt.path)).toBe(false);
		expect(gitSync(repo, "branch", "--list", wt.branch)).toBe("");
		expect(ui.prompts()).toEqual([]);
		expect(lifecycle.owns("tab")).toBe(false);
	});

	it("asks before removing a dirty worktree under onExit=remove and keeps it on no", async () => {
		const { lifecycle, core, settle, ui } = setup();
		const wt = await startOwned(lifecycle, "remove");
		await fs.writeFile(path.join(wt.path, "work.txt"), "unsaved");
		lifecycle.released("tab", Promise.resolve());
		await expect
			.poll(() => ui.prompts(), ASKED)
			.toEqual([
				expect.objectContaining({
					kind: "exit",
					path: wt.path,
					branch: wt.branch,
					dirty: true,
					moved: false,
					offBranch: false,
				}),
			]);
		core.answer(WIN, ui.prompts()[0]?.id ?? "", false);
		await settle();
		expect(await fs.readFile(path.join(wt.path, "work.txt"), "utf8")).toBe("unsaved");
	});

	it("removes a worktree with new commits on yes but keeps its branch", async () => {
		const { lifecycle, core, settle, ui } = setup();
		const wt = await startOwned(lifecycle, "remove");
		await fs.writeFile(path.join(wt.path, "work.txt"), "done");
		gitSync(wt.path, "add", ".");
		gitSync(wt.path, "commit", "-q", "-m", "work");
		lifecycle.released("tab", Promise.resolve());
		await expect.poll(() => ui.prompts(), ASKED).toEqual([expect.objectContaining({ moved: true, dirty: false })]);
		core.answer(WIN, ui.prompts()[0]?.id ?? "", true);
		await settle();
		expect(await pathExists(wt.path)).toBe(false);
		expect(gitSync(repo, "branch", "--list", wt.branch)).toContain(wt.branch);
	});

	it("asks for every worktree under onExit=ask, clean ones included", async () => {
		const { lifecycle, core, settle, ui } = setup();
		const wt = await startOwned(lifecycle, "ask");
		lifecycle.released("tab", Promise.resolve());
		await expect.poll(() => ui.prompts(), ASKED).toEqual([expect.objectContaining({ kind: "exit", dirty: false })]);
		core.answer(WIN, ui.prompts()[0]?.id ?? "", true);
		await settle();
		expect(await pathExists(wt.path)).toBe(false);
	});

	it("keeps a worktree that changed after removal was approved", async () => {
		const { lifecycle, core, settle, ui } = setup();
		const wt = await startOwned(lifecycle, "ask");
		lifecycle.released("tab", Promise.resolve());
		await expect.poll(() => ui.prompts(), ASKED).toHaveLength(1);
		await fs.writeFile(path.join(wt.path, "late.txt"), "written while the question was open");
		core.answer(WIN, ui.prompts()[0]?.id ?? "", true);
		await settle();
		expect(await pathExists(path.join(wt.path, "late.txt"))).toBe(true);
		expect(ui.notices()).toEqual([{ kind: "kept-changed", path: wt.path }]);
	});

	it("keeps a dirty worktree when no window can ask", async () => {
		const { lifecycle, settle, ui } = setup();
		const wt = await startOwned(lifecycle, "remove");
		await fs.writeFile(path.join(wt.path, "work.txt"), "unsaved");
		ui.live.length = 0;
		lifecycle.released("tab", Promise.resolve());
		await settle();
		expect(await pathExists(path.join(wt.path, "work.txt"))).toBe(true);
	});

	it("applies the onExit value read at close over the one read at start", async () => {
		const { lifecycle, settle } = setup();
		const wt = await startOwned(lifecycle, "keep");
		await lifecycle.refreshExitPolicy("tab", async () => settings({ onExit: "remove" }));
		lifecycle.released("tab", Promise.resolve());
		await settle();
		expect(await pathExists(wt.path)).toBe(false);
	});

	it("treats a tab closed while its worktree was created as exited", async () => {
		const { lifecycle, settle } = setup();
		liveTabs.clear();
		const fake = creatingBridge(settings({ onExit: "remove" }));
		expect(await lifecycle.startGate("tab", WIN)(fake.bridge, repo)).toBeNull();
		await settle();
		const created = fake.created();
		expect(created && (await pathExists(created.path))).toBe(false);
	});

	it("keeps the worktree and says so when the closed tab's omp does not exit in time", async () => {
		const { lifecycle, settle, ui } = setup([WIN], { processExitTimeoutMs: 20 });
		const wt = await startOwned(lifecycle, "remove");
		lifecycle.released("tab", new Promise<void>(() => {}));
		await settle();
		expect(await pathExists(wt.path)).toBe(true);
		expect(gitSync(repo, "branch", "--list", wt.branch)).toContain(wt.branch);
		expect(ui.notices()).toEqual([{ kind: "kept-running", path: wt.path }]);
		expect(ui.prompts()).toEqual([]);
	});

	it("on quit stops each owner's run, asks while windows are up, and releases only the tabs it removes", async () => {
		const { lifecycle, core, ui } = setup();
		const kept = await startOwned(lifecycle, "remove");
		liveTabs.add("other");
		const removed = await lifecycle.startGate("other", WIN)(
			creatingBridge(settings({ onExit: "remove" }), "20261009-120002").bridge,
			repo,
		);
		await fs.writeFile(path.join(kept.path, "work.txt"), "unsaved");
		const prepared: string[] = [];
		const released: string[] = [];
		const done = lifecycle.finalize({
			prepare: async tabId => {
				prepared.push(tabId);
			},
			release: async tabId => {
				released.push(tabId);
			},
		});
		await expect.poll(() => ui.prompts(), ASKED).toHaveLength(1);
		core.answer(WIN, ui.prompts()[0]?.id ?? "", false);
		await done;
		expect(prepared.sort()).toEqual(["other", "tab"]);
		expect(released).toEqual(["other"]);
		expect(await pathExists(kept.path)).toBe(true);
		expect(removed && (await pathExists(removed))).toBe(false);
		expect(lifecycle.owns("tab")).toBe(false);
	});

	it("on quit honors an onExit changed to keep while the tab ran, and runs that exit only once", async () => {
		const { lifecycle } = setup();
		const owned = await startOwned(lifecycle, "remove");
		const released: string[] = [];
		await lifecycle.finalize({
			prepare: async tabId => {
				await lifecycle.refreshExitPolicy(tabId, async () => settings({ onExit: "keep" }));
				// The pool releasing the tab mid-quit must not start a second exit with the old policy.
				lifecycle.released(tabId, Promise.resolve());
			},
			release: async tabId => {
				released.push(tabId);
			},
		});
		expect(released).toEqual([]);
		expect(await pathExists(owned.path)).toBe(true);
		expect(lifecycle.owns("tab")).toBe(false);
	});

	it("on quit keeps a worktree whose omp does not exit after release, and says so", async () => {
		const { lifecycle, ui } = setup([WIN], { processExitTimeoutMs: 20 });
		const wt = await startOwned(lifecycle, "remove");
		const released: string[] = [];
		await lifecycle.finalize({
			prepare: async () => {},
			release: tabId => {
				released.push(tabId);
				return new Promise<void>(() => {});
			},
		});
		expect(released).toEqual(["tab"]);
		expect(await pathExists(wt.path)).toBe(true);
		expect(ui.notices()).toEqual([{ kind: "kept-running", path: wt.path }]);
		expect(lifecycle.owns("tab")).toBe(false);
	});
});
