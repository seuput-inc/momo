import { afterEach, describe, expect, it, vi } from "vitest";
import {
	type BatchEntry,
	createPendingToolCalls,
	replayableBranch,
	replayOfEarlierLife,
	TOOL_EXECUTION_START,
} from "../../resources/gui-bridge/quit-journal-core";

afterEach(() => {
	vi.useRealTimers();
});

describe("the tool calls a quit waits for", () => {
	it("lets a quit with nothing running go at once", async () => {
		expect(await createPendingToolCalls().settled(1_000)).toBe(true);
	});

	it("holds the quit until every started call has its result, however they finish", async () => {
		const calls = createPendingToolCalls();
		calls.start("a");
		calls.start("b");
		let outcome: boolean | undefined;
		void calls.settled(1_000).then(value => {
			outcome = value;
		});
		calls.settle("b");
		await Promise.resolve();
		expect(outcome).toBeUndefined();
		calls.settle("a");
		await vi.waitFor(() => expect(outcome).toBe(true));
	});

	it("gives up after the bound when a tool never returns, and says so", async () => {
		vi.useFakeTimers();
		const calls = createPendingToolCalls();
		calls.start("stuck");
		const waiting = calls.settled(1_500);
		await vi.advanceTimersByTimeAsync(1_499);
		let done = false;
		void waiting.then(() => {
			done = true;
		});
		await Promise.resolve();
		expect(done).toBe(false);
		await vi.advanceTimersByTimeAsync(1);
		expect(await waiting).toBe(false);
	});

	it("does not count a result for a call it never saw", async () => {
		const calls = createPendingToolCalls();
		calls.start("a");
		calls.settle("other");
		expect(calls.size).toBe(1);
	});
});

describe("a command stock's replay would run a second time", () => {
	const started = Date.parse("2026-11-20T10:00:00.000Z");
	const before = "2026-11-20T09:59:00.000Z";
	const after = "2026-11-20T10:00:05.000Z";
	const call = (timestamp: string) => ({
		type: "message",
		id: "a1",
		timestamp,
		message: { role: "assistant", content: [{ type: "toolCall", id: "call_1", name: "bash" }] },
	});
	const result = (text: string, timestamp: string) => ({
		type: "message",
		id: "r1",
		timestamp,
		message: { role: "toolResult", toolCallId: "call_1", content: [{ type: "text", text }] },
	});
	const claim = { type: "custom", id: "c1", timestamp: after };

	it("is refused with what the earlier process returned, past the entries other hooks journal", () => {
		const anchor = call(before);
		const entries = [anchor, result("[main 1a2b3c] chore: empty\n\nCommand aborted", before), claim];
		expect(replayOfEarlierLife(entries, [anchor, claim], "call_1", started)).toEqual({
			earlier: "[main 1a2b3c] chore: empty\n\nCommand aborted",
		});
	});

	it("is refused without an earlier result when the process died while it ran", () => {
		const anchor = call(before);
		const unknown = result("Previous OMP process exited before this tool returned; its outcome is unknown.", after);
		expect(replayOfEarlierLife([anchor, unknown], [anchor], "call_1", started)).toEqual({});
	});

	it("runs when this process journaled the call: a person's own retry", () => {
		const anchor = call(after);
		expect(replayOfEarlierLife([anchor], [anchor], "call_1", started)).toBeUndefined();
	});

	it("runs a new call while an earlier result is the branch's last message", () => {
		const done = result("ok", before);
		expect(replayOfEarlierLife([call(before), done], [call(before), done], "call_1", started)).toBeUndefined();
	});
});

const user: BatchEntry = { type: "message", message: { role: "user", content: "go" } };

function batch(...calls: Array<{ id: string; name: string; arguments?: Record<string, unknown> }>): BatchEntry {
	return {
		type: "message",
		message: {
			role: "assistant",
			content: calls.map(call => ({ type: "toolCall", arguments: {}, ...call })),
		},
	};
}

const started = (toolCallId: string): BatchEntry => ({
	type: "custom",
	customType: TOOL_EXECUTION_START,
	data: { toolCallId, toolName: "x", startedAt: "2026-12-14T00:00:00.000Z" },
});

const cut = (toolCallId: string): BatchEntry => ({
	type: "message",
	message: { role: "toolResult", content: [{ type: "text", text: "outcome unknown" }], toolCallId } as never,
});

const never = () => false;

/** A relaunch's restore reopens a card the quit cut (quit-journal.ts `replayCutCardsOnRestore`). */
describe("the branch a relaunch's restore reads", () => {
	it("leaves cleared cards alone and keeps their history when reopening a newer card", () => {
		const cleared = [user, batch({ id: "a", name: "ask" }), started("a"), { type: "reset_boundary" }];
		expect(replayableBranch(cleared, never)).toBeUndefined();
		const branch = [...cleared, user, batch({ id: "b", name: "ask" }), started("b")];
		expect(replayableBranch(branch, never)).toEqual(branch.slice(0, -1));
	});

	it("hides the start of an ask, so stock replays its batch", () => {
		const branch = [user, batch({ id: "a", name: "ask" }), started("a"), cut("a")];
		expect(replayableBranch(branch, never)).toEqual([branch[0], branch[1], branch[3]]);
	});

	it("hides the start of a plain bash call whose command never reached the shell", () => {
		const branch = [user, batch({ id: "b", name: "bash", arguments: { command: "echo hi" } }), started("b")];
		expect(replayableBranch(branch, never)).toEqual([user, branch[1]]);
		expect(replayableBranch(branch, id => id === "b")).toBeUndefined();
	});

	it("leaves stock's judgment when a started call may have landed something", () => {
		const pty = batch({ id: "b", name: "bash", arguments: { command: "vim", pty: true } });
		expect(replayableBranch([user, pty, started("b")], never)).toBeUndefined();
		const mixed = batch({ id: "a", name: "ask" }, { id: "w", name: "write" });
		expect(replayableBranch([user, mixed, started("a"), started("w")], never)).toBeUndefined();
	});

	it("changes nothing when no call started, or the batch is behind a newer prompt", () => {
		expect(replayableBranch([user, batch({ id: "a", name: "ask" })], never)).toBeUndefined();
		const older = [user, batch({ id: "a", name: "ask" }), started("a"), cut("a"), user];
		expect(replayableBranch(older, never)).toBeUndefined();
	});

	it("keeps the starts of an earlier batch", () => {
		const branch = [
			user,
			batch({ id: "r", name: "read" }),
			started("r"),
			cut("r"),
			batch({ id: "a", name: "ask" }),
			started("a"),
		];
		expect(replayableBranch(branch, never)).toEqual(branch.slice(0, 5));
	});
});
