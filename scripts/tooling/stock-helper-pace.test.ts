/** `sessions.paceRows` (resources/gui-bridge/stock-helper/pace.ts): the core's pages of a journal, folded by name. */
import { expect, it } from "vitest";
import { methods } from "../../resources/gui-bridge/stock-helper/pace";
import { pace } from "./session-pace";

const at = (second: number) => new Date(Date.UTC(2026, 11, 1, 0, 0, second)).toISOString();
const ROWS = [
	{ type: "session", version: 3, id: "s", timestamp: at(0), cwd: "/work" },
	{ type: "message", timestamp: at(1), message: { role: "user", content: "go" } },
	{
		type: "message",
		timestamp: at(5),
		message: {
			role: "assistant",
			content: [{ type: "toolCall", id: "t1", name: "bash", arguments: { command: "ls" } }],
		},
	},
	{ type: "message", timestamp: at(9), message: { role: "toolResult", toolCallId: "t1", content: [] } },
].map(row => JSON.stringify(row));

const send = (fold: string, rows: string[], last: boolean, reset = false) =>
	methods["sessions.paceRows"]?.({ fold, reset, rows: rows.join("\n"), last });

it("folds pages as the whole journal reads, and goes on with what was added", async () => {
	expect(await send("grown", ROWS.slice(0, 2), false, true)).toEqual({});
	expect(await send("grown", ROWS.slice(2, 3), true)).toEqual({ pace: pace(ROWS.slice(0, 3)) });
	expect(await send("grown", ROWS.slice(3), true)).toEqual({ pace: pace(ROWS) });
	// A journal written anew starts over.
	expect(await send("grown", ROWS.slice(0, 1), true, true)).toEqual({ pace: pace(ROWS.slice(0, 1)) });
});

it("says a fold it does not hold is unknown, the least recently used of 64 dropped first", async () => {
	expect(await send("never", ROWS, true)).toEqual({ unknown: true });
	await send("oldest", ROWS, true, true);
	for (let i = 0; i < 64; i++) await send(`other-${i}`, ROWS, true, true);
	expect(await send("oldest", [], true)).toEqual({ unknown: true });
	expect(await send("other-0", [], true)).toEqual({ pace: pace(ROWS) });
});
