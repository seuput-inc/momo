import { beforeAll, describe, expect, it } from "vitest";
import cases from "../../native/momo/crates/core/src/diagnostic_bundle/redact-cases.json";
import { redactDiagnosticsText } from "../../resources/gui-bridge/redactor";
import { core } from "./core/process";
import { IPC_POLICY } from "./web/ipc-policy";

beforeAll(async () => {
	await core().call("ipc.start", { policy: IPC_POLICY, windowCreates: true });
});

/** Exercise Copy diagnostics through its page channel with only the display and log source replaced. */
async function report(logLines: string[], probeLines: string[] = []): Promise<string> {
	const off = core().on("port", (data, _bin, generation) => {
		const { port, ask, method } = data as { port: number; ask: number; method: string };
		if (port !== 0 || method !== "diagnostics.facts") return;
		const value = {
			system: {
				appVersion: "1",
				packaged: false,
				electron: "shell",
				chrome: "?",
				platform: "test",
				arch: "test",
				osRelease: "test",
				osVersion: "test",
			},
			display: { rendering: "hardware" },
			logLines,
			probeLines,
		};
		void core().call("ports.answer", { port, ask, ok: true, value }, { generation });
	});
	try {
		const answer = await core().call<{ value: string }>("ipc.call", {
			caller: { key: "w1", window: 1 },
			channel: "diagnostics:build",
			dir: "invoke",
			args: [],
		});
		return answer.result.value;
	} finally {
		off();
	}
}

describe("redacting the core diagnostic report", () => {
	it("keeps the native diagnostics fixtures aligned with the bridge redactor", () => {
		for (const [input, expected] of cases) expect(redactDiagnosticsText(input!)).toBe(expected);
	});

	it("redacts setup paths, peer credentials and every probe and runtime line", async () => {
		const secret = `ghp_${"a1B2".repeat(9)}`;
		const text = await report(
			[
				"- bun (required): present; present 1.2.19 (/Users/seuput/.bun/bin/bun)",
				JSON.stringify({ cwd: "/Users/seuput/proj", message: `login ${secret} at 100.100.1.2` }),
			],
			['{"source":"turn-wait","message":"check user@example.invalid"}'],
		);
		expect(text).toContain("~/.bun/bin/bun");
		expect(text).toContain("<email>");
		expect(text).toContain("<tailnet-ip>");
		expect(text).not.toContain("seuput");
		expect(text).not.toContain(secret);
	});

	it("redacts an entire token straddling the 3,000-unit log clip before shortening the line", async () => {
		const prefix = "x ".repeat(1_495);
		const text = await report([`${prefix}ghp_${"a1B2".repeat(9)} ${"word ".repeat(20)}`]);
		expect(text).toContain("<token>");
		expect(text).not.toContain("ghp_");
		expect(text.split("\n").at(-1)).toHaveLength(3_001);
		expect(text.endsWith("…")).toBe(true);
	});

	it("keeps the report valid Unicode when a clip falls inside a surrogate pair", async () => {
		const prefix = " ".repeat(2_999);
		expect(await report([`${prefix}😀`])).toContain(`${prefix}�…`);
	});

	it("redacts PEM secrets spanning several report lines", async () => {
		const text = await report(["-----BEGIN PRIVATE KEY-----", "hidden", "-----END PRIVATE KEY-----"]);
		expect(text).toContain("<secret>");
		expect(text).not.toContain("hidden");
	});
});
