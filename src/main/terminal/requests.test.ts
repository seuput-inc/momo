import { describe, expect, it } from "vitest";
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

it("serves terminal calls in the core with no port in main", async () => {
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
	// A tab's shells are the core's to answer: a tab its pool does not know is this computer's (B3-37).
	expect(await invoke("terminal:shells", 1)).toEqual(expect.any(Array));
	expect(await invoke("terminal:shells", 1, "tab")).toEqual(expect.any(Array));
	await expect(invoke("terminal:request", 1, "tab", { action: "list", budget: 0 })).rejects.toThrow(
		"Invalid terminal operation",
	);
	await expect(invoke("terminal:request", 1, "tab", { action: "list" })).rejects.toThrow("Terminal tab not found");
	await expect(
		invoke("terminal:request", 1, "tab", {
			action: "create",
			cols: 80,
			rows: 24,
			program: { path: "/bin/sh", args: [] },
		}),
	).rejects.toThrow("Invalid terminal operation");
	expect((await core().call<string[]>("terminal.localOwners")).result).not.toContain("1:tab");
});
