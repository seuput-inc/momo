import { mkdir, mkdtemp, readFile, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, describe, expect, it, vi } from "vitest";
import {
	ROUTINE_CHAIN_LIMIT,
	SCHEDULE_RUNS_PER_SCHEDULE,
	type Schedule,
	type ScheduleDraft,
	type SchedulesState,
} from "../shared/schedules";
import { AccountsCoreBridge } from "./accounts-bridge";
import { core, stopCore } from "./core/process";
import type { OmpResolution } from "./omp-runtime";
import { fakeGh, fixture, gate } from "./routines/test-context";
import { firedDetail } from "./routines/test-fired";
import { ObservedSchedules } from "./routines/test-state";
import {
	type RunLauncher,
	type RunProcess,
	SCHEDULE_TICK_MS,
	type ScheduleService,
	type ScheduleServiceOptions,
	scheduleRunLauncher,
} from "./schedules";
import { SUPERVISOR_STOPPED_CODE } from "./setup/supervisor";
import { RM_TEMP, writeFakeOmp } from "./test-fake-omp";
import { testOmpAccount, testOmpSelection } from "./test-omp-account";

const dirs: string[] = [];
async function tempDir(): Promise<string> {
	const dir = await mkdtemp(join(tmpdir(), "momo-schedules-"));
	dirs.push(dir);
	return dir;
}

afterEach(async () => {
	vi.useRealTimers();
	for (const dir of dirs.splice(0)) await rm(dir, RM_TEMP);
});

/** A launcher whose runs end when the test says so; `launched(n)` settles once `n` runs started. */
function fakeLauncher() {
	const runs: {
		prompt: string;
		finish: (code: number | null) => void;
		stopped: boolean;
		stopSignal: Promise<void>;
	}[] = [];
	const waiters: { count: number; resolve: () => void }[] = [];
	const launch = vi.fn(async (_schedule: Schedule, files: { log: string; prompt: string }): Promise<RunProcess> => {
		const { promise, resolve } = Promise.withResolvers<{ code: number | null }>();
		const stopSignal = Promise.withResolvers<void>();
		const entry = {
			prompt: await readFile(files.prompt, "utf8"),
			finish: (code: number | null) => resolve({ code }),
			stopped: false,
			stopSignal: stopSignal.promise,
		};
		runs.push(entry);
		for (const waiter of waiters.filter(item => runs.length >= item.count)) waiter.resolve();
		return {
			stop: () => {
				entry.stopped = true;
				stopSignal.resolve();
				resolve({ code: SUPERVISOR_STOPPED_CODE });
			},
			done: promise,
		};
	});
	const launched = (count: number): Promise<void> => {
		if (runs.length >= count) return Promise.resolve();
		const { promise, resolve } = Promise.withResolvers<void>();
		waiters.push({ count, resolve });
		return promise;
	};
	return { launch, runs, launched };
}

/** A service on `dir` whose `until(predicate)` settles with the first pushed state that matches. */
function harness(
	dir: string,
	launch: RunLauncher,
	reserve?: ScheduleServiceOptions["reserve"],
	remember?: ScheduleServiceOptions["remember"],
) {
	const listeners = new Set<(state: SchedulesState) => void>();
	const service = new ObservedSchedules({
		file: join(dir, "schedules.json"),
		logDir: join(dir, "runs"),
		launch,
		now: () => Date.now(),
		...(reserve ? { reserve } : {}),
		...(remember ? { remember } : {}),
		onState: state => {
			for (const listener of [...listeners]) listener(state);
		},
	});
	const until = (predicate: (state: SchedulesState) => boolean): Promise<SchedulesState> => {
		const current = service.latest;
		if (predicate(current)) return Promise.resolve(current);
		const { promise, resolve } = Promise.withResolvers<SchedulesState>();
		const listener = (state: SchedulesState) => {
			if (!predicate(state)) return;
			listeners.delete(listener);
			resolve(state);
		};
		listeners.add(listener);
		return promise;
	};
	return { service, until };
}

function draft(cwd: string, overrides: Partial<ScheduleDraft> = {}): ScheduleDraft {
	return {
		name: "Tidy",
		prompt: "Tidy the README",
		cwd,
		frequency: { kind: "interval", minutes: 60 },
		model: null,
		autoApprove: false,
		enabled: true,
		...overrides,
	};
}

/**
 * The schedule clock (its tick and `Date`) runs fake; promises and file I/O stay real. The services here hand the core
 * that clock (`now`), so it keeps no timer of its own; the one test on the core's own clock says so.
 */
function fakeClock(now?: Date): void {
	vi.useFakeTimers({ toFake: ["setInterval", "clearInterval", "Date"], ...(now ? { now } : {}) });
}

