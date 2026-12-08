/**
 * A turn stock gave up on at a provider's limit is taken up again by main (the owner's report, 12 Nov 2026): on his
 * MacBook a session it hosted for the paired desktop ended three turns with the 429 below (the model's weekly limit,
 * 88.9 hours away, past stock's `retry.maxDelayMs`, so stock ended each turn at once) and sat for 37 minutes until
 * another session wrote to it. A real `TurnResume` over one tab, on vitest's clock.
 */
import { EventEmitter } from "node:events";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { IpcScheduledRetry } from "../shared/ipc-types";
import { LIMIT_LOOK_MS, QUOTA_FALLBACK_MS } from "../shared/quota-reset";
import type { RpcCommand, RpcResponse, UsageReport } from "../shared/rpc-types";
import { hub } from "./core/hub";
import type { SidecarLike } from "./sidecar-types";
import {
	type ResumeFact,
	type ResumeLogDetails,
	type ResumeMarker,
	SCHEDULED_RETRY_DELAYS_MS,
	TurnResume,
} from "./turn-resume";

/** The failed reply's `errorMessage` in the session's record, word for word but for the request id. */
const WEEKLY_LIMIT =
	'429 {"type":"error","error":{"type":"rate_limit_error","message":"This request would exceed your account\'s rate limit. Please try again later."},"request_id":"req_011CZ"} retry-after-ms=319918000';
const WEEKLY_LIMIT_MS = 319_918_000;
/** A limit whose error names no wait: the provider's usage report, else the fallback, says when. */
const NO_HINT = "429 usage limit reached for this account";
const HOUR = 3_600_000;

const TAB = "t1";
/**
 * Six-hourly look cadence for tests that advance the full 88.9-hour weekly wait without testing the 10-minute look
 * interval itself (15 looks instead of 533 per world, which exceeded 5 s on loaded Linux CI runners). The 10-minute
 * cadence is covered by "a limit that lifts before its time" and "looks every ten minutes after a relaunch too".
 */
const LONG_WAIT_LOOK_MS = 6 * HOUR;
const activeWorlds: Array<{ dispose(): void }> = [];

/**
 * Vitest's clock moves `ms` and every rule that woke has finished: what the core did after main's last answer (a
 * look's continuation, its log line) reaches main on its next turn, which fake timers never wait for, so the hub's
 * barrier fetches it, and the promises it settles run.
 */
async function advance(ms: number): Promise<void> {
	await vi.advanceTimersByTimeAsync(ms);
	for (let round = 0; round < 3; round++) {
		hub().barrier();
		await vi.advanceTimersByTimeAsync(0);
	}
}

function ok(command: string, data: unknown): RpcResponse {
	return { type: "response", command, success: true, data };
}

function report(resetAt?: number): UsageReport {
	return { provider: "anthropic", fetchedAt: 0, limits: [], ...(resetAt === undefined ? {} : { resetAt }) };
}

interface WorldOptions {
	/** The reports the tab's omp answers `get_usage` with (stock's cached ones); default the one account, limited for a week. */
	usage?: () => UsageReport[];
	/** Stock's `retry.enabled`. */
	retryOn?: boolean;
	/** The tab is a live Autopilot run's: its own quota wait holds the limit. */
	autopilot?: boolean;
	/** What the last process left in the marker file. */
	marker?: ResumeMarker;
	/** How often a limit wait looks whether the limit lifted; default {@link LIMIT_LOOK_MS}. */
	limitLookMs?: number;
}

type World = ReturnType<typeof world>;

