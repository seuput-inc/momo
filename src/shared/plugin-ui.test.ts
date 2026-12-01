import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";
import {
	matchesPluginPattern,
	PLUGIN_FRAME_CSP,
	PLUGIN_FRAME_SANDBOX,
	PLUGIN_FRAME_TAG,
	PLUGIN_FRAME_TEXT_MAX,
	PLUGIN_FRAME_URL,
	type PluginUiContribution,
	parsePluginFrameMessage,
	pluginEditorFor,
	pluginFrameDocument,
	pluginPanels,
} from "./plugin-ui";

function contribution(overrides: Partial<PluginUiContribution>): PluginUiContribution {
	return {
		plugin: "demo",
		version: "1.0.0",
		id: "csvx",
		kind: "editor",
		title: "CSVX",
		patterns: ["*.csvx"],
		permissions: [],
		wildcard: false,
		state: "approved",
		...overrides,
	};
}

describe("plugin editor patterns", () => {
	it("matches a whole file name with * and ?, case-insensitively", () => {
		expect(matchesPluginPattern("data.CSVX", "*.csvx")).toBe(true);
		expect(matchesPluginPattern("data.csvx.bak", "*.csvx")).toBe(false);
		expect(matchesPluginPattern("a.md", "?.md")).toBe(true);
		expect(matchesPluginPattern("ab.md", "?.md")).toBe(false);
		expect(matchesPluginPattern("Makefile", "makefile")).toBe(true);
		expect(matchesPluginPattern("x", "*")).toBe(true);
		expect(matchesPluginPattern("archive.tar.gz", "*.tar.*")).toBe(true);
	});

	it("opens a file only with an approved editor, a specific one before one for every file", () => {
		const everything = contribution({ plugin: "aaa", id: "all", patterns: ["*"], wildcard: true });
		const csvx = contribution({});
		const pending = contribution({ plugin: "bbb", id: "p", state: "pending" });
		const held = contribution({ plugin: "ccc", id: "h", state: "held" });
		const panel = contribution({ kind: "panel", id: "board", patterns: [] });
		expect(pluginEditorFor("src/data.csvx", [everything, csvx, pending, held, panel])?.id).toBe("csvx");
		expect(pluginEditorFor("src/readme.md", [everything, csvx])?.id).toBe("all");
		expect(pluginEditorFor("src/data.csvx", [pending, held, panel])).toBeUndefined();
		expect(pluginEditorFor("C:\\work\\data.csvx", [csvx])?.id).toBe("csvx");
		expect(pluginEditorFor("dir/", [everything])).toBeUndefined();
		expect(pluginPanels([panel, csvx, { ...panel, id: "x", state: "declined" }]).map(c => c.id)).toEqual(["board"]);
	});
});

describe("the editor frame", () => {
	it("starts every document with the no-network policy ahead of the plugin's page", () => {
		const doc = pluginFrameDocument('<meta http-equiv="Content-Security-Policy" content="default-src *"><p>x</p>');
		const policy = doc.indexOf(PLUGIN_FRAME_CSP);
		expect(policy).toBeGreaterThan(0);
		expect(policy).toBeLessThan(doc.indexOf("default-src *"));
		expect(PLUGIN_FRAME_CSP).toContain("connect-src 'none'");
		expect(PLUGIN_FRAME_CSP).toContain("default-src 'none'");
		expect(PLUGIN_FRAME_CSP).toContain("form-action 'none'");
		expect(PLUGIN_FRAME_CSP).not.toContain('"');
		// Scripts only: no same origin, top navigation, popups, forms or modals.
		expect(PLUGIN_FRAME_SANDBOX).toBe("allow-scripts");
	});

	it("is its own file, carrying the same policy, that writes a page only from its parent in an opaque origin", () => {
		expect(PLUGIN_FRAME_URL).toBe("/plugin-frame.html");
		const file = readFileSync(new URL(`../renderer/public${PLUGIN_FRAME_URL}`, import.meta.url), "utf8");
		expect(file).toContain(`content="${PLUGIN_FRAME_CSP}"`);
		expect(file).toContain(`if (window.origin !== "null" || window.parent === window) return;`);
		expect(file).toContain("event.source !== window.parent");
		expect(file).toContain(`data.type !== "page"`);
	});

	it("takes only the protocol's messages, edited text up to the cap", () => {
		const base = { tag: PLUGIN_FRAME_TAG, v: 1 };
		expect(parsePluginFrameMessage({ ...base, type: "ready" })).toEqual({ ...base, type: "ready" });
		expect(parsePluginFrameMessage({ ...base, type: "edit", text: "abc" })).toEqual({
			...base,
			type: "edit",
			text: "abc",
		});
		for (const refused of [
			null,
			"ready",
			[],
			{ type: "ready" },
			{ ...base, v: 2, type: "ready" },
			{ ...base, type: "edit", text: 7 },
			{ ...base, type: "edit", text: "x".repeat(PLUGIN_FRAME_TEXT_MAX + 1) },
			{ ...base, type: "invoke", channel: "fs:mutate" },
			{ ...base, type: "navigate", url: "javascript:alert(1)" },
		]) {
			expect(parsePluginFrameMessage(refused)).toBeNull();
		}
	});
});