describe("ScheduleService", () => {
	it("starts a due schedule, records its outcome, and skips a start while the previous run still goes", async () => {
		fakeClock(new Date(2026, 9, 15, 12, 0));
		const dir = await tempDir();
		const { launch, runs, launched } = fakeLauncher();
		const { service, until } = harness(dir, launch);
		await service.start();
		const saved = await service.command({ action: "save", draft: draft(dir) });
		const id = saved.schedules[0]?.id ?? "";
		expect(saved.nextRuns[id]).toBe(new Date(2026, 9, 15, 13, 0).toISOString());

		await vi.advanceTimersByTimeAsync(60 * 60_000);
		await launched(1);
		expect(runs[0]?.prompt).toBe("Tidy the README");
		expect(service.latest.runs[0]).toMatchObject({ scheduleId: id, status: "running", trigger: "schedule" });

		// Still running an hour later: that start is skipped, not stacked.
		await vi.advanceTimersByTimeAsync(60 * 60_000);
		await until(state => state.runs[0]?.status === "skipped");
		expect(launch).toHaveBeenCalledTimes(1);

		runs[0]?.finish(0);
		const finished = await until(state => state.runs.some(run => run.status === "succeeded"));
		expect(finished.runs.find(run => run.status === "succeeded")).toMatchObject({ exitCode: 0, trigger: "schedule" });
		await service.dispose();
	});

	it("runs on demand, stops on request, and reports a failing exit", async () => {
		fakeClock();
		const dir = await tempDir();
		const { launch, runs, launched } = fakeLauncher();
		const { service, until } = harness(dir, launch);
		await service.start();
		const id = (await service.command({ action: "save", draft: draft(dir) })).schedules[0]?.id ?? "";

		await service.command({ action: "runNow", id });
		await launched(1);
		await expect(service.command({ action: "runNow", id })).rejects.toThrow("already running");
		const runId = service.latest.runs[0]?.id ?? "";
		await service.command({ action: "stop", runId });
		const stopped = await until(state => state.runs[0]?.status === "stopped");
		expect(runs[0]?.stopped).toBe(true);
		expect(stopped.runs[0]).toMatchObject({ id: runId, trigger: "manual", error: null });

		await service.command({ action: "runNow", id });
		await launched(2);
		runs[1]?.finish(2);
		const failed = await until(state => state.runs[0]?.status === "failed");
		expect(failed.runs[0]).toMatchObject({ exitCode: 2, error: "omp exited with code 2" });
		await service.dispose();
	});

	it("a missing project folder fails the run without launching omp", async () => {
		fakeClock();
		const dir = await tempDir();
		const { launch } = fakeLauncher();
		const { service, until } = harness(dir, launch);
		await service.start();
		const id = (await service.command({ action: "save", draft: draft(join(dir, "gone")) })).schedules[0]?.id ?? "";
		await service.command({ action: "runNow", id });
		const failed = await until(state => state.runs[0]?.status === "failed");
		expect(launch).not.toHaveBeenCalled();
		expect(failed.runs[0]?.error).toContain("Project folder not found");
		await service.dispose();
	});

	it("charges a paired device's schedule to that device's daily model limit and skips a timed run past it", async () => {
		fakeClock(new Date(2026, 9, 15, 12, 0));
		const dir = await tempDir();
		const { launch, runs, launched } = fakeLauncher();
		let left = 1;
		const charged: string[] = [];
		const attempts: string[] = [];
		const reserve = (device: string, id: string) => {
			attempts.push(id);
			if (left === 0) return { ok: false as const, reason: `${device}'s daily model limit is used up` };
			left -= 1;
			charged.push(device);
			return { ok: true as const, refund: () => undefined };
		};
		const { service, until } = harness(dir, launch, reserve);
		await service.start();
		const saved = await service.command({ action: "save", draft: draft(dir) }, "dev-a");
		const id = saved.schedules[0]?.id ?? "";
		expect(saved.schedules[0]?.device).toBe("dev-a");
		// The create route (an agent's `momo_schedule` over the link) makes it the device's the same way.
		const made = await service.create(draft(dir, { name: "Made", enabled: false }), "dev-a");
		expect(made.state.schedules.find(schedule => schedule.id === made.id)?.device).toBe("dev-a");

		await vi.advanceTimersByTimeAsync(60 * 60_000);
		await launched(1);
		expect(charged).toEqual(["dev-a"]);
		runs[0]?.finish(0);
		await until(state => state.runs[0]?.status === "succeeded");

		// The device's limit is used up: the next timed start is skipped with the reason, omp never launched.
		await vi.advanceTimersByTimeAsync(60 * 60_000);
		const skipped = await until(state => state.runs[0]?.status === "skipped");
		expect(skipped.runs[0]?.error).toBe("dev-a's daily model limit is used up");
		expect(launch).toHaveBeenCalledTimes(1);
		expect(attempts).toHaveLength(2);
		expect(attempts[0]).not.toBe(attempts[1]);
		// A run now from that device is refused; this computer's own run now is not charged to it.
		await expect(service.command({ action: "runNow", id }, "dev-a", undefined, "manual-1")).rejects.toThrow(
			"used up",
		);
		await service.command({ action: "runNow", id });
		await launched(2);
		expect(charged).toEqual(["dev-a"]);
		// Saved again on this computer, it is this computer's schedule.
		const own = await service.command({ action: "save", id, draft: draft(dir) });
		expect(own.schedules[0]?.device).toBeUndefined();
		await service.dispose();
	});

	it("gives a device's reserved request back when its run cannot start", async () => {
		fakeClock();
		const dir = await tempDir();
		const { launch } = fakeLauncher();
		const refunds: string[] = [];
		const reserve = (device: string) => ({ ok: true as const, refund: () => refunds.push(device) });
		const { service, until } = harness(dir, launch, reserve);
		await service.start();
		const id =
			(await service.command({ action: "save", draft: draft(join(dir, "gone")) }, "dev-a")).schedules[0]?.id ?? "";
		await service.command({ action: "runNow", id }, "dev-a", undefined, "manual-2");
		await until(state => state.runs[0]?.status === "failed");
		expect(refunds).toEqual(["dev-a"]);
		await service.dispose();
	});

	it("refunds an admitted run when omp preparation fails before dispatch", async () => {
		fakeClock();
		const dir = await tempDir();
		const refund = vi.fn();
		const launch = scheduleRunLauncher({
			select: () => testOmpSelection("unreached"),
			omp: async () => ({ ok: false, error: "omp missing" }),
			env: async () => ({}),
		});
		const { service, until } = harness(dir, launch, () => ({ ok: true, refund }));
		await service.start();
		const { id } = await service.create(draft(dir));
		await service.command({ action: "runNow", id }, "dev-a", undefined, "no-omp");
		const state = await until(state => state.runs[0]?.status === "failed");
		expect(state.runs[0]?.error).toBe("omp missing");
		expect(refund).toHaveBeenCalledOnce();
		await service.dispose();
	});

	it("records an actionable failure and refunds a zero-account run without looking up omp", async () => {
		const dir = await tempDir();
		const accounts = new AccountsCoreBridge(dir);
		const unexpected = vi.fn((): never => {
			throw new Error("unexpected omp lookup");
		});
		const launch = scheduleRunLauncher({
			select: model => accounts.scheduleSelection(model),
			omp: unexpected,
			env: unexpected,
		});
		const refund = vi.fn();
		const { service, until } = harness(dir, launch, () => ({ ok: true, refund }));
		try {
			await service.start();
			const { id } = await service.create(draft(dir));
			await service.command({ action: "runNow", id }, "peer", undefined, "no-account");
			const state = await until(state => state.runs[0]?.status === "failed");
			expect(state.runs[0]).toMatchObject({
				notStarted: true,
				error: expect.stringContaining("Settings › Accounts"),
			});
			expect(unexpected).not.toHaveBeenCalled();
			expect(refund).toHaveBeenCalledOnce();
		} finally {
			await service.dispose();
		}
	});

	it("a redelivered run now cannot launch again, even after a lost launcher answer", async () => {
		fakeClock();
		const dir = await tempDir();
		const seen = new Set<string>();
		const refund = vi.fn();
		const reserve = (_device: string, id: string) => {
			if (seen.has(id)) throw new Error("already reserved");
			seen.add(id);
			return { ok: true as const, refund };
		};
		const launch = vi.fn(async () => {
			throw new Error("lost answer after dispatch");
		});
		const { service, until } = harness(dir, launch, reserve);
		await service.start();
		const { id } = await service.create(draft(dir));
		const request = { action: "runNow" as const, id };
		await service.command(request, "dev-a", undefined, "first");
		await until(state => state.runs[0]?.status === "failed");
		await expect(service.command(request, "dev-a", undefined, "first")).rejects.toThrow("already reserved");
		await service.command(request, "dev-a", undefined, "second");
		await until(state => state.runs.length === 2 && state.runs[0]?.status === "failed");
		expect(launch).toHaveBeenCalledTimes(2);
		expect(refund).not.toHaveBeenCalled();
		await service.dispose();
	});

	it("a disabled schedule or a paused list has no next start", async () => {
		fakeClock();
		const dir = await tempDir();
		const { launch } = fakeLauncher();
		const { service } = harness(dir, launch);
		await service.start();
		const id = (await service.command({ action: "save", draft: draft(dir) })).schedules[0]?.id ?? "";
		expect((await service.command({ action: "setEnabled", id, enabled: false })).nextRuns[id]).toBeNull();
		expect((await service.command({ action: "setEnabled", id, enabled: true })).nextRuns[id]).not.toBeNull();
		expect((await service.command({ action: "setPaused", paused: true })).nextRuns[id]).toBeNull();
		await vi.advanceTimersByTimeAsync(3 * 60 * 60_000 + SCHEDULE_TICK_MS);
		expect(launch).not.toHaveBeenCalled();
		expect(service.latest.runs).toEqual([]);
		await expect(service.command({ action: "save", draft: draft("relative") })).rejects.toThrow("cwd");
		await service.dispose();
	});

	it("tells each of two concurrent creates the schedule its own save made", async () => {
		fakeClock();
		const dir = await tempDir();
		const { launch } = fakeLauncher();
		const { service } = harness(dir, launch);
		await service.start();
		const [alpha, beta] = await Promise.all([
			service.create(draft(dir, { name: "alpha" })),
			service.create(draft(dir, { name: "beta" })),
		]);
		expect(alpha.id).not.toBe(beta.id);
		expect(beta.state.schedules.map(schedule => schedule.name)).toEqual(["alpha", "beta"]);
		expect(beta.state.schedules.find(schedule => schedule.id === alpha.id)?.name).toBe("alpha");
		expect(beta.state.schedules.find(schedule => schedule.id === beta.id)?.name).toBe("beta");
		await expect(service.create(draft("relative"))).rejects.toThrow("cwd");
		await service.dispose();
	});

	it("quitting stops a running omp and records it; a run left running by a crash loads as stopped", async () => {
		fakeClock();
		const dir = await tempDir();
		const file = join(dir, "schedules.json");
		const { launch, runs, launched } = fakeLauncher();
		const { service } = harness(dir, launch);
		await service.start();
		const id = (await service.command({ action: "save", draft: draft(dir) })).schedules[0]?.id ?? "";
		await service.command({ action: "runNow", id });
		await launched(1);
		await service.dispose();
		// The launch was still returning when the quit came: the stop follows as soon as it has the process.
		await runs[0]?.stopSignal;
		const saved = JSON.parse(await readFile(file, "utf8")) as { runs: { status: string; error: string }[] };
		expect(saved.runs[0]).toMatchObject({ status: "stopped", error: "Momo closed during the run" });

		const crashed = { ...saved, runs: [{ ...saved.runs[0], status: "running", error: null }] };
		await writeFile(file, JSON.stringify(crashed));
		const { service: reloaded } = harness(dir, launch);
		await reloaded.start();
		expect(reloaded.latest.runs[0]).toMatchObject({ status: "stopped" });
		expect(reloaded.latest.schedules.map(schedule => schedule.id)).toEqual([id]);
		await reloaded.dispose();
	});
});

