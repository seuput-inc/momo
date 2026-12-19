/**
 * Wiring tests for the one-shot action nativization: /prewalk (toggle),
 * /fresh, /shake elide|images|thinking, /reload-plugins, /queue (composer prefill) and
 * /force (dialog picker) must drive their RPC/native affordance — never
 * inject "/cmd" prompt text — and surface the result as a toast or dialog.
 * Exercises buildCommandMenu directly with a mocked window.omp.rpc.
 */
import { afterEach, beforeEach, describe, expect, it, type Mock, vi } from "vitest";
import type { RpcCommand } from "../../shared/rpc-types";
import { useMessagesStore } from "../stores/messages";
import { useSessionStore } from "../stores/session";
import { useToastStore } from "../stores/toast";
import { useUiStore } from "../stores/ui";
import { commandAffordance, commandContext, ok } from "../test-support/command-context";
import { buildCommandMenu, type CommandRegistryContext, createCommandContext } from "./command-registry";
import { translate } from "./i18n";
import { createTabRpc } from "./tab-rpc";

const lastToast = () => useToastStore.getState().toasts.at(-1);

let rpc: Record<string, Mock>;
let confirmMock: Mock;
let dispatchMock: Mock;
let sidecarRestart: Mock;
let hydrateSession: Mock;
let ctx: CommandRegistryContext;

beforeEach(() => {
	rpc = {
		setPrewalk: vi.fn(async () => ok({ enabled: true })),
		fresh: vi.fn(async () => ok({})),
		shakeContext: vi.fn(async () => ok({ removed: "Shook 2 tool results (~1200 tokens freed)." })),
		reloadPlugins: vi.fn(async () => ok({ plugins: 3, skills: 5, commands: 42 })),
	};
	confirmMock = vi.fn(() => true);
	dispatchMock = vi.fn();
	sidecarRestart = vi.fn(async () => {});
	(globalThis as Record<string, unknown>).window = {
		omp: { rpc, sidecar: { restart: sidecarRestart } },
		confirm: confirmMock,
		dispatchEvent: dispatchMock,
	};
	hydrateSession = vi.fn(async () => {});
	ctx = commandContext(() => ok());
	ctx.hydrateSession = hydrateSession;
	ctx.rpc.setPrewalk = rpc.setPrewalk;
	useToastStore.setState({ toasts: [] });
	useSessionStore.setState({ isStreaming: false, isCompacting: false, prewalkArmed: false });
	useUiStore.setState({ forceToolOpen: false, projectPickerIntent: null });
});

afterEach(() => {
	delete (globalThis as Record<string, unknown>).window;
});

const wired = (name: string) => commandAffordance(ctx, name);

