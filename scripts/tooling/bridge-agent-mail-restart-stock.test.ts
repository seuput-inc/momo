import { existsSync } from "node:fs";
import { afterAll, describe, expect, it } from "vitest";
import {
	commandDrainMs,
	QUIT_COMMAND_DRAIN_ENV,
	QUIT_COMMAND_DRAIN_MS,
} from "../../resources/gui-bridge/quit-journal-core";
import type { MailKind } from "./agent-control/mail";
import {
	atEnd,
	CLEANUP_MS,
	HOLD,
	journaledMail,
	mail,
	type Omp,
	type Provider,
	runCleanups,
	sessionFiles,
	startOmp,
	startProvider,
	TOOL,
} from "./bridge-agent-mail-stock-harness";
import { INSTALLED_OMP as omp } from "./test-bridge-probe";

/**
 * What stock omp does with a report its bridge accepted while a turn runs, when the omp then ends, measured on the
 * installed omp with a scripted provider on loopback.
 *
 * Reported on 21 Oct 2026: a child's `done` to its parent, inside a long tool call, was never journaled after an update
 * restart (it went as a `followUp`, which stock keeps in memory until the turn that answers it). Every report a busy
 * receiver gets is now an `aside`. A quit (stdin ends, stock disposes the session) journals a queued aside; a SIGKILL
 * (a crash, a force-quit of Momo) before the next step boundary loses it. So main keeps every accepted report
 * (the core's `agentctl/journal/mail_outbox.rs`) until the receiver's journal holds its id and sends it again, with the same id, to
 * the omp that replaces the killed one; the bridge answers whether an id is journaled or only queued.
 */
afterAll(runCleanups, CLEANUP_MS);

/**
 * The stop's wait for a running command (quit-journal.ts, 20 s) as these omps have it: the shell call under test sleeps
 * far past it, so the stop still ends the wait with the call running and aborts it, a second after it began. The
 * relaunch below gets it too: the cleanup's stop of that omp also found a command running.
 */
const DRAIN = { [QUIT_COMMAND_DRAIN_ENV]: "1000" };

async function busyOmp(prompt: string, assert = expect): Promise<{ provider: Provider; session: Omp }> {
	const provider = await startProvider();
	atEnd(() => provider.close());
	const session = await startOmp(provider, undefined, assert, DRAIN);
	// Stock writes the session file with its first reply; the turn under test comes after it.
	await session.send({ type: "prompt", message: "first" });
	await assert.poll(() => session.frames.some(frame => frame.type === "agent_end"), { timeout: 30_000 }).toBe(true);
	await session.send({ type: "prompt", message: prompt });
	if (prompt === TOOL)
		await assert
			.poll(() => session.frames.some(frame => frame.type === "tool_execution_start"), { timeout: 30_000 })
			.toBe(true);
	else await assert.poll(() => provider.turns, { timeout: 30_000 }).toBeGreaterThan(1);
	return { provider, session };
}

describe.skipIf(!existsSync(omp))("a report accepted by a busy receiver whose omp is then closed", () => {
	const cases: Array<[MailKind, string, string]> = [
		["done", "a model request", HOLD],
		["done", "a tool call", TOOL],
		["review", "a model request", HOLD],
		["review", "a tool call", TOOL],
		["question", "a model request", HOLD],
		["question", "a tool call", TOOL],
		["blocked", "a tool call", TOOL],
		["progress", "a tool call", TOOL],
		["note", "a model request", HOLD],
	];
	// Each case owns its provider, bridge, omp, working tree and journal. Let
	// Vitest overlap the real command drain on quit (`DRAIN` per busy shell).
	// Keep the crash and resume sequence below separate.
	for (const [kind, where, prompt] of cases) {
		it.concurrent(`is journaled: ${kind} during ${where}`, async ({ expect }) => {
			const { session } = await busyOmp(prompt, expect);
			expect(await session.bridge.request("agent_control.mail", mail(kind, `m-${kind}`))).toEqual({});
			await session.stop();
			expect(journaledMail(session.isolated)).toEqual([`m-${kind}`]);
		}, 120_000);
	}

	it("a done SIGKILL cut before the step boundary reaches the replacing omp's journal once, through the outbox", async () => {
		const { provider, session } = await busyOmp(TOOL);
		// The outbox is the core's (`agentctl/journal/mail_outbox.rs`, its pass pinned by that module's tests): what is
		// measured here is the receiver's side, so the kept report is a plain list and a pass the rule it follows.
		const report = mail("done", "killed-done");
		// What main does when the receiver accepts a report: keep it until the journal holds it.
		expect(await session.bridge.request("agent_control.mail", report)).toEqual({});
		const outbox = [report];
		await session.kill();
		expect(journaledMail(session.isolated)).toEqual([]);

		// The relaunch: the same session file in a new omp.
		const [file] = sessionFiles(session.isolated);
		const again = await startOmp(
			provider,
			{ isolated: session.isolated, root: session.root, session: file as string },
			expect,
			DRAIN,
		);
		const asked: unknown[] = [];
		// One pass: each kept report goes again, with its id, to the omp that holds the session; an answer that says the
		// journal holds it settles it.
		const pass = async () => {
			for (const entry of [...outbox]) {
				const answer = await again.bridge.request<{ duplicate?: boolean; journaled?: boolean }>(
					"agent_control.mail",
					entry,
				);
				asked.push(answer);
				if (answer.duplicate && answer.journaled) outbox.splice(outbox.indexOf(entry), 1);
			}
		};
		await pass();
		await expect.poll(() => journaledMail(session.isolated), { timeout: 30_000 }).toEqual(["killed-done"]);
		await pass();
		await pass();
		expect(asked).toEqual([{}, { duplicate: true, journaled: true }]);
		expect(outbox).toEqual([]);
		expect(journaledMail(session.isolated)).toEqual(["killed-done"]);
	}, 180_000);
});

describe("the stop's wait for a running command", () => {
	it("is 20 s, and a test hook only shortens it", () => {
		expect(QUIT_COMMAND_DRAIN_MS).toBe(20_000);
		expect(commandDrainMs(undefined)).toBe(20_000);
		expect(commandDrainMs(DRAIN[QUIT_COMMAND_DRAIN_ENV])).toBe(1_000);
		for (const override of ["", "0", "-5", "soon", "60000"]) expect(commandDrainMs(override)).toBe(20_000);
	});
});