/** One tab around a launched `TurnResume`, with the tab's omp as stock answers it. */
function world(patch: Partial<ResumeFact> = {}, options: WorldOptions = {}) {
	const state = {
		fact: {
			tabId: TAB,
			winId: 1,
			cwd: "/work",
			kind: "agent",
			sessionFile: "/s/a.jsonl",
			running: false,
			stopped: false,
			awaitingUi: false,
			awaitingConnection: false,
			...patch,
		} as ResumeFact,
		gone: false,
		frozen: false,
		markers: options.marker ? [options.marker] : ([] as ResumeMarker[]),
		model: { provider: "anthropic", id: "claude-fable-5" },
		chains: { "anthropic/*": ["openai-codex/gpt-6.1-sol"] } as Record<string, string[]>,
		usage: options.usage ?? (() => [report(Date.now() + 7 * 24 * HOUR)]),
		/** Whether stock's `retry` finds a turn that then runs. */
		retryTakes: true,
	};
	const commands: RpcCommand[] = [];
	/** Every `setScheduledRetry` the resume made, in order (`undefined`: cleared). */
	const shown: Array<IpcScheduledRetry | undefined> = [];
	const logs: Array<[string, ResumeLogDetails]> = [];
	let disposed = false;
	const timers = new Set<() => void>();
	const sidecar = Object.assign(new EventEmitter(), {
		status: "ready",
		statusPayload: { status: "ready" },
		rpcClient: {
			command: async (command: RpcCommand): Promise<RpcResponse> => {
				commands.push(command);
				switch (command.type) {
					case "get_settings":
						return ok("get_settings", {
							values: { "retry.enabled": options.retryOn ?? true, "retry.fallbackChains": state.chains },
						});
					case "get_state":
						return ok("get_state", { model: state.model });
					case "get_usage":
						return ok("get_usage", { reports: state.usage() });
					case "retry":
						return ok("retry", { retried: state.retryTakes });
					default:
						return ok(command.type, {});
				}
			},
		},
	}) as unknown as SidecarLike;
	const resume = new TurnResume({
		store: {
			read: () => state.markers,
			write: markers => {
				state.markers = [...markers];
			},
		},
		pool: {
			resumeFacts: () => (state.gone ? [] : [{ ...state.fact }]),
			setAwaitingConnection: (_tab, awaiting) => {
				state.fact.awaitingConnection = awaiting;
			},
			setResuming: () => undefined,
			setCutOff: () => undefined,
			setScheduledRetry: (_tab, retry) => {
				shown.push(retry);
			},
			startTab: () => (state.gone ? null : sidecar),
			tabForSession: path => (path === state.fact.sessionFile ? TAB : null),
			movesSettled: async () => undefined,
			noteStopped: () => {
				state.fact.stopped = true;
			},
		},
		network: { online: true, shouldWait: () => false, verify: async () => true },
		enabled: () => true,
		frozen: () => state.frozen,
		scheduledRetry: {
			delays: SCHEDULED_RETRY_DELAYS_MS,
			...(options.limitLookMs === undefined ? {} : { limitLookMs: options.limitLookMs }),
			schedule: (run, ms) => {
				if (disposed) return () => {};
				const timer = setTimeout(() => {
					timers.delete(cancel);
					if (!disposed) run();
				}, ms);
				const cancel = () => {
					timers.delete(cancel);
					clearTimeout(timer);
				};
				timers.add(cancel);
				return cancel;
			},
		},
		limitHeldElsewhere: () => options.autopilot === true,
		now: Date.now,
		openTab: () => null,
		log: (message, details) => {
			logs.push([message, details]);
		},
	});
	resume.launch();
	const set = (next: Partial<ResumeFact>) => {
		state.fact = { ...state.fact, ...next };
		resume.sync();
	};
	/** A run of the tab starts: the person's prompt, or the retry stock took. */
	const start = (next: Partial<ResumeFact> = {}) => {
		const { lastRun: _ended, ...rest } = state.fact;
		state.fact = { ...rest, running: true, ...next };
		resume.sync();
	};
	/** The run ends in `errorMessage`, stock's own retries spent. */
	const end = async (errorMessage: string) => {
		set({ running: false, lastRun: { stopReason: "error", errorMessage } });
		await advance(0);
	};
	/** The process exits: no timers of this instance fire after this. */
	const dispose = () => {
		disposed = true;
		state.frozen = true;
		for (const cancel of [...timers]) cancel();
		timers.clear();
	};
	const created = {
		resume,
		state,
		commands,
		shown,
		logs,
		set,
		start,
		end,
		dispose,
		sent: (type: string) => commands.filter(command => command.type === type).length,
		/** A turn of the tab runs and ends in `errorMessage`. */
		fail: async (errorMessage: string) => {
			start();
			await end(errorMessage);
		},
		markers: () => state.markers.map(marker => marker.reason),
	};
	activeWorlds.push(created);
	return created;
}

