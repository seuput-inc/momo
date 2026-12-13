import { describe, expect, it, vi } from "vitest";
import { methods, WORKER_CONTRACT } from "../../resources/gui-bridge/agent-control";
import { install } from "../../resources/gui-bridge/agent-control-install";
import { AUTOPILOT_STATE_ENTRY } from "../../resources/gui-bridge/modes/autopilot-contracts";
import { botWriteRefusal } from "../../resources/gui-bridge/modes/bot-write-guard";
import { botSection } from "../../resources/gui-bridge/modes/bots-core";
import { type JournalEntry, withTurnSections } from "../../resources/gui-bridge/prompt-sections";

vi.mock("../../resources/gui-bridge/omp/pi-coding-agent/config/registry", () => ({
	lookup: (name: string) => name === "tools.approvalMode" && { get: (settings: { mode: string }) => settings.mode },
}));

type Env = Parameters<NonNullable<(typeof methods)[string]>>[1];

function chat(branch: JournalEntry[]) {
	const sessionManager = {
		getBranch: () => branch,
		appendCustomEntry: (customType: string, data: unknown) => branch.push({ customType, data }),
	};
	const settings = { mode: "yolo" };
	const session = { settings, sessionManager };
	const pi = { MAIN_AGENT_ID: "main", AgentRegistry: { global: () => ({ get: () => ({ session }) }) } };
	install({ on: vi.fn(), pi } as unknown as Parameters<typeof install>[0]);
	return {
		settings,
		mark: (fields: object) =>
			methods["agent_control.worker"]?.({ from: "bot", ...fields }, { session: () => session } as unknown as Env),
		prompt: (kind = "main") => withTurnSections([], { agent: { kind }, sessionManager }).join("\n"),
	};
}

describe("worker system maintenance", () => {
	it("requires an explicit plain open and the worker's current Full Access mode, including after restart", async () => {
		const branch: JournalEntry[] = [];
		const worker = chat(branch);
		expect(worker.prompt()).toContain("Uninstall named apps");
		await worker.mark({ worktree: false });
		expect(worker.prompt()).toContain("worktree: false");
		expect(worker.prompt()).not.toContain("Work only in this session's folder");
		expect(worker.prompt()).toContain("Never read or change another checkout");
		expect(worker.prompt("task")).toBe("");
		const restored = chat(structuredClone(branch));
		for (const text of ["momo_session_read", "msiexec", "Remove-Item", "rm -rf", "user-writable", "Access Denied"])
			expect(restored.prompt()).toContain(text);
		for (const mode of ["write", "always-ask", "always-ask-cached"]) {
			restored.settings.mode = mode;
			expect(restored.prompt()).toContain(WORKER_CONTRACT);
			expect(restored.prompt()).not.toContain("msiexec");
		}
	});

	it("never treats Autopilot's approval override as an owner grant", async () => {
		const worker = chat([{ type: "custom", customType: AUTOPILOT_STATE_ENTRY, data: { state: "running" } }]);
		await worker.mark({ worktree: false });
		expect(worker.prompt()).toContain(WORKER_CONTRACT);
		expect(worker.prompt()).not.toContain("msiexec");
	});

	it("keeps legacy, implicit and worktree opens confined even on duplicate setup", async () => {
		for (const fields of [{}, { worktree: true }, { worktree: "false" }]) {
			const worker = chat([]);
			await worker.mark(fields);
			await worker.mark({ worktree: false });
			expect(worker.prompt()).toContain("Work only in this session's folder");
			expect(worker.prompt()).not.toContain("msiexec");
		}
	});

	it("keeps the bot coordinator guard and directs system work outside the bot folder", async () => {
		const instructions = botSection({ id: "ada", name: "Ada", folder: "/bots/ada", firstRun: false }, null);
		expect(instructions).toContain("worktree: false and an existing working folder outside bot folders");
		const refusal = await botWriteRefusal(
			"/bots/ada",
			{ toolName: "bash", input: { command: "rm -rf ~/orca" } },
			undefined,
		);
		expect(refusal).toContain("worktree: false");
	});
});
