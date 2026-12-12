import { createHash } from "node:crypto";
import { afterEach, beforeAll, beforeEach, describe, expect, it, type Mock, vi } from "vitest";
import { JUDGE_ASSIST_NEEDS_USER, type NeedsUserResult } from "../../resources/gui-bridge/modes/judge-assist-contracts";
import type { BotQuietKind } from "../shared/bots";
import type { IpcNotifyPayload } from "../shared/ipc-types";
import { botOfFolder, setBotQuietFolders } from "./bots";
import { type AdmitNotification, type LastTurn, quietBotTurn } from "./notify-triage";
import { prepareShellPolicyFixture, type ShellPolicyFixture, shellPolicyFixture } from "./shell-policy-test-rig";
import type { ClientWindow } from "./web/client-window";

// Reference reporter for the isolated shell-policy fixture. Production admission
// and delivery use the core's native pool and the shell's desktop connection.
/** A direct request to a tab's own bridge: no RPC dispatch, so no quota and no driver. */
type BridgeAsk = (method: string, params: unknown, timeoutMs: number) => Promise<unknown>;

interface NotifyTriageDeps {
	admit: AdmitNotification;
	now(): number;
	/** A tab several windows show is one event, whichever of them reports it. */
	isShared(tabId: string): boolean;
	/** The pref `judgeAssist` (default on). */
	judgeEnabled(): boolean;
	/** The bridge of `tabId` when it is a local tab of this machine owned by `win`; undefined for any other. */
	bridgeFor(win: ClientWindow, tabId: string): BridgeAsk | undefined;
	/** The title of a needs-you notice, in the app's language. */
	needsYouTitle(title: string): string;
	/** Hand the notice on (window bookkeeping and the batcher). */
	deliver(win: ClientWindow | null, winId: number, notice: IpcNotifyPayload): void;
	/** The tab's folder and the start of its last finished reply (the pool's last `idle` outcome). */
	lastTurn(tabId: string): LastTurn | undefined;
}

/** The notice kind each per-bot notification switch (`Bot.quiet`, Settings › Bots › Notifications) silences. */
const BOT_QUIET_KIND: Record<"ask" | "completion" | "error", BotQuietKind> = {
	ask: "permission",
	completion: "done",
	error: "failed",
};

/**
 * The owner turned this kind off for the bot whose chat the tab is (Orca's per-bot notification toggles).
 * shortcut: the chat's folder is its last finished turn's, so an ask in a chat's very first turn still notifies; read
 * the tab's own folder if that shows up.
 */
function mutedForBot(kind: "ask" | "completion" | "error", turn: LastTurn | undefined): boolean {
	return Boolean(turn && botOfFolder(turn.cwd)?.quiet?.includes(BOT_QUIET_KIND[kind]));
}

interface NotifyCaller {
	readonly win: ClientWindow | null;
	/** The Electron window of a desktop caller; null for a web caller (its page already checked its own focus). */
	readonly browserWindow: { isFocused(): boolean } | null;
}

async function asksTheUser(ask: BridgeAsk, timeoutMs: number): Promise<boolean> {
	const expired = Promise.withResolvers<null>();
	const timer = setTimeout(expired.resolve, timeoutMs, null);
	try {
		const result = (await Promise.race([
			ask(JUDGE_ASSIST_NEEDS_USER, {}, timeoutMs),
			expired.promise,
		])) as NeedsUserResult | null;
		return result?.needsUser === true;
	} catch {
		return false;
	} finally {
		clearTimeout(timer);
	}
}

