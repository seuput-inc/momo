import { describe, expect, it, vi } from "vitest";
import { CoreError } from "../core/process";
import { pluginUiHandlers } from "./plugin-ui";
import type { LocalCommandContext } from "./types";

const plugins = [
	{ id: "demo", version: "1.0.0", root: "/plugins/demo", gui: { editors: [] } },
	{ id: "other", version: "2.0.0", root: "/plugins/other", gui: null },
];

function rig(installed: string[] | null = ["demo", "other"]) {
	const call = vi.fn(async (method: string, _params: object): Promise<unknown> => {
		if (method === "ext.pluginUi.surface") return { kind: "editor", content: "<p/>" };
		return { contributions: [{ plugin: "demo", id: "csvx", state: "pending" }], pruned: [] };
	});
	const request = vi.fn(async () => ({ plugins, installed }));
	const { handlers } = pluginUiHandlers({ userData: () => "/user-data", call: call as never });
	const ctx = { bridge: { request, connected: true } } as unknown as LocalCommandContext;
	const run = (command: Record<string, unknown>) => {
		const handler = handlers[command.type as string];
		if (!handler) throw new Error(`no handler ${String(command.type)}`);
		return handler(command as never, ctx);
	};
	return { call, request, run };
}

describe("plugin UI commands", () => {
	it("lists what the tab's plugins declare against the core's consent, naming what is installed", async () => {
		const { call, request, run } = rig();
		expect(await run({ type: "get_plugin_ui" })).toEqual({
			contributions: [{ plugin: "demo", id: "csvx", state: "pending" }],
		});
		expect(request).toHaveBeenCalledWith("get_gui_contributions");
		expect(call).toHaveBeenCalledWith("ext.pluginUi.resolve", {
			userData: "/user-data",
			plugins,
			installed: ["demo", "other"],
		});
	});

	it("forgets nothing when the bridge could not list what is installed", async () => {
		const { call, run } = rig(null);
		await run({ type: "get_plugin_ui" });
		expect(call.mock.calls[0]?.[1]).not.toHaveProperty("installed");
	});

	it("records a decision on the declaration read now, with the wildcard acknowledgement only when given", async () => {
		const { call, request, run } = rig();
		await run({ type: "plugin_ui_consent", plugin: "demo", contribution: "csvx", decision: "approve" });
		expect(request).toHaveBeenCalledWith("get_gui_contributions");
		expect(call).toHaveBeenCalledWith("ext.pluginUi.decide", {
			userData: "/user-data",
			plugins,
			plugin: "demo",
			contribution: "csvx",
			decision: "approve",
			acknowledgeWildcard: false,
		});
		await run({
			type: "plugin_ui_consent",
			plugin: "demo",
			contribution: "csvx",
			decision: "approve",
			acknowledgeWildcard: "yes",
		});
		expect(call.mock.calls.at(-1)?.[1]).toMatchObject({ acknowledgeWildcard: false });
	});

	it("refuses a malformed decision before reading anything", async () => {
		const { call, request, run } = rig();
		for (const command of [
			{ type: "plugin_ui_consent", plugin: "demo", contribution: "csvx", decision: "grant" },
			{ type: "plugin_ui_consent", plugin: "", contribution: "csvx", decision: "approve" },
			{ type: "plugin_ui_consent", plugin: "demo", contribution: 7, decision: "approve" },
			{ type: "read_plugin_ui_surface", plugin: "demo" },
		]) {
			await expect(run(command)).rejects.toMatchObject({ code: "invalid_params" });
		}
		expect(request).not.toHaveBeenCalled();
		expect(call).not.toHaveBeenCalled();
	});

	it("reads a surface through the core with only that plugin's declaration, keeping the core's refusal code", async () => {
		const { call, run } = rig();
		expect(await run({ type: "read_plugin_ui_surface", plugin: "demo", contribution: "csvx" })).toEqual({
			kind: "editor",
			content: "<p/>",
		});
		expect(call).toHaveBeenCalledWith("ext.pluginUi.surface", {
			userData: "/user-data",
			plugins: [plugins[0]],
			plugin: "demo",
			contribution: "csvx",
		});
		call.mockRejectedValueOnce(new CoreError("not_approved", "demo/csvx is not approved"));
		await expect(run({ type: "read_plugin_ui_surface", plugin: "demo", contribution: "csvx" })).rejects.toMatchObject(
			{ code: "not_approved" },
		);
	});
});