beforeEach(() => {
	vi.useFakeTimers();
	// 11:08:02 KST, the first of the three failed turns.
	vi.setSystemTime(new Date("2026-11-12T02:08:02Z"));
});

afterEach(() => {
	for (const w of activeWorlds.splice(0)) w.dispose();
	vi.useRealTimers();
});

describe("a turn stock gave up on at a provider limit", () => {
	it.each<[string, Partial<ResumeFact>]>([
		["this computer's own tab", {}],
		["a tab this computer hosts for a paired device", { peer: "desktop" }],
	])("is tried again by itself when the limit is expected gone, on %s", async (_name, patch) => {
		const w = world(patch, { limitLookMs: LONG_WAIT_LOOK_MS });
		const failedAt = Date.now();
		await w.fail(WEEKLY_LIMIT);
		// Shown as a wait with its time, the moment the turn ended: no click booked it.
		expect(w.shown.at(-1)).toMatchObject({ at: failedAt + WEEKLY_LIMIT_MS });
		expect(w.sent("retry")).toBe(0);

		await advance(WEEKLY_LIMIT_MS);
		expect(
			w.sent("retry"),
			JSON.stringify({ commands: w.commands.map(c => c.type), shown: w.shown, logs: w.logs, markers: w.markers() }),
		).toBe(1);
		expect(w.shown.at(-1)).toBeUndefined();
	});

	it("shows it as a limit wait, not as a backoff attempt", async () => {
		const w = world();
		await w.fail(WEEKLY_LIMIT);
		expect(w.shown).toEqual([{ at: Date.now() + WEEKLY_LIMIT_MS, attempt: 1, limit: true }]);
	});

	it("waits for the provider's first reset when the error names no wait, and 15 minutes when no report names one", async () => {
		const reset = Date.now() + 5 * HOUR;
		const reported = world({}, { usage: () => [report(reset + HOUR), report(reset)] });
		await reported.fail(NO_HINT);
		expect(reported.shown.at(-1)).toMatchObject({ at: reset, limit: true });

		const unknown = world({}, { usage: () => [] });
		const failedAt = Date.now();
		await unknown.fail(NO_HINT);
		expect(unknown.shown.at(-1)).toMatchObject({ at: failedAt + QUOTA_FALLBACK_MS, limit: true });
	});

	it("writes one runtime-log line for the wait and one for the try, so a turn that sat can be explained afterwards", async () => {
		const w = world({ peer: "desktop" }, { limitLookMs: LONG_WAIT_LOOK_MS });
		await w.fail(WEEKLY_LIMIT);
		await advance(WEEKLY_LIMIT_MS);
		expect(w.logs.filter(([message]) => message === "limit")).toEqual([
			[
				"limit",
				{ tab: TAB, session: "/s/a.jsonl", wait: "armed", by: "retry-after", ms: WEEKLY_LIMIT_MS, peer: "desktop" },
			],
			["limit", { tab: TAB, session: "/s/a.jsonl", wait: "due" }],
		]);
	});
});