/** Resolves whether the notice went on to the batcher: false for a quiet bot turn, a repeat, or a malformed one. */
function createNotifyHandler(
	deps: NotifyTriageDeps,
): (caller: NotifyCaller, payload: IpcNotifyPayload) => Promise<boolean> {
	return async (caller, payload) => {
		if (typeof payload?.title !== "string") return false;
		let title = payload.title;
		let kind = payload.kind;
		if (kind !== "completion" && kind !== "error" && kind !== "ask") kind = undefined;
		const body = typeof payload.body === "string" ? payload.body : undefined;
		const tabId = typeof payload.tabId === "string" ? payload.tabId : undefined;
		// Before the dedupe: a quiet turn takes no slot from a real notice.
		if (kind === "completion" && tabId && quietBotTurn(deps.lastTurn(tabId))) return false;
		if (kind && tabId && mutedForBot(kind, deps.lastTurn(tabId))) return false;
		const win = caller.win;
		const winId = win?.webContents.id ?? 0;
		const scope = tabId && deps.isShared(tabId) ? `tab:${tabId}` : String(winId);
		// Hash the original JS key as UTF-16 units. Admission never receives the title, body or tab identifier.
		const digest = createHash("sha256")
			.update(scope, "utf16le")
			.update(title, "utf16le")
			.update(`${payload.body ?? ""}`, "utf16le")
			.digest("hex");
		const plan = await deps.admit({
			digest,
			now: deps.now(),
			completion: kind === "completion",
			hasTabWindow: Boolean(win && tabId),
		});
		if (plan === "drop") return false;

		if (plan !== "deliver" && win && tabId && !win.isDestroyed() && deps.judgeEnabled()) {
			const ask = deps.bridgeFor(win, tabId);
			// Re-read the window after the stock answer, with no await between focus and delivery.
			if (ask && (await asksTheUser(ask, plan.judgeTimeoutMs)) && !caller.browserWindow?.isFocused()) {
				title = deps.needsYouTitle(title);
				kind = "ask";
			}
		}
		deps.deliver(win, winId, { title, body, tabId, kind });
		return true;
	};
}

function windowWithId(id: number): ClientWindow {
	return { webContents: { id, send: () => {} }, isDestroyed: () => false, once: () => {}, removeListener: () => {} };
}

const WIN_1 = windowWithId(1);
const WIN_2 = windowWithId(2);

const caller = (win: ClientWindow, focused = false): NotifyCaller => ({
	win,
	browserWindow: { isFocused: () => focused },
});

const completion = (tabId = "t1"): IpcNotifyPayload => ({
	title: "Back task",
	body: "Two ways to go. Which one?",
	tabId,
	kind: "completion",
});

interface World {
	delivered: Array<{ winId: number; notice: IpcNotifyPayload }>;
	admit: Mock<AdmitNotification>;
	ask: ReturnType<typeof vi.fn<BridgeAsk>>;
	bridgeFor: ReturnType<typeof vi.fn<(win: ClientWindow, tabId: string) => BridgeAsk | undefined>>;
	enabled: { current: boolean };
	shared: Set<string>;
	clock: { now: number };
	turns: Map<string, { cwd?: string; reply?: string }>;
	notify: (callerArg: NotifyCaller, payload: IpcNotifyPayload) => Promise<boolean>;
}

function build(answer: BridgeAsk = async () => ({ needsUser: true })): World {
	const delivered: World["delivered"] = [];
	const admit = vi.fn<AdmitNotification>(report => fixture.call("app.admitNotification", report));
	const ask = vi.fn<BridgeAsk>(answer);
	const bridgeFor = vi.fn((_win: ClientWindow, _tabId: string): BridgeAsk | undefined => ask);
	const enabled = { current: true };
	const shared = new Set<string>();
	const clock = { now: 1_000 };
	const turns = new Map<string, { cwd?: string; reply?: string }>();
	const notify = createNotifyHandler({
		admit,
		now: () => clock.now,
		isShared: tabId => shared.has(tabId),
		judgeEnabled: () => enabled.current,
		bridgeFor,
		needsYouTitle: title => `Needs input · ${title}`,
		deliver: (_win, winId, notice) => void delivered.push({ winId, notice }),
		lastTurn: tabId => turns.get(tabId),
	});
	return { delivered, admit, ask, bridgeFor, enabled, shared, clock, turns, notify };
}

let fixture: ShellPolicyFixture;
beforeAll(prepareShellPolicyFixture, 180_000);
beforeEach(async () => {
	fixture = await shellPolicyFixture();
	vi.useFakeTimers();
});

afterEach(async () => {
	vi.useRealTimers();
	await fixture.close();
});

describe("a completion the judge says waits for the person", () => {
	it("is handed on as an ask titled with the tab, with the same body and tab", async () => {
		const world = build();
		await world.notify(caller(WIN_1), completion());
		expect(world.ask).toHaveBeenCalledExactlyOnceWith(JUDGE_ASSIST_NEEDS_USER, {}, 2500);
		expect(world.delivered).toEqual([
			{
				winId: 1,
				notice: {
					title: "Needs input · Back task",
					body: "Two ways to go. Which one?",
					tabId: "t1",
					kind: "ask",
				},
			},
		]);
	});
});

