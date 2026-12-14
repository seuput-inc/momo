import { describe, expect, it } from "vitest";
import type { RpcMcpServerInfo } from "../../../../shared/rpc-types";
import { installedPreset, matchingPresets } from "./McpCatalog";

describe("MCP catalog", () => {
	it("searches names and packages within the selected category", () => {
		const all = matchingPresets("", "all");
		expect(new Set(all.map(item => item.id)).size).toBe(all.length);
		expect(all.length).toBeGreaterThanOrEqual(12);
		expect(matchingPresets("  CONTEXT7 ", "docs").map(p => p.id)).toEqual(["context7"]);
		expect(matchingPresets("context7", "team")).toEqual([]);
		expect(matchingPresets("server-memory", "data").map(p => p.id)).toEqual(["memory"]);
	});
	it("recognizes an existing URL even under a local alias but not a passive discovery", () => {
		const preset = matchingPresets("context7", "docs")[0];
		const server: RpcMcpServerInfo = {
			name: "library",
			transport: "http",
			enabled: false,
			status: "disconnected",
			authed: false,
			toolCount: 0,
			url: preset.url,
		};
		expect(installedPreset(preset, [server])).toBe(server);
		expect(
			installedPreset(preset, [{ ...server, offReason: { kind: "otherTool", tool: "Codex", provider: "codex" } }]),
		).toBeUndefined();
	});
});