describe("a limit that lifts before its time", () => {
	it("looks every ten minutes with reads of the tab's own omp only, and sends no request while the limit holds", async () => {
		const w = world();
		await w.fail(WEEKLY_LIMIT);
		w.commands.length = 0;
		await advance(HOUR);
		// Six looks in the hour: stock's settings, the session's model, stock's cached usage reports. Never a turn.
		expect(w.sent("get_usage")).toBe(6);
		expect(new Set(w.commands.map(command => command.type))).toEqual(
			new Set(["get_settings", "get_state", "get_usage"]),
		);
		expect(w.commands.find(command => command.type === "get_usage")).not.toHaveProperty("refresh", true);
		expect(w.shown).toHaveLength(1);
	});

	it("goes on at the next look once a reset pass or a freed account lets the provider run again", async () => {
		const w = world();
		await w.fail(WEEKLY_LIMIT);
		await advance(25 * 60_000);
		expect(w.sent("retry")).toBe(0);
		// 11:33: a reset pass refills the account. The 11:38 look reads it.
		w.state.usage = () => [report()];
		await advance(LIMIT_LOOK_MS);
		expect(w.sent("retry")).toBe(1);
		expect(w.shown.at(-1)).toBeUndefined();
		expect(w.logs.at(-2)).toEqual(["limit", { tab: TAB, session: "/s/a.jsonl", wait: "lifted", by: "usage" }]);

		// A second account that is not limited does the same.
		const two = world({}, { usage: () => [report(Date.now() + 7 * 24 * HOUR), report(Date.now() + 2 * HOUR)] });
		await two.fail(WEEKLY_LIMIT);
		two.state.usage = () => [report(Date.now() + 7 * 24 * HOUR), report()];
		await advance(LIMIT_LOOK_MS);
		expect(two.sent("retry")).toBe(1);
	});

	it.each<[string, (w: World) => void]>([
		[
			"a fallback chain that now holds a model the conversation fits",
			w => {
				w.state.chains = { "anthropic/*": ["anthropic/claude-opus-5-5", "openai-codex/gpt-6.1-sol"] };
			},
		],
		[
			"another model on the session",
			w => {
				w.state.model = { provider: "anthropic", id: "claude-opus-5-5" };
			},
		],
	])("goes on at the next look after %s", async (_name, change) => {
		const w = world();
		await w.fail(WEEKLY_LIMIT);
		await advance(LIMIT_LOOK_MS);
		expect(w.sent("retry")).toBe(0);
		change(w);
		await advance(LIMIT_LOOK_MS);
		expect(w.sent("retry")).toBe(1);
		expect(w.logs.at(-2)).toEqual(["limit", { tab: TAB, session: "/s/a.jsonl", wait: "lifted", by: "setup" }]);
	});

	it("keeps waiting when a look cannot read the tab's omp", async () => {
		const w = world();
		await w.fail(WEEKLY_LIMIT);
		w.state.usage = () => {
			throw new Error("GUI bridge closed");
		};
		await advance(3 * LIMIT_LOOK_MS);
		expect(w.sent("retry")).toBe(0);
		expect(w.shown).toHaveLength(1);
	});

	it("waits again when the try is refused again, never more often than every ten minutes", async () => {
		// No usage report for the provider: nothing says the limit holds, so each look is a try.
		const w = world({}, { usage: () => [] });
		await w.fail(WEEKLY_LIMIT);
		for (const attempt of [1, 2, 3]) {
			await advance(LIMIT_LOOK_MS - 1);
			expect(w.sent("retry")).toBe(attempt - 1);
			await advance(1);
			expect(w.sent("retry")).toBe(attempt);
			// Stock took the retry and the provider refused it again.
			w.start();
			await w.end(WEEKLY_LIMIT);
			expect(w.shown.at(-1)).toEqual({ at: Date.now() + WEEKLY_LIMIT_MS, attempt: attempt + 1, limit: true });
		}
	});

	// The stuck sessions of 12 Nov 2026 ran background jobs: a wait that is let go while one still runs is the same sit.
	it.each<[string, string, (w: World) => void]>([
		[
			"lifts early",
			WEEKLY_LIMIT,
			w => {
				w.state.usage = () => [report()];
			},
		],
		["comes due", "429 Too Many Requests retry-after-ms=60000", () => undefined],
	])(
		"holds a wait that %s while the failed turn's background work keeps the tab running, and tries once the tab is idle",
		async (_name, message, lift) => {
			const w = world();
			// The turn ended at the limit; a background job keeps the run on.
			w.start();
			w.set({ settling: true, lastRun: { stopReason: "error", errorMessage: message } });
			await advance(0);
			expect(w.shown.at(-1)).toMatchObject({ limit: true });
			lift(w);
			await advance(3 * LIMIT_LOOK_MS);
			expect(w.sent("retry")).toBe(0);
			expect(w.shown).toHaveLength(1);
			// The job ends with no turn of its own: the next look tries.
			w.set({ running: false, settling: false });
			await advance(LIMIT_LOOK_MS);
			expect(w.sent("retry")).toBe(1);
			expect(w.shown.at(-1)).toBeUndefined();
		},
	);
});

