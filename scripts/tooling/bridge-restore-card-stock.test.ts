import { existsSync } from "node:fs";
import { describe, it } from "vitest";
import { BLOCKING_UI_METHODS } from "../../src/shared/rpc-types";
import {
	type Omp,
	type ToolStep as Step,
	serveCompletions,
	startTestOmp,
	type RestoreTest as T,
	testFolders,
} from "./bridge-restore-fixture";
import { INSTALLED_OMP as omp } from "./test-bridge-probe";

/**
 * A card open when the app quits into an update comes back after the relaunch (bridge `composer.restore_interrupted`
 * → stock `restoreSession`, what TurnResume runs for an `asking` marker), on the installed omp with a scripted
 * OpenAI-compatible provider on loopback (no model spend). The automatic update stops waiting for such a card once
 * nobody has given the computer input for ten minutes (app-auto-update.ts): safe only because the same question
 * reopens. Stock replays the cut-off call itself (the batch is fully failed or left pending), so the model is not
 * asked again: since omp 19.4.1 stock replays no batch with a started call, and the bridge hands its restore the
 * branch without the start of a call that landed nothing (an `ask`, a `bash` call whose command never ran:
 * quit-journal.ts `replayCutCardsOnRestore`).
 */
const PROMPT = "CARD-MARK go";

/** How the app stops a tab's omp at a quit (omp-stop.ts): SIGTERM on POSIX, stdin first with ai-memory's grace or on Windows. */
type Stop = "sigterm" | "stdin";

/** The cards an omp asked the person: what each one showed. */
const cards = (o: Omp) =>
	o.frames
		.filter(frame => frame.type === "extension_ui_request" && BLOCKING_UI_METHODS[String(frame.method)] === true)
		.map(({ method, title, options, html }) => (method === "form" ? { method, html } : { method, title, options }));

/** The tab's turn waits on `step`'s card when the app quits into an update; the relaunch continues it as TurnResume does. */
async function relaunchOverCard(t: T, step: Step, how: Stop, extra: string[] = []) {
	const { expect } = t;
	let requests = 0;
	const provider = await serveCompletions((messages, tools) => {
		// Only the session's own turn offers bash. Side requests do not count.
		if (!tools.some(tool => tool.endsWith("bash"))) return { text: "side" };
		requests++;
		return messages.some(message => message.role === "tool")
			? { text: "ANSWERED" }
			: { ...step, callId: "call_card" };
	});
	t.onTestFinished(() => provider.close());
	const { isolated, root } = testFolders(t, "card");
	const startOmp = (resume: boolean) =>
		startTestOmp(t, { url: provider.url, isolated, root, resume, extraArgs: extra });
	const first = await startOmp(false);
	await first.send({ type: "prompt", message: PROMPT });
	await expect.poll(() => cards(first).length, { timeout: 60_000 }).toBe(1);
	await first.stop(how === "stdin" ? "EOF" : "SIGTERM");
	const asked = requests;
	const second = await startOmp(true);
	const outcome = await second.bridge.request<{ turn?: boolean; followUp?: boolean }>(
		"composer.restore_interrupted",
		{},
	);
	if (outcome.turn !== true && outcome.followUp !== true) await second.send({ type: "retry" });
	await expect.poll(() => cards(second).length, { timeout: 60_000 }).toBe(1);
	return { before: cards(first), after: cards(second), outcome, askedAgain: requests - asked };
}

const ASK: Step = {
	tool: "ask",
	args: {
		html: '<form><label>Which color?<select name="color"><option>red</option><option>blue</option></select></label></form>',
	},
};
const BASH: Step = { tool: "bash", args: { command: "echo approved-$((40+2))", i: "printing" } };

describe.skipIf(!existsSync(omp)).concurrent("a card open when the app quits into an update, on stock omp", () => {
	for (const how of ["sigterm", "stdin"] as const) {
		it(`reopens the same ask card after the relaunch (${how})`, async t => {
			const { expect } = t;
			const { before, after, outcome, askedAgain } = await relaunchOverCard(t, ASK, how);
			expect(before).toEqual([
				before[0]?.method === "form"
					? { method: "form", html: ASK.args.html }
					: { method: "select", title: "Which color?", options: ["red", "blue"] },
			]);
			expect(after).toEqual(before);
			expect(outcome).toMatchObject({ turn: true });
			expect(askedAgain).toBe(0);
		}, 240_000);

		it(`reopens the same approval card after the relaunch (${how})`, async t => {
			const { expect } = t;
			const { before, after, outcome, askedAgain } = await relaunchOverCard(t, BASH, how, [
				"--approval-mode",
				"always-ask",
			]);
			expect(before).toEqual([
				expect.objectContaining({ title: expect.stringContaining("echo approved-$((40+2))") }),
			]);
			expect(after).toEqual(before);
			expect(outcome).toMatchObject({ turn: true });
			expect(askedAgain).toBe(0);
		}, 240_000);
	}
});
