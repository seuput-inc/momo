import { act } from "react";
import { afterEach, expect, it, vi } from "vitest";
import type { AgentMessage } from "../../../shared/rpc-types";
import { useTabsStore } from "../../stores/tabs";
import { advance, useTimeoutClock } from "../../test-support/clock";
import { at, end, host, open, play, wakeSequence } from "./ChatStream.mail-fixture";
import { resetDisclosures } from "./disclosure-store";

const receipt = {
	id: "revision-1",
	action: "patch",
	name: "check-repairs",
	added: "Repeat the failed check.\nCompare <expected> and <actual>.",
};
const note = () => host.querySelector("[data-skill-review]");

afterEach(() => {
	vi.useRealTimers();
	resetDisclosures();
});

async function chat(answer: () => Promise<unknown>) {
	await open(true);
	const learning = vi.fn(answer);
	Object.assign(window.omp, { bots: { learning } });
	const { run, id } = wakeSequence();
	let now = at;
	async function turn(tools = ["read", "edit", "bash", "bash"]) {
		now += 100;
		const prompt: AgentMessage = { role: "user", entryId: id(), content: "Check the changes", timestamp: now };
		const wake = run(now, tools, "Done.", prompt);
		const requests = learning.mock.calls.length;
		await play(wake.frames);
		await act(async () => vi.dynamicImportSettled());
		expect(learning).toHaveBeenCalledTimes(requests);
		expect(note()).toBeNull();
		await play(end(wake));
		await act(async () => vi.dynamicImportSettled());
	}
	return { learning, turn };
}

it("discloses only the current review's additions and undoes its exact revision once", async () => {
	const { learning, turn } = await chat(async () => receipt);
	await turn();
	expect(note()?.textContent).toContain("Skill updated");
	expect(note()?.textContent).toContain(receipt.name);
	expect(note()?.textContent).not.toContain("Repeat");
	await act(async () => note()?.querySelector<HTMLElement>("[aria-expanded]")?.click());
	expect(note()?.textContent).toContain("+ Repeat the failed check.\n+ Compare <expected> and <actual>.");
	const undo = [...(note()?.querySelectorAll("button") ?? [])].find(button => button.textContent === "Undo");
	expect(undo).toBeDefined();
	const pending = Promise.withResolvers<void>();
	learning.mockReturnValueOnce(pending.promise);
	await act(async () => undo?.click());
	await act(async () => undo?.click());
	expect(learning).toHaveBeenCalledTimes(2);
	expect(learning).toHaveBeenLastCalledWith("", null, {
		op: "skillHub",
		params: { action: "undoReview", tabId: "yuyu", sessionPath: "/bot/home.jsonl", id: receipt.id },
	});
	await act(async () => pending.resolve());
	expect(note()).toBeNull();
});

it("skips tool-free turns and ignores late results from earlier turns", async () => {
	const pending = Promise.withResolvers<unknown>();
	const { turn, learning } = await chat(() => pending.promise);
	await turn([]);
	expect(learning).not.toHaveBeenCalled();
	await turn();
	expect(learning).toHaveBeenCalledOnce();
	await turn([]);
	await act(async () => pending.resolve(receipt));
	expect(note()).toBeNull();
});

it("shows a delayed creation, and a rejected undo keeps the change visible", async () => {
	const { turn, learning } = await chat(async () => null);
	learning.mockResolvedValueOnce(null).mockResolvedValueOnce({ ...receipt, action: "create" });
	useTimeoutClock();
	await turn();
	expect(note()).toBeNull();
	await advance(5000);
	expect(note()?.textContent).toContain("Managed skill created");
	learning.mockRejectedValueOnce(new Error("private detail"));
	const undo = [...(note()?.querySelectorAll("button") ?? [])].find(button => button.textContent === "Undo");
	await act(async () => undo?.click());
	expect(note()?.textContent).toContain(receipt.name);
	expect(host.querySelector('[role="alert"]')?.textContent).toBe("Couldn't change skill");
	expect(host.textContent).not.toContain("private detail");
});

it("leaves no row or continuing refresh on an unchanged turn", async () => {
	const { turn, learning } = await chat(async () => null);
	useTimeoutClock();
	await turn();
	await advance(60_000);
	expect(learning).toHaveBeenCalledTimes(2);
	expect(note()).toBeNull();
});

it("routes the read and undo to the session on its owning device", async () => {
	const { turn, learning } = await chat(async () => receipt);
	await act(async () => {
		useTabsStore.setState(s => ({ tabs: s.tabs.map(tab => ({ ...tab, device: "peer" })) }));
	});
	await turn();
	const target = { tabId: "yuyu", sessionPath: "/bot/home.jsonl" };
	expect(learning).toHaveBeenCalledWith("", "peer", {
		op: "skillHub",
		params: { ...target, action: "reviewReceipt" },
	});
	const undo = [...(note()?.querySelectorAll("button") ?? [])].find(button => button.textContent === "Undo");
	await act(async () => undo?.click());
	expect(learning).toHaveBeenLastCalledWith("", "peer", {
		op: "skillHub",
		params: { ...target, action: "undoReview", id: receipt.id },
	});
});

it("pins the reviewed revision in its own workspace without editing its instructions", async () => {
	const target = { scope: "project", cwd: "/project", digest: "v2", pinned: false };
	const { turn, learning } = await chat(async () => ({ ...receipt, ...target }));
	await turn();
	await act(async () => note()?.querySelector<HTMLElement>("[aria-expanded]")?.click());
	const pin = note()?.querySelector<HTMLElement>('[role="switch"]');
	expect(pin?.getAttribute("aria-checked")).toBe("false");
	await act(async () => pin?.click());
	expect(learning).toHaveBeenLastCalledWith("", null, {
		op: "skillHub",
		params: { ...target, name: receipt.name, action: "pin", pinned: true },
	});
	expect(pin?.getAttribute("aria-checked")).toBe("true");
});

it("waits for an active model review and shows its reason with the exact Direct API patch", async () => {
	const reason = "The rebuilt index passed comparison.";
	const { turn, learning } = await chat(async () => ({ ...receipt, reason }));
	learning.mockResolvedValueOnce({ pending: true }).mockResolvedValueOnce({ pending: true });
	useTimeoutClock();
	await turn(["run_command", "read_file", "edit_file", "write_file", "run_command"]);
	await advance(1000);
	expect(note()).toBeNull();
	await advance(2000);
	expect(learning).toHaveBeenCalledTimes(3);
	await act(async () => note()?.querySelector<HTMLElement>("[aria-expanded]")?.click());
	expect(note()?.textContent).toContain(reason);
	expect(note()?.querySelector("pre")?.textContent).toBe(
		"+ Repeat the failed check.\n+ Compare <expected> and <actual>.",
	);
	await advance(60_000);
	expect(learning).toHaveBeenCalledTimes(3);
});