describe("what waiting cannot fix is never waited for", () => {
	it.each([
		// An account out of money: stock's billing cap wordings (pi-ai `isBillingCapUsageLimit`).
		"402 the organization is out of credit, add more to continue (type=insufficient_quota)",
		'429 {"type":"error","error":{"type":"rate_limit_error","message":"Limit","details":{"error_code":"enforced_spend_limit_reached"}}} retry-after-ms=1000',
		"429 You exceeded your current quota, please check your plan and billing details",
		"429 insufficient_quota",
		"429 This request would exceed your available credits given your current in-flight requests",
		"429 Your prepaid balance is used up: Add funds or enable auto top-up (usage_pricing_required)",
		"429 You have reached your monthly spend limit",
		"429 Usage credits are required for this model (credits_required)",
		"429 rate limit: Insufficient Balance",
		// Sign-in, a rejected request, a context that does not fit.
		"401 invalid x-api-key",
		"403 Forbidden: rate limit policy",
		"400 invalid_request_error: rate_limit tier unknown",
		"429 prompt is too long: 215000 tokens > 200000 maximum",
		"Something odd happened",
	])("%s", async message => {
		const w = world();
		await w.fail(message);
		await advance(24 * HOUR);
		expect(w.shown).toEqual([]);
		expect(w.commands).toEqual([]);
		expect(w.markers()).toEqual([]);
	});

	it("does not resend a Claude request that failed after message_start, even after the network returns", async () => {
		const w = world();
		w.start();
		w.set({ running: false, lastRun: { stopReason: "error", errorMessage: "socket hang up", retryBlocked: true } });
		await advance(24 * HOUR);
		expect(w.commands).toEqual([]);
		expect(w.markers()).toEqual([]);
	});

	it("leaves a live Autopilot run's limit to the run's own quota wait", async () => {
		const w = world({}, { autopilot: true });
		await w.fail(WEEKLY_LIMIT);
		await advance(24 * HOUR);
		expect(w.shown).toEqual([]);
		expect(w.commands).toEqual([]);
	});

	it("does not wait while stock's own retry saga still has the turn", async () => {
		const w = world();
		// The failed attempt is live and stock waits for its next one: the run has not ended.
		w.start({ retry: { errorMessage: WEEKLY_LIMIT } });
		await advance(24 * HOUR);
		expect(w.shown).toEqual([]);
		expect(w.sent("retry")).toBe(0);
	});

	it("follows stock's own retry switch", async () => {
		const w = world({}, { retryOn: false });
		await w.fail(WEEKLY_LIMIT);
		await advance(24 * HOUR);
		expect(w.shown).toEqual([]);
		expect(w.sent("retry")).toBe(0);
	});
});

describe("a limit wait is called off as a scheduled retry is", () => {
	it.each<[string, (w: World) => void | Promise<void>]>([
		["Cancel on the card", w => w.resume.cancelWait(TAB)],
		["Stop", w => w.set({ stopped: true })],
		["the person's own prompt or run", w => w.start({ prompted: 1 })],
		["a move to another session or branch", w => w.set({ touched: 1 })],
		["another session file on the tab", w => w.set({ sessionFile: "/s/b.jsonl" })],
		[
			"the tab closing",
			w => {
				w.state.gone = true;
				w.resume.sync();
			},
		],
	])("%s", async (_name, act) => {
		const w = world();
		await w.fail(WEEKLY_LIMIT);
		expect(w.markers()).toEqual(["limit"]);
		await act(w);
		await advance(0);
		expect(w.shown.at(-1)).toBeUndefined();
		// The limit lifts and its time comes: nothing is sent for the turn that was let go.
		w.state.usage = () => [report()];
		await advance(WEEKLY_LIMIT_MS);
		expect(w.sent("retry")).toBe(0);
		expect(w.markers().filter(reason => reason === "limit")).toEqual([]);
	});

	it("sends nothing once a quit is underway, and leaves the marker for the relaunch", async () => {
		const w = world();
		await w.fail(WEEKLY_LIMIT);
		w.state.frozen = true;
		w.state.usage = () => [report()];
		await advance(WEEKLY_LIMIT_MS);
		expect(w.sent("retry")).toBe(0);
		expect(w.markers()).toEqual(["limit"]);
	});
});