describe("anything else is today's notification, untouched", () => {
	it.each([
		["no decision", async () => ({ needsUser: null })],
		["a no", async () => ({ needsUser: false })],
		["an unreadable answer", async () => ({})],
		["a rejected request", async (): Promise<unknown> => Promise.reject(new Error("bridge down"))],
	])("%s", async (_label, answer) => {
		const world = build(answer);
		await world.notify(caller(WIN_1), completion());
		expect(world.ask).toHaveBeenCalledTimes(1);
		expect(world.delivered).toEqual([{ winId: 1, notice: completion() }]);
	});

	it("a bridge that never answers costs one limit, then the completion shows", async () => {
		const started = Promise.withResolvers<void>();
		const answer = Promise.withResolvers<{ needsUser: true }>();
		const world = build(() => {
			started.resolve();
			return answer.promise;
		});
		let settled = false;
		const pending = world.notify(caller(WIN_1), completion()).then(() => {
			settled = true;
		});
		await started.promise;
		await vi.advanceTimersByTimeAsync(2499);
		expect(settled).toBe(false);
		await vi.advanceTimersByTimeAsync(1);
		await pending;
		answer.resolve({ needsUser: true });
		await Promise.resolve();
		expect(world.delivered).toEqual([{ winId: 1, notice: completion() }]);
	});

	it("with the pref off, the bridge is never reached", async () => {
		const world = build();
		world.enabled.current = false;
		await world.notify(caller(WIN_1), completion());
		expect(world.bridgeFor).not.toHaveBeenCalled();
		expect(world.ask).not.toHaveBeenCalled();
		expect(world.delivered).toEqual([{ winId: 1, notice: completion() }]);
	});

	it("a tab that is not a local tab of this machine (a paired host's, a hosted view) is never asked", async () => {
		const world = build();
		world.bridgeFor.mockReturnValue(undefined);
		await world.notify(caller(WIN_1), completion("remote"));
		expect(world.bridgeFor).toHaveBeenCalledWith(WIN_1, "remote");
		expect(world.ask).not.toHaveBeenCalled();
		expect(world.delivered).toEqual([{ winId: 1, notice: completion("remote") }]);
	});

	it.each(["error", "ask"] as const)("a %s notification is never asked", async kind => {
		const world = build();
		await world.notify(caller(WIN_1), { ...completion(), kind });
		expect(world.bridgeFor).not.toHaveBeenCalled();
		expect(world.delivered).toEqual([{ winId: 1, notice: { ...completion(), kind } }]);
	});

	it("a notice without a kind or a tab is never asked", async () => {
		const world = build();
		await world.notify(caller(WIN_1), { title: "Plain" });
		await world.notify(caller(WIN_1), { title: "No tab", kind: "completion" });
		expect(world.bridgeFor).not.toHaveBeenCalled();
		expect(world.delivered.map(entry => entry.notice.title)).toEqual(["Plain", "No tab"]);
	});

	it("the person came back while the judge answered: the notification shows as it was sent", async () => {
		const world = build();
		const comingBack = { focused: false };
		const live: NotifyCaller = { win: WIN_1, browserWindow: { isFocused: () => comingBack.focused } };
		world.ask.mockImplementation(async () => {
			comingBack.focused = true;
			return { needsUser: true };
		});
		await world.notify(live, completion());
		expect(world.delivered).toEqual([{ winId: 1, notice: completion() }]);
	});

	it("a web caller has no native window to re-check: the answer applies", async () => {
		const world = build();
		await world.notify({ win: WIN_1, browserWindow: null }, completion());
		expect(world.delivered[0]?.notice.kind).toBe("ask");
	});
});