describe("ScheduleService on a core that dies", () => {
	it("opens its schedules again on the next core, from the journal", async () => {
		const dir = await tempDir();
		const { launch, launched } = fakeLauncher();
		const first = harness(dir, launch);
		await first.service.start();
		const id = (await first.service.command({ action: "save", draft: draft(dir) })).schedules[0]?.id ?? "";
		// Closed in order, so the journal holds the schedule.
		await first.service.dispose();

		const { service } = harness(dir, launch);
		await service.start();
		const restarted = Promise.withResolvers<void>();
		const heard = core().on("ready", () => restarted.resolve());
		process.kill(core().pid ?? 0);
		await restarted.promise;
		heard();
		const state = await service.command({ action: "runNow", id });
		expect(state.schedules.map(schedule => schedule.id)).toEqual([id]);
		await launched(1);
		await service.dispose();
	});
});

describe("ScheduleService at a quit", () => {
	it("keeps a change asked for as the app quits: the journal holds it once dispose settled, and a fresh core reads it", async () => {
		const dir = await tempDir();
		const { launch } = fakeLauncher();
		const { service } = harness(dir, launch);
		await service.start();
		// The save is on its way when the quit comes: the teardown disposes, and stops the core once that settled.
		const saved = service.command({ action: "save", draft: draft(dir, { name: "Saved at the quit" }) });
		await service.dispose();
		// Written already: main's exit ends the core at once on Windows, whatever it still had to do.
		expect(await readFile(join(dir, "schedules.json"), "utf8")).toContain("Saved at the quit");
		await stopCore();
		expect((await saved).schedules.map(schedule => schedule.name)).toEqual(["Saved at the quit"]);

		const { service: relaunched } = harness(dir, launch);
		await relaunched.start();
		expect(relaunched.latest.schedules.map(schedule => schedule.name)).toEqual(["Saved at the quit"]);
		await relaunched.dispose();
	});
});

