import { afterEach, describe, expect, it } from "vitest";
import { core } from "./core/process";
import { type LeasePoll, whenSessionFree } from "./session-free";
import { StockHelper } from "./stock-helper";

const helpers: StockHelper[] = [];
afterEach(async () => {
	await Promise.all(helpers.splice(0).map(helper => helper.stop()));
	await core().call("clock.real", {});
});

async function clock() {
	await core().call("clock.manual", { nowMs: 0 });
	// The real stock lane receives a boolean from its worker, just as it does from stock's lease.
	const helper = new StockHelper(".", {
		launch: async () => ({
			bin: process.execPath,
			args: [
				"-e",
				`require("node:readline").createInterface({input: process.stdin}).on("line", line => {
				const { id, method, params } = JSON.parse(line);
				console.log(JSON.stringify({ id, result: method === "sessions.owned" && params.owned }));
			})`,
			],
			env: process.env,
		}),
	});
	helpers.push(helper);
	let now = 0;
	const asked: number[] = [];
	return {
		asked,
		now: () => now,
		sleep: async (ms: number) => {
			now += ms;
			await core().call("clock.advance", { ms });
		},
		poll:
			(until: number) =>
			async (_path: string, started: number): Promise<LeasePoll> => {
				asked.push(now);
				return helper.request("sessions.owned", { owned: now < until }, { pollStartedMs: started });
			},
	};
}

describe("whenSessionFree", () => {
	it("waits while another omp still owns the session, and opens it as soon as the owner lets go", async () => {
		const c = await clock();
		expect(await whenSessionFree("/s/a.jsonl", { poll: c.poll(1_000), now: c.now, sleep: c.sleep })).toBe("free");
		expect(c.asked.at(-1)).toBe(1_000);
	});

	it("says the session is still owned once the wait runs out, so nothing opens it (an omp in a terminal)", async () => {
		const c = await clock();
		expect(
			await whenSessionFree("/s/a.jsonl", { poll: c.poll(Number.POSITIVE_INFINITY), now: c.now, sleep: c.sleep }),
		).toBe("owned");
		expect(c.now()).toBeGreaterThanOrEqual(60_000);
		expect(c.now()).toBeLessThanOrEqual(60_000 + 2_000);
	});

	it("asks fast while the owner is likely just closing, then every 2 s", async () => {
		const c = await clock();
		await whenSessionFree("/s/a.jsonl", { poll: c.poll(Number.POSITIVE_INFINITY), now: c.now, sleep: c.sleep });
		const gaps = c.asked.slice(1).map((at, i) => at - (c.asked[i] ?? 0));
		expect(gaps.slice(0, 20).every(gap => gap === 250)).toBe(true);
		expect(gaps.at(-1)).toBe(2_000);
		expect(c.asked.length).toBeLessThan(60);
	});

	it("does not wait when it cannot tell, and says the ownership was unknown", async () => {
		const c = await clock();
		const poll = async (): Promise<LeasePoll> => {
			throw new Error("no stock helper");
		};
		const unknown: unknown[] = [];
		expect(
			await whenSessionFree("/s/a.jsonl", {
				poll,
				unknown: error => unknown.push(error),
				now: c.now,
				sleep: c.sleep,
			}),
		).toBe("free");
		expect(c.now()).toBe(0);
		expect(unknown.map(error => (error as Error).message)).toEqual(["no stock helper"]);
	});
});
