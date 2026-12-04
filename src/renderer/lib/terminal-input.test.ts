import { describe, expect, it } from "vitest";
import { orderedTerminalInput } from "./terminal-input";

describe("orderedTerminalInput", () => {
	it("keeps a same-tick burst in order, one write in flight, even when the link answers out of order", async () => {
		const sent: string[] = [];
		const answers: Array<() => void> = [];
		let inFlight = 0;
		let most = 0;
		const write = orderedTerminalInput(data => {
			sent.push(data);
			inFlight++;
			most = Math.max(most, inFlight);
			return new Promise<void>(resolve =>
				answers.push(() => {
					inFlight--;
					resolve();
				}),
			);
		});
		for (const key of ["c", "l", "e", "a", "r"]) write(key);
		// The first key leaves at once; the rest wait for it.
		expect(sent).toEqual(["c"]);
		answers.shift()?.();
		await Promise.resolve();
		await Promise.resolve();
		expect(sent).toEqual(["c", "lear"]);
		write("\r");
		answers.shift()?.();
		await new Promise(resolve => setTimeout(resolve, 0));
		answers.shift()?.();
		await new Promise(resolve => setTimeout(resolve, 0));
		expect(sent.join("")).toBe("clear\r");
		expect(sent).toEqual(["c", "lear", "\r"]);
		expect(most).toBe(1);
	});

	it("goes on after a failed write", async () => {
		const sent: string[] = [];
		let fail = true;
		const write = orderedTerminalInput(async data => {
			sent.push(data);
			if (fail) {
				fail = false;
				throw new Error("offline");
			}
		});
		write("a");
		write("b");
		await new Promise(resolve => setTimeout(resolve, 0));
		expect(sent).toEqual(["a", "b"]);
	});
});