describe("a session's own wake-up (wakeSession)", () => {
	const SESSION = "/sessions/self.jsonl";

	/** `turns`: how the woken turn ends, in order (default: it succeeds at once). */
	function wakeHarness(
		dir: string,
		options: Partial<ScheduleServiceOptions> = {},
		turns: { code: number | null; error?: string }[] = [],
	) {
		const { launch } = fakeLauncher();
		const woken: { prompt: string; session: string | undefined; runId: string }[] = [];
		const wake = vi.fn(async (schedule: Schedule, runId: string): Promise<RunProcess> => {
			woken.push({ prompt: schedule.prompt, session: schedule.wakeSession, runId });
			return { stop: () => {}, done: Promise.resolve(turns.shift() ?? { code: 0 }) };
		});
		const service = new ObservedSchedules({
			file: join(dir, "schedules.json"),
			logDir: join(dir, "runs"),
			launch,
			onState: () => {},
			wake,
			now: () => Date.now(),
			...options,
		});
		return { service, launch, wake, woken };
	}

	/** The newest run is there and has ended. */
	async function settled(service: ObservedSchedules): Promise<void> {
		await vi.waitFor(() => expect(service.latest.runs[0]?.status ?? "running").not.toBe("running"));
	}

	it("hands the prompt to wake when due, spawns no omp, and records a succeeded run with a log line", async () => {
		fakeClock(new Date(2026, 9, 15, 12, 0));
		const dir = await tempDir();
		const { service, launch, woken } = wakeHarness(dir);
		await service.start();
		const saved = await service.command({
			action: "save",
			draft: draft(dir, {
				prompt: "Check the build",
				frequency: { kind: "interval", minutes: 30 },
				wakeSession: SESSION,
			}),
		});
		const id = saved.schedules[0]?.id ?? "";
		expect(saved.schedules[0]?.wakeSession).toBe(SESSION);
		await vi.advanceTimersByTimeAsync(30 * 60_000 + SCHEDULE_TICK_MS);
		await settled(service);
		expect(woken).toEqual([{ prompt: "Check the build", session: SESSION, runId: service.latest.runs[0]?.id ?? "" }]);
		expect(launch).not.toHaveBeenCalled();
		expect(service.latest.runs[0]).toMatchObject({ scheduleId: id, status: "succeeded", exitCode: 0, error: null });
		expect(await service.readLog(service.latest.runs[0]?.id ?? "")).toBe(`Woke ${SESSION}\nCheck the build\n`);
		// It repeats like any schedule, and stays in the list the Schedules panel shows.
		expect(service.latest.nextRuns[id]).not.toBeNull();
		await service.dispose();
	});

	it("fails the run with the reason when the session cannot be woken, and keeps the schedule", async () => {
		const dir = await tempDir();
		const { service, wake } = wakeHarness(dir);
		wake.mockRejectedValueOnce(new Error("The session to wake is gone (/sessions/self.jsonl)"));
		await service.start();
		const saved = await service.command({ action: "save", draft: draft(dir, { wakeSession: SESSION }) });
		await service.command({ action: "runNow", id: saved.schedules[0]?.id ?? "" });
		await settled(service);
		expect(service.latest.runs[0]).toMatchObject({
			status: "failed",
			trigger: "manual",
			error: "The session to wake is gone (/sessions/self.jsonl)",
		});
		expect(service.latest.schedules).toHaveLength(1);
		await service.dispose();
	});

	it("fails its run where nothing delivers wake-ups", async () => {
		const dir = await tempDir();
		const { service, launch } = wakeHarness(dir, { wake: undefined });
		await service.start();
		const saved = await service.command({ action: "save", draft: draft(dir, { wakeSession: SESSION }) });
		await service.command({ action: "runNow", id: saved.schedules[0]?.id ?? "" });
		await settled(service);
		expect(service.latest.runs[0]).toMatchObject({
			status: "failed",
			error: "Waking a session is not available here",
		});
		expect(launch).not.toHaveBeenCalled();
		await service.dispose();
	});

	it("keeps its session through an edit from Settings, and only this computer's own sessions are woken", async () => {
		const dir = await tempDir();
		const { service } = wakeHarness(dir);
		await service.start();
		const saved = await service.command({ action: "save", draft: draft(dir, { wakeSession: SESSION }) });
		const id = saved.schedules[0]?.id ?? "";
		// The Settings dialog sends no `wakeSession`.
		const edited = await service.command({ action: "save", id, draft: draft(dir, { prompt: "Look again" }) });
		expect(edited.schedules[0]).toMatchObject({ prompt: "Look again", wakeSession: SESSION });
		// A paired device never makes or edits one, and a session path must be absolute.
		await expect(service.command({ action: "save", id, draft: draft(dir) }, "device-1")).rejects.toThrow(
			"only this computer's own sessions",
		);
		await expect(
			service.command({ action: "save", draft: draft(dir, { wakeSession: "self.jsonl" }) }),
		).rejects.toThrow("Invalid schedule: session");
		await service.dispose();
	});

	it("counts a minute by minuteMs and checks every tickMs, so a test launch wakes within moments", async () => {
		const dir = await tempDir();
		const { service, woken } = wakeHarness(dir, { minuteMs: 20, tickMs: 10, now: undefined });
		await service.start();
		await service.command({
			action: "save",
			draft: draft(dir, { prompt: "Soon", frequency: { kind: "interval", minutes: 5 }, wakeSession: SESSION }),
		});
		await vi.waitFor(() => expect(woken.length).toBeGreaterThanOrEqual(1), { timeout: 3000 });
		expect(woken[0]).toMatchObject({ prompt: "Soon", session: SESSION });
		await service.dispose();
	});
});

