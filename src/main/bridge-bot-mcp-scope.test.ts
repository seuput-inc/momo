/**
 * A bot chat's host MCP scope (resources/gui-bridge/extensions/mcp-bot-scope.ts): what the payload may hold, which
 * calls the `tool_call` guard refuses, and the turn note's line. The live drop and refusal on the installed omp:
 * bridge-bot-mcp-stock.test.ts.
 */
import { readFileSync } from "node:fs";
import path from "node:path";
import { afterEach, describe, expect, it, vi } from "vitest";
import {
	BOT_HOST_MCP_ENV,
	botMcpScope,
	MOMO_OWN_MCP_SERVERS,
	mcpServerOfTool,
	parseHostMcp,
	parseHostMcpSeed,
	scopeAllows,
	scopeLine,
	scopeRefusal,
	setBotMcpScope,
} from "../../resources/gui-bridge/extensions/mcp-bot-scope";
import { botNote, parseBotContext } from "../../resources/gui-bridge/modes/bots-core";

afterEach(() => {
	setBotMcpScope(null);
});

const TOOLS = [
	{ name: "mcp__github_create_issue", mcpServerName: "github" },
	{ name: "mcp__linear_list", mcpServerName: "linear" },
	{ name: "read" },
];

describe("a bot chat's host MCP scope", () => {
	it("reads null or a list from the payload, and anything else as nothing allowed", () => {
		expect(parseHostMcp(undefined)).toBeNull();
		expect(parseHostMcp(null)).toBeNull();
		expect(parseHostMcp(["github", "github", "", 3, " "])).toEqual(["github"]);
		expect(parseHostMcp("github")).toEqual([]);
		expect(parseHostMcp({ github: true })).toEqual([]);
		// Trimmed as the core's `host_mcp_of` trims, so a hand-edited journal names the same server.
		expect(parseHostMcp([" github ", "github", "\tlinear\n"])).toEqual(["github", "linear"]);
	});

	it("allows every server without a scope and only the listed ones with one, names compared exactly", () => {
		expect(scopeAllows(null, "anything")).toBe(true);
		expect(scopeAllows(["github"], "github")).toBe(true);
		expect(scopeAllows(["github"], "GitHub")).toBe(false);
		expect(scopeAllows([], "github")).toBe(false);
	});

	it("never takes Momo's own memory and computer-use servers away, whatever the scope", () => {
		for (const own of MOMO_OWN_MCP_SERVERS) {
			expect(scopeAllows([], own)).toBe(true);
			expect(
				scopeRefusal([], `mcp__${own}_x`, {}, [{ name: `mcp__${own}_x`, mcpServerName: own }], []),
			).toBeUndefined();
		}
		// The names are the ones Momo mounts: the memory root's entry and the computer-use pack's.
		const root = path.join(__dirname, "../..");
		const memory = readFileSync(path.join(root, "native/momo/crates/services/src/aimemory/service/root.rs"), "utf8");
		const desktop = JSON.parse(
			readFileSync(path.join(root, "resources/momo-builtin/agent-desktop/.mcp.json"), "utf8"),
		) as {
			mcpServers: Record<string, unknown>;
		};
		expect([
			/pub const ROOT_SERVER: &str = "([^"]+)";/.exec(memory)?.[1],
			...Object.keys(desktop.mcpServers),
		]).toEqual(MOMO_OWN_MCP_SERVERS);
	});

	it("says what a narrowing revoked and whether a change widened it", () => {
		expect(setBotMcpScope(["github", "linear"])).toEqual({ revoked: [], widened: false });
		expect(setBotMcpScope(["linear"])).toEqual({ revoked: ["github"], widened: false });
		expect(setBotMcpScope(["linear", "slack"])).toEqual({ revoked: [], widened: true });
		expect(botMcpScope()).toEqual(["linear", "slack"]);
		expect(setBotMcpScope(null)).toEqual({ revoked: [], widened: true });
		expect(botMcpScope()).toBeNull();
	});

	it("maps a call to its server, and an MCP-named tool the manager lost to no server", () => {
		expect(mcpServerOfTool("mcp__github_create_issue", TOOLS)).toBe("github");
		expect(mcpServerOfTool("mcp__gone_tool", TOOLS)).toBeNull();
		expect(mcpServerOfTool("read", TOOLS)).toBeUndefined();
	});

	it("refuses a call to a server outside the scope, or to an unknown MCP tool, and passes the rest", () => {
		const allowed = ["linear"];
		expect(scopeRefusal(null, "mcp__github_create_issue", {}, TOOLS, ["github"])).toBeUndefined();
		expect(scopeRefusal(allowed, "mcp__linear_list", {}, TOOLS, ["linear"])).toBeUndefined();
		expect(scopeRefusal(allowed, "mcp__github_create_issue", {}, TOOLS, [])).toContain('"github"');
		expect(scopeRefusal(allowed, "mcp__gone_tool", {}, TOOLS, [])).toContain("Blocked");
		expect(scopeRefusal(allowed, "read", { path: "src/a.ts" }, TOOLS, ["github"])).toBeUndefined();
		expect(scopeRefusal([], "mcp__linear_list", {}, TOOLS, [])).toContain('"linear"');
	});

	it("holds an mcp:// read while a server outside the scope is still connected", () => {
		const read = { path: "MCP://test://doc" };
		expect(scopeRefusal(["linear"], "read", read, TOOLS, ["linear", "github"])).toContain('"github"');
		expect(scopeRefusal(["linear"], "read", read, TOOLS, ["linear"])).toBeUndefined();
	});

	it("tells the bot what it may use only while the owner narrowed it", () => {
		expect(scopeLine(null)).toBe("");
		expect(scopeLine(undefined)).toBe("");
		expect(scopeLine(["github"])).toContain("github");
		expect(scopeLine([])).toContain("no host MCP servers");
	});

	it("carries the scope through the payload into the turn note, and no line for every server", () => {
		const bot = { id: "b1", name: "Scout", folder: "/bots/scout", paused: false, firstRun: false };
		const scoped = parseBotContext({ bot, items: [], needsYou: [], live: [], hostMcp: ["github"] });
		expect(scoped?.hostMcp).toEqual(["github"]);
		expect(botNote(scoped!, [], "hi")?.content).toContain("Host MCP servers your owner allows you: github.");
		const every = parseBotContext({ bot, items: [], needsYou: [], live: [] });
		expect(every?.hostMcp).toBeNull();
		expect(botNote(every!, [], "hi")?.content).not.toContain("MCP");
	});

	it("reads the spawn's scope: absent is none given, null every server, a list those, anything unreadable nothing", () => {
		expect(parseHostMcpSeed(undefined)).toBeUndefined();
		expect(parseHostMcpSeed("null")).toBeNull();
		expect(parseHostMcpSeed("[]")).toEqual([]);
		expect(parseHostMcpSeed('[" linear "]')).toEqual(["linear"]);
		expect(parseHostMcpSeed("")).toEqual([]);
		expect(parseHostMcpSeed("{nope")).toEqual([]);
		// The name the core sets (`BOT_HOST_MCP_ENV` of service/work/bots.rs).
		const root = path.join(__dirname, "../..");
		const core = readFileSync(
			path.join(root, "native/momo/crates/agentctl/src/agentctl/service/work/bots.rs"),
			"utf8",
		);
		expect(/pub(?:\(crate\))? const BOT_HOST_MCP_ENV: &str = "([^"]+)";/.exec(core)?.[1]).toBe(BOT_HOST_MCP_ENV);
	});

	it("holds a fresh omp to its spawn's scope until a payload says otherwise, and a journal's copy never overrides either", async () => {
		vi.resetModules();
		const scope = await import("../../resources/gui-bridge/extensions/mcp-bot-scope");
		expect(scope.botMcpScopeTold()).toBe(false);
		scope.setBotMcpScope(["github"], "journal");
		expect(scope.botMcpScopeTold()).toBe(false);
		scope.seedBotMcpScope("[]");
		expect(scope.botMcpScope()).toEqual([]);
		expect(scope.botMcpScopeTold()).toBe(true);
		// A second bind of the same omp (a subagent's) does not put the spawn's scope back over a payload's.
		scope.setBotMcpScope(["linear"]);
		scope.seedBotMcpScope("[]");
		expect(scope.botMcpScope()).toEqual(["linear"]);
		vi.resetModules();
		const plain = await import("../../resources/gui-bridge/extensions/mcp-bot-scope");
		plain.seedBotMcpScope(undefined);
		expect(plain.botMcpScope()).toBeNull();
		expect(plain.botMcpScopeTold()).toBe(false);
		vi.resetModules();
	});
});