describe("one classification per tab end", () => {
	it("two windows reporting a shared tab's end are one event: one question, one notice", async () => {
		const world = build();
		world.shared.add("t1");
		await Promise.all([world.notify(caller(WIN_1), completion()), world.notify(caller(WIN_2), completion())]);
		expect(world.ask).toHaveBeenCalledTimes(1);
		expect(world.delivered).toHaveLength(1);
		expect(world.delivered[0]?.notice.kind).toBe("ask");
	});

	it("drops a second reporter while the first judge is held, then checks the first window's current focus", async () => {
		const started = Promise.withResolvers<void>();
		const answer = Promise.withResolvers<{ needsUser: true }>();
		const world = build();
		world.ask.mockImplementationOnce(() => {
			started.resolve();
			return answer.promise;
		});
		world.shared.add("t1");
		let focused = false;
		const first = world.notify({ win: WIN_1, browserWindow: { isFocused: () => focused } }, completion());
		await started.promise;
		await world.notify(caller(WIN_2), completion());
		expect(world.ask).toHaveBeenCalledTimes(1);
		expect(world.delivered).toEqual([]);
		focused = true;
		answer.resolve({ needsUser: true });
		await first;
		expect(world.delivered).toEqual([{ winId: 1, notice: completion() }]);
	});

	it("the same window repeating a notice within the window is dropped, and shows again after it", async () => {
		const world = build();
		await world.notify(caller(WIN_1), completion());
		world.clock.now += 1499;
		await world.notify(caller(WIN_1), completion());
		expect(world.delivered).toHaveLength(1);
		world.clock.now += 1;
		await world.notify(caller(WIN_1), completion());
		expect(world.delivered).toHaveLength(2);
		expect(world.ask).toHaveBeenCalledTimes(2);
	});

	it("tabs that are not shared finishing in two windows are two events", async () => {
		const world = build();
		await world.notify(caller(WIN_1), completion("t1"));
		await world.notify(caller(WIN_2), completion("t2"));
		expect(world.ask).toHaveBeenCalledTimes(2);
		expect(world.delivered.map(entry => entry.winId)).toEqual([1, 2]);
	});

	it("compares only the last accepted key, not every key seen in the repeat window", async () => {
		const world = build();
		await world.notify(caller(WIN_1), { title: "first" });
		await world.notify(caller(WIN_1), { title: "second" });
		await world.notify(caller(WIN_1), { title: "first" });
		expect(world.delivered.map(entry => entry.notice.title)).toEqual(["first", "second", "first"]);
	});

	it("preserves the JS concatenated key including lone UTF-16 halves, without sending notice text", async () => {
		const world = build();
		const notice = { title: "private\ud800", body: "ab", tabId: "private tab", extra: 1n };
		await world.notify(caller(WIN_1), notice);
		await world.notify(caller(WIN_1), { title: "private\ud800a", body: "b" });
		await world.notify(caller(WIN_1), { title: "private\ud801a", body: "b" });
		expect(world.delivered.map(entry => entry.notice.title)).toEqual(["private\ud800", "private\ud801a"]);
		expect(world.admit.mock.calls[0]).toEqual([
			{ digest: expect.stringMatching(/^[a-f0-9]{64}$/), now: 1000, completion: false, hasTabWindow: true },
		]);
		expect(world.delivered[0]?.notice).not.toHaveProperty("extra");
	});
});

describe("a payload without a title", () => {
	it("is ignored", async () => {
		const world = build();
		await world.notify(caller(WIN_1), {} as IpcNotifyPayload);
		expect(world.delivered).toEqual([]);
	});
});

describe("a bot chat's quiet turn", () => {
	const folder = "/Users/me/.omp/bots/scout";
	beforeEach(() => setBotQuietFolders([{ folder, quiet: [] }]));
	afterEach(() => setBotQuietFolders([]));

	it("notifies nothing, not even a dedupe slot", async () => {
		const world = build();
		world.turns.set("t1", { cwd: folder, reply: "Looked around: nothing new.\n\n**NO_REPLY**" });
		await world.notify(caller(WIN_1), completion());
		expect(world.admit).not.toHaveBeenCalled();
		expect(world.delivered).toEqual([]);
	});

	it("still notifies a quiet answer outside a bot folder, and a bot's answer that is not quiet", async () => {
		const world = build(async () => ({ needsUser: false }));
		world.turns.set("t1", { cwd: "/Users/me/code/app", reply: "NO_REPLY" });
		world.turns.set("t2", { cwd: folder, reply: "CI is red again: NO_REPLY was not an option." });
		await world.notify(caller(WIN_1), completion("t1"));
		await world.notify(caller(WIN_2), completion("t2"));
		expect(world.delivered).toEqual([
			{ winId: 1, notice: completion("t1") },
			{ winId: 2, notice: completion("t2") },
		]);
	});

	it("notifies nothing of a kind the owner turned off for that bot", async () => {
		setBotQuietFolders([{ folder, quiet: ["done"] }]);
		const world = build(async () => ({ needsUser: false }));
		world.turns.set("t1", { cwd: folder, reply: "Merged the fix." });
		world.turns.set("t2", { cwd: "/Users/me/code/app", reply: "Merged the fix." });
		await world.notify(caller(WIN_1), completion("t1"));
		await world.notify(caller(WIN_2), completion("t2"));
		expect(world.delivered).toEqual([{ winId: 2, notice: completion("t2") }]);
	});
});