describe("one-shot action wiring", () => {
	it.each([false, true])("routes resend through the tab's model selection guard (streaming=%s)", async streaming => {
		rpc.prompt = vi.fn(async () => ok());
		rpc.abortAndPrompt = rpc.prompt;
		const command = vi.fn(async (_command: RpcCommand) => ok());
		const context = createCommandContext(ctx, { t: translate, rpc: createTabRpc(command), hydrateSession });
		useSessionStore.setState({ isStreaming: streaming });
		useMessagesStore.getState().appendMessage({ role: "user", content: "again", timestamp: 1 });
		try {
			await context.retryLastTurn();
			expect(rpc.prompt).not.toHaveBeenCalled();
			expect(command).toHaveBeenCalledOnce();
			expect(command.mock.calls[0][0]).toMatchObject({
				type: streaming ? "abort_and_prompt" : "prompt",
				message: "again",
			});
		} finally {
			useMessagesStore.getState().reset();
		}
	});

	it("opens the compare row under Orchestration", () => {
		const openSettings = vi.fn();
		ctx = { ...ctx, openSettings };
		const affordance = wired("model-compare");
		if (affordance.kind !== "window") throw new Error("expected window");
		affordance.open();
		expect(openSettings).toHaveBeenCalledWith("orchestration:compare");
	});

	it("prewalk toggle arms via set_prewalk and mirrors the server state into the store", async () => {
		const affordance = wired("prewalk");
		if (affordance.kind !== "toggle") throw new Error("expected toggle");
		expect(affordance.get()).toBe(false);
		await affordance.set(true);
		expect(rpc.setPrewalk).toHaveBeenCalledWith(true);
		expect(useSessionStore.getState().prewalkArmed).toBe(true);
	});

	it("shake elide confirms, calls shake_context, and toasts the removed summary", async () => {
		const affordance = wired("shake elide");
		if (affordance.kind !== "action") throw new Error("expected action");
		await affordance.run();
		expect(confirmMock).toHaveBeenCalled();
		expect(rpc.shakeContext).toHaveBeenCalledWith("elide");
		expect(lastToast()?.variant).toBe("success");
		expect(lastToast()?.message).toContain("Shook 2 tool results");
	});

	it("shake images does nothing when the confirm is declined", async () => {
		confirmMock.mockReturnValueOnce(false);
		const affordance = wired("shake images");
		if (affordance.kind !== "action") throw new Error("expected action");
		await affordance.run();
		expect(rpc.shakeContext).not.toHaveBeenCalled();
	});

	it("shake thinking uses the structured context RPC", async () => {
		const affordance = wired("shake thinking");
		if (affordance.kind !== "action") throw new Error("expected action");
		await affordance.run();
		expect(rpc.shakeContext).toHaveBeenCalledWith("thinking");
		expect(lastToast()?.variant).toBe("success");
	});

	it("fresh calls the fresh RPC and toasts success", async () => {
		const affordance = wired("fresh");
		if (affordance.kind !== "action") throw new Error("expected action");
		await affordance.run();
		expect(rpc.fresh).toHaveBeenCalled();
		expect(lastToast()?.variant).toBe("success");
	});

	it("fresh is blocked while streaming with the busy warning, no RPC", async () => {
		useSessionStore.setState({ isStreaming: true });
		const affordance = wired("fresh");
		if (affordance.kind !== "action") throw new Error("expected action");
		await affordance.run();
		expect(rpc.fresh).not.toHaveBeenCalled();
		expect(lastToast()?.variant).toBe("warning");
	});

	it("fresh surfaces the server busy refusal as a warning toast", async () => {
		rpc.fresh.mockResolvedValueOnce({
			type: "response",
			command: "fresh",
			success: false,
			error: "Session is busy (streaming or foreground execution in flight)",
		});
		const affordance = wired("fresh");
		if (affordance.kind !== "action") throw new Error("expected action");
		await affordance.run();
		expect(lastToast()?.variant).toBe("warning");
	});

	it("reload-plugins toasts the counts and rehydrates the inventory", async () => {
		const affordance = wired("reload-plugins");
		if (affordance.kind !== "action") throw new Error("expected action");
		await affordance.run();
		expect(rpc.reloadPlugins).toHaveBeenCalled();
		expect(lastToast()?.variant).toBe("success");
		expect(lastToast()?.message).toContain("3");
		expect(lastToast()?.message).toContain("5");
		expect(lastToast()?.message).toContain("42");
		expect(hydrateSession).toHaveBeenCalled();
	});

	it("reload-plugins failure toasts the error and skips the rehydrate", async () => {
		rpc.reloadPlugins.mockResolvedValueOnce({
			type: "response",
			command: "reload_plugins",
			success: false,
			error: "boom",
		});
		const affordance = wired("reload-plugins");
		if (affordance.kind !== "action") throw new Error("expected action");
		await affordance.run();
		expect(lastToast()?.variant).toBe("error");
		expect(hydrateSession).not.toHaveBeenCalled();
	});

	it("queue dispatches the composer prefill with the yield-queue shorthand", async () => {
		const affordance = wired("queue");
		if (affordance.kind !== "action") throw new Error("expected action");
		await affordance.run();
		expect(dispatchMock).toHaveBeenCalledTimes(1);
		const event = dispatchMock.mock.calls[0]?.[0] as CustomEvent<{ text?: string }>;
		expect(event.type).toBe("omp:fill-composer");
		expect(event.detail.text).toBe("-> ");
	});

	it("force opens the ForceToolDialog via the ui store", () => {
		const affordance = wired("force");
		if (affordance.kind !== "picker") throw new Error("expected picker");
		affordance.open();
		expect(useUiStore.getState().forceToolOpen).toBe(true);
	});
	it("switch-project opens the searchable recent-projects picker, not the folder dialog", () => {
		const affordance = wired("switch-project");
		expect(affordance.kind).toBe("picker");
		if (affordance.kind === "picker") affordance.open();
		expect(useUiStore.getState().projectPickerIntent).toBe("switch");
	});

	it("restart forwards the active session origin to the sidecar", async () => {
		useSessionStore.setState({ sessionFile: "/tmp/session.json" });
		const affordance = wired("restart");
		if (affordance.kind !== "action") throw new Error("expected action");
		await affordance.run();
		expect(sidecarRestart).toHaveBeenCalledWith({ tabId: undefined, sessionPath: "/tmp/session.json" });
	});

	it("restart is blocked while a turn is running", async () => {
		useSessionStore.setState({ isStreaming: true });
		const affordance = wired("restart");
		if (affordance.kind !== "action") throw new Error("expected action");
		await affordance.run();
		expect(sidecarRestart).not.toHaveBeenCalled();
		expect(lastToast()?.variant).toBe("warning");
	});
});

describe("composer rows in the palette", () => {
	const menu = () => buildCommandMenu(ctx);
	const row = (name: string) => menu().find(item => item.name === name);

	it("History, Expand and Attach ask the focused composer through one window event, with their chords", async () => {
		for (const [name, chord] of [
			["history", "⌃R"],
			["expand", "⌃G"],
			["attach", undefined],
		] as const) {
			dispatchMock.mockClear();
			const item = row(name);
			expect(item?.shortcut, name).toBe(chord);
			if (item?.affordance.kind !== "action") throw new Error(`${name}: expected action`);
			await item.affordance.run();
			const event = dispatchMock.mock.calls[0]?.[0] as CustomEvent<{ action: string }>;
			expect(event.type).toBe("omp:composer-action");
			expect(event.detail.action).toBe(name);
		}
	});

	it("Stop shows Esc and Run settings opens separately from the goal", () => {
		expect(row("stop")?.shortcut).toBe("Esc");
		expect(row("stop")?.affordance.kind).toBe("action");
		const opened: unknown[] = [];
		const withModes = buildCommandMenu({
			...ctx,
			openRunSettings: () => void opened.push("run"),
			openModes: () => void opened.push("goal"),
		});
		const run = withModes.find(item => item.name === "run");
		if (run?.affordance.kind !== "window") throw new Error("expected window");
		run.affordance.open();
		expect(opened).toEqual(["run"]);
		const modes = withModes.find(item => item.name === "modes");
		if (modes?.affordance.kind !== "window") throw new Error("expected window");
		modes.affordance.open();
		expect(opened).toEqual(["run", "goal"]);
	});
});