describe("a limit wait across a relaunch", () => {
	it("is in the marker file while it holds, for a hosted tab with its device, and leaves it once the turn runs again", async () => {
		const w = world({ peer: "desktop" }, { limitLookMs: LONG_WAIT_LOOK_MS });
		await w.fail(WEEKLY_LIMIT);
		expect(w.state.markers).toEqual([
			expect.objectContaining({
				tab: TAB,
				sessionPath: "/s/a.jsonl",
				reason: "limit",
				peer: "desktop",
				until: Date.now() + WEEKLY_LIMIT_MS,
			}),
		]);
		await advance(WEEKLY_LIMIT_MS);
		w.start();
		expect(w.markers()).toEqual(["running"]);
	});

	it("holds through a clean relaunch until the reset the last process recorded, and retries only then", async () => {
		// Re-review W2-2: the process that armed the wait wrote its time in the marker; the next one never retries early.
		const first = world({}, { limitLookMs: LONG_WAIT_LOOK_MS });
		await first.fail(WEEKLY_LIMIT);
		const [marker] = first.state.markers;
		expect(marker).toMatchObject({ reason: "limit", until: Date.now() + WEEKLY_LIMIT_MS });
		// The first process quits: its timers end with it and it sends nothing more.
		first.dispose();
		await advance(HOUR);
		const w = world({}, { marker: { ...(marker as ResumeMarker), tab: "old" }, limitLookMs: LONG_WAIT_LOOK_MS });
		await advance(0);
		expect(w.sent("retry")).toBe(0);
		expect(w.shown.at(-1)).toMatchObject({ at: (marker as ResumeMarker).until, limit: true });
		expect(w.markers()).toEqual(["limit"]);
		// A relaunch during the wait still finds its time.
		expect(w.state.markers[0]).toMatchObject({ until: (marker as ResumeMarker).until });
		await advance(WEEKLY_LIMIT_MS - HOUR - 1000);
		expect(w.sent("retry")).toBe(0);
		await advance(1000);
		expect(w.sent("retry")).toBe(1);
		expect(w.shown.at(-1)).toBeUndefined();
	});

	it("is called off by the person's Cancel while the relaunch holds it", async () => {
		const until = Date.now() + 2 * HOUR;
		const w = world(
			{},
			{
				marker: {
					window: 1,
					tab: "old",
					sessionPath: "/s/a.jsonl",
					cwd: "/work",
					kind: "agent",
					startedAt: 1,
					reason: "limit",
					until,
				},
			},
		);
		await advance(0);
		expect(w.shown.at(-1)).toMatchObject({ at: until, limit: true });
		w.resume.cancelWait(TAB);
		await advance(0);
		expect(w.shown.at(-1)).toBeUndefined();
		expect(w.markers()).toEqual([]);
		await advance(2 * HOUR);
		expect(w.sent("retry")).toBe(0);
	});

	it("is taken up by the relaunch with stock retry when its marker names no time or one past, and waits again when the provider still refuses", async () => {
		const w = world(
			{},
			{
				marker: {
					window: 1,
					tab: "old",
					sessionPath: "/s/a.jsonl",
					cwd: "/work",
					kind: "agent",
					startedAt: 1,
					reason: "limit",
				},
			},
		);
		await advance(0);
		expect(w.commands.map(command => command.type)).toEqual(["retry"]);
		w.start();
		await w.end(WEEKLY_LIMIT);
		expect(w.shown.at(-1)).toMatchObject({ at: Date.now() + WEEKLY_LIMIT_MS, limit: true });
		expect(w.markers()).toEqual(["limit"]);
	});

	/** The marker a process that armed a limit wait until `until` left behind. */
	const limitMarker = (until: number): ResumeMarker => ({
		window: 1,
		tab: "old",
		sessionPath: "/s/a.jsonl",
		cwd: "/work",
		kind: "agent",
		startedAt: 1,
		reason: "limit",
		until,
	});
	const limitLogs = (w: World) => w.logs.filter(([message]) => message === "limit").map(([, details]) => details);

	it("looks every ten minutes after a relaunch too, and goes on early once the limit lifts", async () => {
		// Re-review W2-B1: a reset pass spent, or another account free, after a clean restart.
		const until = Date.now() + 2 * 24 * HOUR;
		const w = world({}, { marker: limitMarker(until) });
		await advance(0);
		expect(w.shown.at(-1)).toMatchObject({ at: until, limit: true });
		await advance(2 * LIMIT_LOOK_MS);
		expect(w.sent("get_usage")).toBe(2);
		expect(w.sent("retry")).toBe(0);
		w.state.usage = () => [report()];
		await advance(LIMIT_LOOK_MS);
		expect(w.sent("retry")).toBe(1);
		expect(w.shown.at(-1)).toBeUndefined();
		expect(limitLogs(w).at(-1)).toEqual({ tab: TAB, wait: "lifted", by: "usage" });
	});

	it("goes on early after a relaunch when the session's model changes", async () => {
		const w = world({}, { marker: limitMarker(Date.now() + 2 * 24 * HOUR) });
		await advance(LIMIT_LOOK_MS);
		expect(w.sent("retry")).toBe(0);
		w.state.model = { provider: "anthropic", id: "claude-opus-5-5" };
		await advance(LIMIT_LOOK_MS);
		expect(w.sent("retry")).toBe(1);
		expect(limitLogs(w).at(-1)).toEqual({ tab: TAB, wait: "lifted", by: "setup" });
	});

	it.each<[string, number]>([
		// Six-hourly looks keep this to 120 of them (every ten minutes, 4,320 ran past a slow runner's 5 s); the
		// ten-minute looks after a relaunch are the test above.
		["looking every six hours", 6 * HOUR],
		["with looks rarer than a timer can run", 40 * 24 * HOUR],
	])("holds a 30-day wait through a relaunch for all of it, %s", async (_name, limitLookMs) => {
		// Re-review W2-B2: Node runs a timer past 2^31 - 1 ms after 1 ms; the wait must still hold until its time.
		const until = Date.now() + 2_592_000_000;
		const w = world({}, { marker: limitMarker(until), usage: () => [report(until)], limitLookMs });
		await advance(10);
		expect(w.sent("retry")).toBe(0);
		await advance(until - Date.now() - 1000);
		expect(w.sent("retry")).toBe(0);
		expect(w.shown.at(-1)).toMatchObject({ at: until, limit: true });
		await advance(1000);
		expect(w.sent("retry")).toBe(1);
		expect(limitLogs(w).at(-1)).toEqual({ tab: TAB, wait: "due", by: "relaunch" });
	});

	it("is replaced by a new turn's own wait, whose row and Cancel the old time leaves alone", async () => {
		// Re-review W2-B3: a prompt an hour into a restored 2-hour wait meets the limit again, until later.
		const until = Date.now() + 2 * HOUR;
		const w = world({}, { marker: limitMarker(until) });
		await advance(0);
		expect(w.shown.at(-1)).toMatchObject({ at: until, limit: true });
		await advance(HOUR);
		w.start();
		await w.end(`429 Too Many Requests retry-after-ms=${5 * HOUR}`);
		const later = w.shown.at(-1);
		expect(later).toMatchObject({ at: Date.now() + 5 * HOUR, limit: true });
		await advance(HOUR + 1000);
		expect(w.shown.at(-1)).toEqual(later);
		expect(w.sent("retry")).toBe(0);
		expect(w.markers()).toEqual(["limit"]);
		expect(w.state.markers[0]).toMatchObject({ until: later?.at });
		w.resume.cancelWait(TAB);
		await advance(0);
		expect(w.shown.at(-1)).toBeUndefined();
		await advance(5 * HOUR);
		expect(w.sent("retry")).toBe(0);
	});
});