describe("routines: event triggers, once, run history", () => {
	const SESSION = "/sessions/self.jsonl";
	const event = (): ScheduleDraft["frequency"] => ({ kind: "event", event: { source: "webhook", key: "" } });
	/** A webhook call whose body is `body` (`key` the bearer: the routine's own by default). */
	const call = (id: string, key: string, body: string) =>
		({ id, bearer: key, headers: {}, body: Buffer.from(body).toString("base64") }) as const;
	const fire = (service: ObservedSchedules, id: string, body: string) => {
		const frequency = service.latest.schedules.find(schedule => schedule.id === id)?.frequency;
		const key = frequency?.kind === "event" && frequency.event.source === "webhook" ? frequency.event.key : "";
		return service.webhook(call(id, key, body));
	};
	/** What a run is told of a call with that body: where its whole body is saved, then the body's start. */
	const told = (body: string) =>
		`Webhook call · full body in \\S+\\.webhook · ${body.replace(/[.*+?^${}()|[\]\\]/g, "\\$&")}`;

	/** A woken turn per wake, ended by the test (`end(i, result)`); `woke(n)` settles once n wakes came. */
	function routineHarness(dir: string) {
		const { launch } = fakeLauncher();
		const turns: { prompt: string; end: (result: { code: number | null; error?: string }) => void }[] = [];
		const waiters: { count: number; resolve: () => void }[] = [];
		const wake = vi.fn(async (schedule: Schedule): Promise<RunProcess> => {
			const { promise, resolve } = Promise.withResolvers<{ code: number | null; error?: string }>();
			turns.push({ prompt: schedule.prompt, end: resolve });
			for (const waiter of waiters.filter(item => turns.length >= item.count)) waiter.resolve();
			return { stop: () => resolve({ code: SUPERVISOR_STOPPED_CODE }), done: promise };
		});
		const woke = (count: number) => {
			if (turns.length >= count) return Promise.resolve();
			const { promise, resolve } = Promise.withResolvers<void>();
			waiters.push({ count, resolve });
			return promise;
		};
		const service = new ObservedSchedules({
			file: join(dir, "schedules.json"),
			logDir: join(dir, "runs"),
			launch,
			onState: stateChanged,
			wake,
			now: () => Date.now(),
		});
		return { service, turns, woke, wake };
	}

	async function routine(service: ScheduleService, dir: string, overrides: Partial<ScheduleDraft> = {}) {
		const { id } = await service.create(draft(dir, { frequency: event(), wakeSession: SESSION, ...overrides }));
		return id;
	}

	/** Every state change of a service built with `onState: stateChanged` re-checks the waits on `ended`. */
	const stateWaits = new Set<() => void>();
	const stateChanged = () => {
		for (const check of [...stateWaits]) check();
	};
	/** Settles once `count` runs have ended: decided on the service's own state changes, never a wall-clock poll. */
	const ended = (service: ObservedSchedules, count: number): Promise<void> => {
		const { promise, resolve } = Promise.withResolvers<void>();
		const check = () => {
			if (service.latest.runs.filter(run => run.status !== "running").length !== count) return;
			stateWaits.delete(check);
			resolve();
		};
		stateWaits.add(check);
		check();
		return promise;
	};

	it("an event starts a run told what fired it; events during it make exactly one more run with all of them", async () => {
		const dir = await tempDir();
		const { service, turns, woke } = routineHarness(dir);
		await service.start();
		const id = await routine(service, dir, { prompt: "Review the change" });
		expect(service.latest.nextRuns[id]).toBeNull();
		expect(await fire(service, id, "src/a.ts changed")).toBe("fired");
		await woke(1);
		expect(turns[0]?.prompt.startsWith("Review the change\n\nWhat fired this run:\n")).toBe(true);
		expect(firedDetail(turns[0]?.prompt ?? "")).toMatch(new RegExp(`^${told("src/a.ts changed")}$`));
		expect(service.latest.runs[0]).toMatchObject({
			trigger: "event",
			status: "running",
			detail: expect.stringMatching(new RegExp(`^${told("src/a.ts changed")}$`)),
		});
		expect(await fire(service, id, "src/b.ts changed")).toBe("fired");
		expect(await fire(service, id, "src/c.ts changed")).toBe("fired");
		turns[0]?.end({ code: 0 });
		await woke(2);
		expect(firedDetail(turns[1]?.prompt ?? "")).toMatch(
			new RegExp(`^${told("src/b.ts changed")}\\n${told("src/c.ts changed")}$`),
		);
		turns[1]?.end({ code: null, error: "The turn ended with an error" });
		await ended(service, 2);
		expect(service.latest.runs.map(run => [run.status, run.error])).toEqual([
			["failed", "The turn ended with an error"],
			["succeeded", null],
		]);
		// Nothing else was kept: no third run.
		expect(turns).toHaveLength(2);
		await service.dispose();
	});

	it("turns a routine off when its own runs keep firing it, and says why in its history", async () => {
		const dir = await tempDir();
		const { service, turns, woke } = routineHarness(dir);
		await service.start();
		const id = await routine(service, dir);
		await fire(service, id, "change 0");
		for (let index = 0; index < ROUTINE_CHAIN_LIMIT; index++) {
			await woke(index + 1);
			// Every run's own work fires the trigger again before it ends.
			await fire(service, id, `change ${index + 1}`);
			turns[index]?.end({ code: 0 });
		}
		await vi.waitFor(() => expect(service.latest.schedules[0]?.enabled).toBe(false));
		expect(turns).toHaveLength(ROUTINE_CHAIN_LIMIT);
		expect(service.latest.runs[0]).toMatchObject({ status: "skipped", trigger: "event" });
		expect(service.latest.runs[0]?.error).toContain("its own work probably fires it");
		expect(await fire(service, id, "later")).toBe("off");
		await service.dispose();
	});

	it("fires nothing for a schedule that is no routine, is off, or while everything is paused", async () => {
		const dir = await tempDir();
		const { service } = routineHarness(dir);
		await service.start();
		const timed = (await service.create(draft(dir))).id;
		const off = await routine(service, dir, { enabled: false });
		const on = await routine(service, dir);
		expect(await fire(service, timed, "x")).toBe("unknown");
		expect(await fire(service, off, "x")).toBe("off");
		expect(await fire(service, "nope", "x")).toBe("unknown");
		await service.command({ action: "setPaused", paused: true });
		expect(await fire(service, on, "x")).toBe("off");
		expect(service.latest.runs).toEqual([]);
		await service.dispose();
	});

	it("a test run of a routine says no event fired", async () => {
		const dir = await tempDir();
		const { service, turns, woke } = routineHarness(dir);
		await service.start();
		const id = await routine(service, dir, { prompt: "Look" });
		await service.command({ action: "runNow", id });
		await woke(1);
		expect(turns[0]?.prompt).toBe("Look\n\nTest run:\nA test run: no event fired");
		expect(service.latest.runs[0]).toMatchObject({ trigger: "manual" });
		await service.dispose();
	});

	it("coalesces a peer's admitted samples and deliveries without admitting either again after reopen", async () => {
		fakeClock();
		const dir = await tempDir();
		const { launch, runs, launched } = fakeLauncher();
		const reserve = vi.fn(() => ({ ok: true as const, refund: vi.fn() }));
		const seen = new Set<string>();
		const remember = (device: string, id: string) => {
			expect(device).toBe("owner");
			if (seen.has(id)) return false;
			seen.add(id);
			return true;
		};
		const first = harness(dir, launch, reserve, remember);
		await first.service.start();
		const { id } = await first.service.create(draft(dir, { frequency: event() }), "owner");
		const sample = { action: "sampleCall" as const, id };
		const frequency = first.service.latest.schedules[0]?.frequency;
		const key = frequency?.kind === "event" && frequency.event.source === "webhook" ? frequency.event.key : "";
		const hook = { ...call(id, key, "body"), headers: { "x-github-delivery": "shared" } };
		await first.service.command(sample, "sender", undefined, "first");
		await launched(1);
		await first.service.command(sample, "sender", undefined, "shared");
		expect(await first.service.webhook(hook)).toBe("fired");
		runs[0]?.finish(0);
		await launched(2);
		expect(runs[1]?.prompt).toContain("Sample webhook call");
		expect(runs[1]?.prompt).toContain("Webhook call");
		runs[1]?.finish(0);
		await first.until(state => state.runs[0]?.status === "succeeded");
		await first.service.dispose();

		const reopened = harness(dir, launch, reserve, remember);
		await reopened.service.start();
		await expect(reopened.service.command(sample, "sender", undefined, "shared")).rejects.toThrow("already received");
		expect(await reopened.service.webhook(hook)).toBe("duplicate");
		expect(seen.size).toBe(3);
		expect(launch).toHaveBeenCalledTimes(2);
		expect(reserve).toHaveBeenCalledTimes(2);
		await reopened.service.dispose();
	});

	it("a webhook gets its key on save, keeps it through an edit, and fires only for that key", async () => {
		const dir = await tempDir();
		const { service, woke, turns } = routineHarness(dir);
		await service.start();
		const id = await routine(service, dir);
		const stored = service.latest.schedules[0]?.frequency;
		const key = stored?.kind === "event" && stored.event.source === "webhook" ? stored.event.key : "";
		expect(key.length).toBeGreaterThanOrEqual(32);
		await service.command({ action: "save", id, draft: draft(dir, { frequency: event(), prompt: "New" }) });
		expect(service.latest.schedules[0]?.frequency).toEqual({ kind: "event", event: { source: "webhook", key } });
		expect(await service.webhook(call(id, "wrong", "body"))).toBe("denied");
		expect(await service.webhook(call(id, `${key}x`, "body"))).toBe("denied");
		expect(await service.webhook(call("nope", key, "body"))).toBe("unknown");
		expect(service.latest.runs).toEqual([]);
		expect(await service.webhook(call(id, key, '{"ok":true}'))).toBe("fired");
		await woke(1);
		expect(turns[0]?.prompt).toMatch(new RegExp(told('{"ok":true}')));
		turns[0]?.end({ code: 0 });
		await ended(service, 1);
		await service.command({ action: "setEnabled", id, enabled: false });
		expect(await service.webhook(call(id, key, "x"))).toBe("off");
		await service.dispose();
	});

	it("a once routine starts at its moment, then is off and done; a moment already past is refused", async () => {
		fakeClock(new Date(2026, 9, 15, 12, 0));
		const dir = await tempDir();
		const { service, turns, woke } = routineHarness(dir);
		await service.start();
		const at = new Date(2026, 9, 15, 12, 30).toISOString();
		const id = await routine(service, dir, { frequency: { kind: "once", at } });
		expect(service.latest.nextRuns[id]).toBe(at);
		await vi.advanceTimersByTimeAsync(30 * 60_000 + SCHEDULE_TICK_MS);
		await woke(1);
		expect(service.latest.schedules[0]?.enabled).toBe(false);
		expect(service.latest.nextRuns[id]).toBeNull();
		turns[0]?.end({ code: 0 });
		await ended(service, 1);
		await vi.advanceTimersByTimeAsync(24 * 60 * 60_000);
		expect(turns).toHaveLength(1);
		await expect(
			service.create(draft(dir, { frequency: { kind: "once", at: new Date(2026, 9, 15, 11, 0).toISOString() } })),
		).rejects.toThrow("the moment has passed");
		await service.dispose();
	});

	it("an agent's once routine goes once its run succeeds; a failed one stays a day so its reason can be read", async () => {
		fakeClock(new Date(2026, 9, 15, 12, 0));
		const dir = await tempDir();
		const { service, turns, woke } = routineHarness(dir);
		await service.start();
		const at = new Date(2026, 9, 15, 12, 30).toISOString();
		const once = (name: string) => ({ name, prompt: name, frequency: { kind: "once" as const, at } });
		const done = await routine(service, dir, once("[agent] check"));
		const failed = await routine(service, dir, once("[agent] recheck"));
		const owners = await routine(service, dir, once("Mine"));
		await vi.advanceTimersByTimeAsync(30 * 60_000 + SCHEDULE_TICK_MS);
		await woke(3);
		for (const turn of turns)
			turn.end(turn.prompt === "[agent] recheck" ? { code: null, error: "model unreachable" } : { code: 0 });
		const ids = () => service.latest.schedules.map(schedule => schedule.id);
		await vi.waitFor(() => expect(service.latest.runs.every(run => run.status !== "running")).toBe(true));
		await vi.waitFor(() => expect(ids()).not.toContain(done));
		expect(ids()).toEqual(expect.arrayContaining([failed, owners]));
		expect(service.latest.runs.find(run => run.scheduleId === failed)?.error).toBe("model unreachable");
		await service.prune(Date.now() + 23 * 60 * 60_000);
		expect(ids()).toContain(failed);
		await service.prune(Date.now() + 25 * 60 * 60_000);
		expect(ids()).toEqual([owners]);
		expect(service.latest.runs.map(run => run.scheduleId)).toEqual([owners]);
		await service.dispose();
	});

	it("forgets an agent routine's runs after 7 days and leaves the owner's own schedules' history", async () => {
		const dir = await tempDir();
		const { service, turns, woke } = routineHarness(dir);
		await service.start();
		const agent = await routine(service, dir, { name: "[agent] watch" });
		const mine = await routine(service, dir, { name: "Watch" });
		await fire(service, agent, "a");
		await fire(service, mine, "b");
		await woke(2);
		for (const turn of turns) turn.end({ code: 0 });
		await ended(service, 2);
		await service.prune(Date.now() + 6 * 24 * 60 * 60_000);
		expect(service.latest.runs).toHaveLength(2);
		await service.prune(Date.now() + 8 * 24 * 60 * 60_000);
		expect(service.latest.runs.map(run => run.scheduleId)).toEqual([mine]);
		expect(service.latest.schedules.map(schedule => schedule.id).sort()).toEqual([agent, mine].sort());
		await service.dispose();
	});

	it("a Test before a once routine's moment keeps that moment; moving a spent one to a new moment schedules it again", async () => {
		fakeClock(new Date(2026, 9, 15, 12, 0));
		const dir = await tempDir();
		const { service, turns, woke } = routineHarness(dir);
		await service.start();
		const at = new Date(2026, 9, 15, 12, 30).toISOString();
		const id = await routine(service, dir, { frequency: { kind: "once", at } });

		// Test now: a run, but the real start is still due at its moment.
		await service.command({ action: "runNow", id });
		await woke(1);
		turns[0]?.end({ code: 0 });
		await ended(service, 1);
		expect(service.latest.schedules[0]?.enabled).toBe(true);
		expect(service.latest.nextRuns[id]).toBe(at);
		await vi.advanceTimersByTimeAsync(30 * 60_000 + SCHEDULE_TICK_MS);
		await woke(2);
		expect(service.latest.runs[0]).toMatchObject({ trigger: "schedule" });
		turns[1]?.end({ code: 0 });
		await ended(service, 2);
		expect(service.latest.nextRuns[id]).toBeNull();

		// Spent, then moved to a new moment and turned on: it starts again at that moment.
		const later = new Date(2026, 9, 15, 14, 0).toISOString();
		await service.command({
			action: "save",
			id,
			draft: draft(dir, { frequency: { kind: "once", at: later }, wakeSession: SESSION, enabled: true }),
		});
		expect(service.latest.nextRuns[id]).toBe(later);
		await vi.advanceTimersByTimeAsync(90 * 60_000 + SCHEDULE_TICK_MS);
		await woke(3);
		expect(service.latest.runs[0]).toMatchObject({ trigger: "schedule" });
		await service.dispose();
	});

	it("keeps each schedule's newest runs, so a busy routine never pushes out another's history", async () => {
		const dir = await tempDir();
		const { service, turns, woke } = routineHarness(dir);
		await service.start();
		const quiet = await routine(service, dir);
		const busy = await routine(service, dir);
		await fire(service, quiet, "once");
		await woke(1);
		turns[0]?.end({ code: 0 });
		await ended(service, 1);
		for (let index = 0; index < SCHEDULE_RUNS_PER_SCHEDULE + 5; index++) {
			await fire(service, busy, `event ${index}`);
			await woke(index + 2);
			turns[index + 1]?.end({ code: 0 });
			await ended(service, Math.min(index + 2, SCHEDULE_RUNS_PER_SCHEDULE + 1));
		}
		const runs = service.latest.runs;
		expect(runs.filter(run => run.scheduleId === busy)).toHaveLength(SCHEDULE_RUNS_PER_SCHEDULE);
		expect(runs.filter(run => run.scheduleId === busy)[0]?.detail).toMatch(
			new RegExp(`^${told(`event ${SCHEDULE_RUNS_PER_SCHEDULE + 4}`)}$`),
		);
		expect(runs.filter(run => run.scheduleId === quiet)).toHaveLength(1);
		await service.dispose();
	});

	it("records a trigger's failure as a failed run that runs nothing; none for a routine that is off", async () => {
		const reads = gate<ReturnType<typeof fakeGh>["tool"]>();
		const f = await fixture({ ports: { github: reads.ask } });
		const gh = fakeGh(f.dir, { "repos/o/r/pulls": new Error("HTTP 401") });
		const id = await f.add({ source: "github", repo: "o/r", events: ["pull_request"] }, { name: "[agent] CI watch" });
		await reads.allow(gh.tool);
		await reads.waiting();
		expect(f.service.latest.runs).toMatchObject([
			{
				scheduleId: id,
				trigger: "event",
				status: "failed",
				error: "Its trigger failed: github o/r: pull_request: HTTP 401",
			},
		]);
		await f.service.command({ action: "setEnabled", id, enabled: false });
		await reads.allow(gh.tool); // delayed lookup for the now-disabled source
		await f.close();
		expect(gh.calls).toHaveLength(1);
		expect(f.launched).toEqual([]);
		expect(f.service.latest.runs).toHaveLength(1);
	});
});

