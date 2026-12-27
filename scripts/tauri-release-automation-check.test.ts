import { setTimeout as delay } from "node:timers/promises";
import { beforeEach, expect, it, vi } from "vitest";
import { AUTOMATION_STRINGS, automationStringsIn, requireClosedPorts } from "./tauri-release-automation-check";

vi.mock("node:timers/promises", () => ({ setTimeout: vi.fn(async () => {}) }));
vi.mock("./tauri-native-smoke", () => ({}));

const running = new Promise<never>(() => {});
const ports = [
	{ port: 1, what: "WebDriver" },
	{ port: 2, what: "loader" },
	{ port: 3, what: "host" },
];
const endpoints = ports.flatMap(({ port }) => [
	["127.0.0.1", port],
	["::1", port],
]);

beforeEach(() => vi.clearAllMocks());

it("starts every loopback check in each round and waits for all three rounds", async () => {
	const first = Promise.withResolvers<boolean>();
	const check = vi.fn(async () => false).mockReturnValueOnce(first.promise);
	const done = requireClosedPorts(ports, running, check);
	expect(check.mock.calls).toEqual(endpoints);
	expect(delay).not.toHaveBeenCalled();
	first.resolve(false);
	await done;
	expect(check.mock.calls).toEqual([...endpoints, ...endpoints, ...endpoints]);
	expect(vi.mocked(delay).mock.calls).toEqual([[300], [300], [300]]);
});

it.each(ports)("fails even for a listener on the last IPv6 check of $what", async ({ port, what }) => {
	let round = 0;
	const check = async (host: string, name: number) => name === port && host === "::1" && ++round === 3;
	await expect(requireClosedPorts(ports, running, check)).rejects.toThrow(
		`::1:${port} accepts connections although the released host got ${what}`,
	);
});

it("propagates an early exit while a connection is pending", async () => {
	const app = Promise.withResolvers<never>();
	const pending = Promise.withResolvers<boolean>();
	const done = requireClosedPorts(ports, app.promise, () => pending.promise);
	app.reject(new Error("app exited"));
	await expect(done).rejects.toThrow("app exited");
	pending.resolve(false);
});

it("still detects automation in the positive control and in a shipping binary", () => {
	expect(automationStringsIn(Buffer.from("clean binary"))).toEqual([]);
	for (const marker of AUTOMATION_STRINGS) expect(automationStringsIn(Buffer.from(marker))).toContain(marker);
});
