import { describe, expect, it } from "vitest";
import { redactDiagnosticsReport } from "./diagnostics";

describe("redacting the core diagnostic report", () => {
	it("redacts setup paths, peer credentials and every probe and runtime line", () => {
		const secret = `ghp_${"a1B2".repeat(9)}`;
		const report = redactDiagnosticsReport([
			"Momo diagnostics",
			"- bun (required): present; present 1.2.19 (/Users/seuput/.bun/bin/bun)",
			{ log: '{"source":"turn-wait","message":"check user@example.invalid"}' },
			{ log: JSON.stringify({ cwd: "/Users/seuput/proj", message: `login ${secret} at 100.100.1.2` }) },
		]);
		expect(report).toContain("~/.bun/bin/bun");
		expect(report).toContain("<email>");
		expect(report).toContain("<tailnet-ip>");
		expect(report).not.toContain("seuput");
		expect(report).not.toContain(secret);
	});

	it("redacts an entire token straddling the 3,000-unit log clip before shortening the line", () => {
		const prefix = "x ".repeat(1_495);
		const report = redactDiagnosticsReport([{ log: `${prefix}ghp_${"a1B2".repeat(9)} ${"word ".repeat(20)}` }]);
		expect(report).toContain("<token>");
		expect(report).not.toContain("ghp_");
		expect(report).toHaveLength(3_001);
		expect(report.endsWith("…")).toBe(true);
	});

	it("keeps the report valid Unicode when a clip falls inside a surrogate pair", () => {
		const prefix = " ".repeat(2_999);
		expect(redactDiagnosticsReport([{ log: `${prefix}😀` }])).toBe(`${prefix}�…`);
	});

	it("redacts PEM secrets spanning several report lines", () => {
		expect(redactDiagnosticsReport(["-----BEGIN PRIVATE KEY-----", "hidden", "-----END PRIVATE KEY-----"])).toBe(
			"<secret>",
		);
	});
});