describe("scheduleRunLauncher", () => {
	const FAKE = `
const prompt = await Bun.stdin.text();
console.log("args:" + JSON.stringify(process.argv.slice(2)));
console.log("prompt:" + prompt);
console.log("cwd:" + process.cwd());
console.log("credit:" + process.env.MOMO_CREDIT_SPEND);
console.log("registeredProfile:" + Boolean(process.env.OMP_AGENT_DIR && !process.env.OPENAI_API_KEY));
if (prompt.includes("hang")) {
	await Bun.write(process.env.FAKE_PID_FILE, String(process.pid));
	setInterval(() => {}, 1000);
} else {
	console.error("warning on stderr");
	process.exit(3);
}
`;

	async function launch(
		dir: string,
		prompt: string,
		log = join(dir, "run.log"),
		extensionArgs?: string[],
		asked: string[] = [],
		creditSpend?: { args: string[]; env: Record<string, string> },
	) {
		const bin = await writeFakeOmp(dir, FAKE);
		const omp: OmpResolution = {
			ok: true,
			runtime: { bin, version: "99.0.0", run: async () => ({ code: 0, stdout: "", stderr: "" }) },
		};
		const files = { log, prompt: join(dir, "run.prompt") };
		await writeFile(files.prompt, prompt);
		const accountId = await testOmpAccount();
		const run = await scheduleRunLauncher({
			select: model => ({ ...testOmpSelection(accountId), modelSpec: model ?? "" }),
			omp: async () => omp,
			env: async () => ({ ...process.env, OPENAI_API_KEY: "test-ambient", FAKE_PID_FILE: join(dir, "pid") }),
			...(extensionArgs
				? {
						extensionArgs: async (cwd: string) => {
							asked.push(cwd);
							return extensionArgs;
						},
					}
				: {}),
			...(creditSpend ? { creditSpend: () => creditSpend } : {}),
		})(
			{
				...draft(dir, { prompt, model: "anthropic/claude-x", autoApprove: true }),
				id: "s1",
				createdAt: new Date().toISOString(),
			},
			files,
		);
		return { run, files };
	}

	it("runs omp -p in the project folder with the prompt on stdin and both streams in the log", async () => {
		const dir = await tempDir();
		const { run, files } = await launch(dir, "line one\nline two");
		expect(await run.done).toEqual({ code: 3 });
		const log = await readFile(files.log, "utf8");
		expect(log).toContain('args:["-p","--model","anthropic/claude-x","--yolo"]');
		expect(log).toContain("prompt:line one\nline two");
		expect(log).toContain("warning on stderr");
		expect(log).toContain("cwd:");
		expect(log).toContain("registeredProfile:true");
	});

	it("a run loads ai-memory's extension root while memory is on (the extension flags come from the service)", async () => {
		const dir = await tempDir();
		const asked: string[] = [];
		const { run, files } = await launch(dir, "x", join(dir, "run.log"), ["-e", "/app/ai-memory/omp-ext"], asked);
		await run.done;
		expect(asked).toEqual([dir]);
		expect(await readFile(files.log, "utf8")).toContain(
			'args:["-p","-e","/app/ai-memory/omp-ext","--model","anthropic/claude-x","--yolo"]',
		);
	});

	it("a run carries the Credit use switch and the extension that applies it, since it has no bridge", async () => {
		const dir = await tempDir();
		const creditSpend = { args: ["-e", "/app/gui-bridge/credit-spend-run.ts"], env: { MOMO_CREDIT_SPEND: "0" } };
		const { run, files } = await launch(dir, "x", join(dir, "run.log"), undefined, [], creditSpend);
		await run.done;
		const log = await readFile(files.log, "utf8");
		expect(log).toContain(
			'args:["-p","-e","/app/gui-bridge/credit-spend-run.ts","--model","anthropic/claude-x","--yolo"]',
		);
		expect(log).toContain("credit:0");
	});

	it("an unwritable log neither crashes main nor stops the run", async () => {
		const dir = await tempDir();
		const unwritable = join(dir, "log-is-a-directory");
		await mkdir(unwritable);
		const uncaught: unknown[] = [];
		const onUncaught = (error: unknown) => uncaught.push(error);
		process.on("uncaughtException", onUncaught);
		try {
			const { run } = await launch(dir, "line one", unwritable);
			expect(await run.done).toEqual({ code: 3 });
			expect(uncaught).toEqual([]);
		} finally {
			process.off("uncaughtException", onUncaught);
		}
	});

	/**
	 * Another process's start and death have no event this process can await,
	 * so this one integration test polls them against the real clock.
	 */
	async function pollUntil(check: () => Promise<boolean> | boolean): Promise<boolean> {
		for (let attempt = 0; attempt < 200; attempt++) {
			if (await check()) return true;
			const { promise, resolve } = Promise.withResolvers<void>();
			setTimeout(resolve, 25);
			await promise;
		}
		return false;
	}

	it("stop kills omp's process tree through the supervisor", async () => {
		const dir = await tempDir();
		const { run } = await launch(dir, "hang please");
		let pid = 0;
		await pollUntil(async () => {
			pid = Number(await readFile(join(dir, "pid"), "utf8").catch(() => "0"));
			return pid > 0;
		});
		expect(pid).toBeGreaterThan(0);
		run.stop();
		expect(await run.done).toEqual({ code: SUPERVISOR_STOPPED_CODE });
		const gone = await pollUntil(() => {
			try {
				process.kill(pid, 0);
				return false;
			} catch {
				return true;
			}
		});
		expect(gone).toBe(true);
	});
});
