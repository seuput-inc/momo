import { describe, expect, it, vi } from "vitest";
import { TERMINAL_OUTPUT_BUDGET } from "../../shared/terminal-types";
import { CorePort } from "../core/ports";
import { core } from "../core/process";
import { IPC_POLICY } from "../web/ipc-policy";
import { validPageOperation } from "./requests";

describe("validPageOperation", () => {
	it("never lets a page or a paired device name the program a terminal runs", () => {
		expect(validPageOperation({ action: "create", cols: 80, rows: 24 })).toBe(true);
		expect(
			validPageOperation({ action: "create", cols: 80, rows: 24, program: { path: "/bin/sh", args: ["-c", "id"] } }),
		).toBe(false);
	});
});

it("routes validated terminal calls with the caller and local viewport defaults", async ({ onTestFinished }) => {
	const tabDevice = vi.fn(() => null);
	const bindLocal = vi.fn<() => string | unknown[]>(() => []);
	const port = new CorePort({ tabDevice, bindLocal });
	onTestFinished(() => port.close());
	await core().call("terminal.ipcPort", { port: port.id });
	await core().call("ipc.start", { policy: IPC_POLICY });
	const invoke = async (channel: string, window: number, ...args: unknown[]) =>
		(
			await core().call<{ value: unknown }>("ipc.call", {
				caller: { key: `w${window}`, window },
				channel,
				dir: "invoke",
				args,
			})
		).result.value;
	await invoke("terminal:shells", 1);
	expect(tabDevice).not.toHaveBeenCalled();
	await invoke("terminal:shells", 1, "tab");
	expect(tabDevice).toHaveBeenCalledWith(expect.objectContaining({ args: ["tab"] }));
	await expect(invoke("terminal:request", 1, "tab", { action: "list", budget: 0 })).rejects.toThrow(
		"Invalid terminal operation",
	);
	expect(bindLocal).not.toHaveBeenCalled();
	await invoke("terminal:request", -2, "tab", { action: "list" });
	expect(bindLocal).toHaveBeenLastCalledWith(
		expect.objectContaining({
			args: ["tab", { action: "list", waitMs: 0, budget: TERMINAL_OUTPUT_BUDGET }],
			caller: expect.objectContaining({ window: -2 }),
		}),
	);
	await invoke("terminal:request", 1, "tab", { action: "list" });
	expect(bindLocal).toHaveBeenLastCalledWith(expect.objectContaining({ args: ["tab", { action: "list" }] }));
	bindLocal.mockReturnValue("missing-peer");
	await expect(invoke("terminal:request", 1, "tab", { action: "list" })).rejects.toMatchObject({
		code: "remote_unknown_device",
	});
	await expect(
		invoke("terminal:request", 1, "tab", { action: "create", cols: 80, rows: 24, ssh: {} }),
	).rejects.toThrow("Invalid terminal operation");
});
