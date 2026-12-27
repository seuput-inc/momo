/**
 * Contract tests for composer submission policy (lib/composer-submit):
 * typed slash commands always route through the prompt RPC (the server
 * parses them even mid-stream; steer/followUp would inject the text as a
 * user steer), session-replacing commands (/new, /clear) are blocked while
 * a turn runs instead of silently killing it, and local-only resolutions
 * (agentInvoked:false, no agent events) trigger a rehydrate so the
 * transcript/context bar reflect the mutation.
 */

import { afterEach, beforeAll, describe, expect, it, type Mock, vi } from "vitest";
import type { AvailableCommand, RpcResponse } from "../../shared/rpc-types";
import { useSessionStore } from "../stores/session";
import { useTabsStore } from "../stores/tabs";
import { useToastStore } from "../stores/toast";
import { useUiStore } from "../stores/ui";
import { routeCommands } from "../test-support/route-commands";
import { loadCommandMenu } from "./command-menu";
import { withGuiCommands } from "./command-registry";
import { compactRequest, planComposerSubmit, settleComposerResponse } from "./composer-submit";
import { translate } from "./i18n";

// The composer loads the registry before it sends a `/` message (use-composer-submit.ts).
beforeAll(() => loadCommandMenu());

function success(data: unknown): RpcResponse {
	return { type: "response", command: "test", success: true, data };
}

interface MockOmp {
	rpc: {
		prompt: Mock<(message: string, images?: unknown[], streamingBehavior?: string) => Promise<RpcResponse>>;
		compact: Mock<() => Promise<RpcResponse>>;
		steer: Mock<(message: string, images?: unknown[]) => Promise<RpcResponse>>;
		followUp: Mock<(message: string, images?: unknown[]) => Promise<RpcResponse>>;
		guidedGoal: Mock<(initial?: string) => Promise<RpcResponse>>;
		mcpReauth: Mock<(name: string) => Promise<RpcResponse>>;
		mcpReload: Mock<() => Promise<RpcResponse>>;
		mcpAction: Mock<(name: string, action: string) => Promise<RpcResponse>>;
		setAgentsPaused: Mock<(enabled: boolean) => Promise<RpcResponse>>;
		tan: Mock<(work: string) => Promise<RpcResponse>>;
		omfg: Mock<(complaint: string) => Promise<RpcResponse>>;
		getState: Mock<() => Promise<RpcResponse>>;
		getTranscriptPage: Mock<() => Promise<RpcResponse>>;
		getSubagents: Mock<() => Promise<RpcResponse>>;
		setSubagentSubscription: Mock<(level: string) => Promise<RpcResponse>>;
		getLastLink: Mock<() => Promise<RpcResponse>>;
	};
	app: { quit: Mock<() => void> };
	sessions: { consumePendingOpen: Mock<() => Promise<unknown>> };
	system: { openExternal: Mock<(url: string) => Promise<void>> };
	terminal: { request: Mock<(tabId: string, operation: { action: string; data?: string }) => Promise<unknown>> };
}

function installMockOmp(): MockOmp {
	const omp: MockOmp = {
		rpc: routeCommands({
			prompt: vi.fn(async () => success({})),
			compact: vi.fn(async () => ({ ...success({}), command: "compact" })),
			steer: vi.fn(async () => success({})),
			followUp: vi.fn(async () => success({})),
			guidedGoal: vi.fn(async () => success({ started: true })),
			setAgentsPaused: vi.fn(async enabled => success({ paused: enabled, pausedAt: enabled ? 123 : undefined })),
			tan: vi.fn(async () => success({ jobId: "job-1" })),
			omfg: vi.fn(async () => success({ state: "saved", savedPath: "/tmp/rule.md" })),
			mcpReauth: vi.fn(async () => success({ ok: true })),
			mcpReload: vi.fn(async () => success({ servers: [] })),
			mcpAction: vi.fn(async () => success({})),
			getState: vi.fn(async () =>
				success({
					sessionId: "s1",
					sessionName: null,
					sessionFile: null,
					cwd: "/tmp",
					isStreaming: false,
					isCompacting: false,
					contextUsage: null,
					messageCount: 0,
					queuedMessageCount: 0,
					todoPhases: [],
				}),
			),
			getTranscriptPage: vi.fn(async () => success({ messages: [], totalMessages: 0 })),
			getSubagents: vi.fn(async () => success({ subagents: [] })),
			setSubagentSubscription: vi.fn(async () => success({})),
			getLastLink: vi.fn(async () => success({ href: "https://example.com/report" })),
		}),
		sessions: { consumePendingOpen: vi.fn(async () => null) },
		app: { quit: vi.fn() },
		system: { openExternal: vi.fn(async () => {}) },
		terminal: {
			request: vi.fn(async (_tabId, operation) =>
				operation.action === "write" ? [] : [{ id: "term-1", exited: false }],
			),
		},
	};
	(globalThis as Record<string, unknown>).window = { omp, confirm: vi.fn(() => true), close: vi.fn() };
	return omp;
}

afterEach(() => {
	vi.restoreAllMocks();
	delete (globalThis as Record<string, unknown>).window;
	useToastStore.setState({ toasts: [] });
	useUiStore.setState({
		destination: "session",
		copySelectorOpen: false,
		btwRequest: null,
		shareSessionOpen: false,
		liveOpen: false,
	});
	useSessionStore.setState({ agentsPaused: false, agentsPausedAt: null });
});

const guiOnly = (name: string): AvailableCommand => ({
	name,
	description: name,
	source: "builtin",
	textModeExecutable: false,
});
describe("planComposerSubmit", () => {
	it("blocks typed bot session commands even when absent from completion, leaving worker commands available", () => {
		const omp = installMockOmp();
		useTabsStore.setState({
			activeTabId: "worker",
			tabs: [
				{ id: "home", botChatId: "maple", cwd: "/bot", status: "ready", kind: "agent", unreadDone: false },
				{ id: "worker", openedBy: "home", cwd: "/repo", status: "ready", kind: "agent", unreadDone: false },
			],
		});
		try {
			const plan = (message: string, tabId = "home") =>
				planComposerSubmit({ tabId, message, images: [], isStreaming: false, commands: [guiOnly("settings")] });
			for (const message of ["/new", "/BRANCH id", "/fork:1", "/handoff", "/import path"]) {
				expect(plan(message).kind).toBe("blocked");
			}
			expect(useToastStore.getState().toasts.at(-1)?.message).toBe(translate("bots.homeOnly"));
			expect(omp.rpc.prompt).not.toHaveBeenCalled();
			expect(plan("/clear").kind).toBe("clear");
			expect(plan("/new/project is a path")).toMatchObject({ kind: "send", isCommand: false });
			expect(plan("explain /new")).toMatchObject({ kind: "send", isCommand: false });
			expect(plan("/new", "worker")).toMatchObject({ kind: "send", isCommand: true });
		} finally {
			useTabsStore.setState({ tabs: [], activeTabId: null });
		}
	});

	it("typed share still requires a desktop preview when Core can upload directly or discovery is pending", () => {
		const omp = installMockOmp();
		for (const commands of [[{ ...guiOnly("share"), textModeExecutable: true }], []]) {
			useUiStore.setState({ shareSessionOpen: false });
			const submit = planComposerSubmit({ message: "/share", images: [], isStreaming: false, commands });
			expect(submit.kind).toBe("handled");
			expect(useUiStore.getState().shareSessionOpen).toBe(true);
		}
		expect(omp.rpc.prompt).not.toHaveBeenCalled();
	});

	it("text-capable voice and side-question commands open their explicit start surfaces", () => {
		const omp = installMockOmp();
		planComposerSubmit({
			message: "/live",
			images: [],
			isStreaming: false,
			commands: [{ ...guiOnly("live"), textModeExecutable: true }],
		});
		expect(useUiStore.getState().liveOpen).toBe(true);
		planComposerSubmit({
			message: "/btw local question",
			images: [],
			isStreaming: false,
			commands: [{ ...guiOnly("btw"), textModeExecutable: true }],
		});
		expect(useUiStore.getState().btwRequest).toBe("local question");
		expect(omp.rpc.prompt).not.toHaveBeenCalled();
	});

	it("routes typed /compact through its long-running RPC instead of the 8s prompt path", async () => {
		const omp = installMockOmp();
		const submit = planComposerSubmit({ message: "/compact", images: [], isStreaming: false, commands: [] });
		expect(submit.kind).toBe("send");
		if (submit.kind !== "send") return;
		expect(omp.rpc.prompt).not.toHaveBeenCalled();
		await submit.request();
		expect(omp.rpc.compact).toHaveBeenCalledOnce();
		expect(omp.rpc.prompt).not.toHaveBeenCalled();
	});

	it("routes /compact through its dedicated RPC even while streaming — never steer/followUp", async () => {
		const omp = installMockOmp();
		const submit = planComposerSubmit({ message: "/compact", images: [], isStreaming: true, commands: [] });
		expect(submit.kind).toBe("send");
		if (submit.kind !== "send") return;
		await submit.request();
		expect(omp.rpc.compact).toHaveBeenCalledOnce();
		expect(omp.rpc.prompt).not.toHaveBeenCalled();
		expect(omp.rpc.steer).not.toHaveBeenCalled();
		expect(omp.rpc.followUp).not.toHaveBeenCalled();
	});

	const compactCommand = {
		name: "compact",
		description: "Manually compact the session context",
		subcommands: [{ name: "soft" }, { name: "remote" }, { name: "snapcompact" }, { name: "handoff" }],
	};

	it("keeps attachment text out of local commands and stock compaction arguments", async () => {
		const omp = installMockOmp();
		const plan = (message: string, commands: AvailableCommand[] = [], isStreaming = false) =>
			planComposerSubmit({ message, promptMessage: `${message}\n@report.pdf`, images: [], commands, isStreaming });
		expect(plan("/clear").kind).toBe("clear");
		expect(plan("/clear", [], true).kind).toBe("blocked");
		expect(plan("/new", [], true).kind).toBe("blocked");
		expect(plan("/btw question").kind).toBe("handled");
		expect(useUiStore.getState().btwRequest).toBe("question");
		expect(plan("/mcp enable foo").kind).toBe("handled");
		expect(omp.rpc.mcpAction).toHaveBeenCalledExactlyOnceWith("foo", "enable");
		for (const message of ["/compact", "/compact keep decisions", "/compact soft"]) {
			const submit = plan(message, [compactCommand]);
			if (submit.kind !== "send") throw new Error("expected send");
			expect(submit.usesFiles).toBe(false);
			await submit.request();
		}
		expect(omp.rpc.compact).toHaveBeenNthCalledWith(1, undefined);
		expect(omp.rpc.compact).toHaveBeenNthCalledWith(2, "keep decisions");
		expect(omp.rpc.prompt).toHaveBeenCalledExactlyOnceWith("/compact soft", []);
	});

	it.each(["/new", "/clear extra", "/mcp resources"])("keeps files out of stock command %s", async message => {
		const omp = installMockOmp();
		const promptMessage = `${message}\n@report.pdf`;
		const submit = planComposerSubmit({ message, promptMessage, images: [], isStreaming: false, commands: [] });
		if (submit.kind !== "send") throw new Error("expected send");
		expect(submit.usesFiles).toBe(false);
		await submit.request();
		expect(omp.rpc.prompt).toHaveBeenCalledExactlyOnceWith(message, []);
	});

	it.each(["/plan", "/review changes"])("keeps files in the model prompt for %s", async message => {
		const omp = installMockOmp();
		const promptMessage = `${message}\n@report.pdf`;
		const submit = planComposerSubmit({ message, promptMessage, images: [], isStreaming: false, commands: [] });
		if (submit.kind !== "send") throw new Error("expected send");
		expect(submit.usesFiles).toBe(true);
		await submit.request();
		expect(omp.rpc.prompt).toHaveBeenCalledExactlyOnceWith(promptMessage, []);
	});

	it("sends /compact <focus> through the compact RPC with the focus as its instructions", async () => {
		const omp = installMockOmp();
		const submit = planComposerSubmit({
			message: "/compact keep the API decisions",
			images: [],
			isStreaming: false,
			commands: [compactCommand],
		});
		if (submit.kind !== "send") throw new Error("expected send");
		await submit.request();
		expect(omp.rpc.compact).toHaveBeenCalledWith("keep the API decisions");
		expect(omp.rpc.prompt).not.toHaveBeenCalled();
	});

	it("leaves /compact <mode> … to stock's slash command, and focus text alone while stock's commands are unknown", () => {
		expect(compactRequest("/compact snapcompact", [compactCommand])).toBeUndefined();
		expect(compactRequest("/compact Soft keep the tests", [compactCommand])).toBeUndefined();
		expect(compactRequest("/compact keep the tests", [])).toBeUndefined();
		expect(compactRequest("/compact", [])).toEqual({});
		expect(compactRequest("/compactor x", [compactCommand])).toBeUndefined();
		// The other backends have no modes, and list no commands.
		expect(compactRequest("/compact soft wording only", [], true)).toEqual({ instructions: "soft wording only" });
	});

	it("says nothing was compacted instead of failing, and keeps no draft", async () => {
		const omp = installMockOmp();
		omp.rpc.compact.mockResolvedValueOnce({
			type: "response",
			command: "compact",
			success: false,
			error: "Nothing to compact (session too small)",
		});
		const submit = planComposerSubmit({ message: "/compact", images: [], isStreaming: false, commands: [] });
		if (submit.kind !== "send") throw new Error("expected send");
		const response = await submit.request();
		expect(response.success).toBe(true);
		expect(useToastStore.getState().toasts.map(({ variant, message }) => ({ variant, message }))).toEqual([
			{ variant: "info", message: "Nothing to compact" },
		]);
	});

	it("steers a running turn with plain text, never the follow-up lane", async () => {
		const omp = installMockOmp();
		const submit = planComposerSubmit({ message: "hello", images: [], isStreaming: true, commands: [] });
		if (submit.kind !== "send") throw new Error("expected send");
		await submit.request();
		expect(omp.rpc.steer).toHaveBeenCalledWith("hello", []);
		expect(omp.rpc.prompt).not.toHaveBeenCalled();
		expect(omp.rpc.followUp).not.toHaveBeenCalled();
	});

	it("R16 B6: sends text that starts with an absolute path as plain text, not as a slash command", async () => {
		const omp = installMockOmp();
		const message = "/Users/example/project is my folder. What codename did I give you?";
		const running = planComposerSubmit({ message, images: [], isStreaming: true, commands: [] });
		if (running.kind !== "send") throw new Error("expected send");
		await running.request();
		expect(omp.rpc.steer).toHaveBeenCalledWith(message, []);
		const idle = planComposerSubmit({ message, images: [], isStreaming: false, commands: [] });
		if (idle.kind !== "send") throw new Error("expected send");
		await idle.request();
		expect(omp.rpc.prompt).toHaveBeenLastCalledWith(message, [], "steer");
	});

	it("R16 B6: sends a single-segment path no command names as plain text, and a real command as typed", async () => {
		const omp = installMockOmp();
		const commands = withGuiCommands([
			{ name: "model", aliases: ["models"], description: "Model", source: "builtin" },
			{ name: "tmpl", description: "Template", source: "custom" },
			{ name: "skill:review", description: "Review", source: "skill" },
		]);
		const message = "/tmp is my temporary directory. What codename did I give you?";
		const running = planComposerSubmit({ message, images: [], isStreaming: true, commands });
		if (running.kind !== "send") throw new Error("expected send");
		await running.request();
		expect(omp.rpc.steer).toHaveBeenCalledWith(message, []);
		for (const command of ["/models", "/tmpl draft", "/skill:review the diff"]) {
			const typed = planComposerSubmit({ message: command, images: [], isStreaming: true, commands });
			if (typed.kind !== "send") throw new Error("expected send");
			await typed.request();
			expect(omp.rpc.prompt).toHaveBeenLastCalledWith(command, []);
		}
		expect(omp.rpc.steer).toHaveBeenCalledTimes(1);
	});

	describe("when the host decides (a shared tab, or a page on a phone)", () => {
		it("sends a plain message as one prompt that steers a run, whatever this window thinks is running", async () => {
			const omp = installMockOmp();
			for (const isStreaming of [true, false]) {
				const submit = planComposerSubmit({
					message: "hello",
					images: [],
					isStreaming,
					commands: [],
					hostDecides: true,
				});
				if (submit.kind !== "send") throw new Error("expected send");
				await submit.request();
			}
			expect(omp.rpc.prompt).toHaveBeenNthCalledWith(1, "hello", [], "steer");
			expect(omp.rpc.prompt).toHaveBeenNthCalledWith(2, "hello", [], "steer");
			expect(omp.rpc.steer).not.toHaveBeenCalled();
			expect(omp.rpc.followUp).not.toHaveBeenCalled();
		});

		it("preserves image-only instructions when the host decides", async () => {
			const omp = installMockOmp();
			const images = [{ type: "image" as const, data: "AQ==", mimeType: "image/png" }];
			const submit = planComposerSubmit({ message: "", images, isStreaming: true, commands: [], hostDecides: true });
			if (submit.kind !== "send") throw new Error("expected send");
			await submit.request();
			expect(omp.rpc.prompt).toHaveBeenCalledWith("", images, "steer");
			expect(omp.rpc.followUp).not.toHaveBeenCalled();
		});

		it("leaves a slash command on its own path", async () => {
			const omp = installMockOmp();
			const submit = planComposerSubmit({
				message: "/compact",
				images: [],
				isStreaming: true,
				commands: [],
				hostDecides: true,
			});
			if (submit.kind !== "send") throw new Error("expected send");
			await submit.request();
			expect(omp.rpc.compact).toHaveBeenCalledOnce();
			expect(omp.rpc.prompt).not.toHaveBeenCalled();
		});
	});

	it("routes exact /clear to the native clear path when idle — never to the model", () => {
		const omp = installMockOmp();
		const submit = planComposerSubmit({ message: "/clear", images: [], isStreaming: false, commands: [] });
		expect(submit.kind).toBe("clear");
		expect(omp.rpc.prompt).not.toHaveBeenCalled();
	});

	it("still routes /clear with args through prompt (no native interception)", async () => {
		const omp = installMockOmp();
		const submit = planComposerSubmit({ message: "/clear extra", images: [], isStreaming: false, commands: [] });
		expect(submit.kind).toBe("send");
		if (submit.kind !== "send") return;
		await submit.request();
		expect(omp.rpc.prompt).toHaveBeenCalledWith("/clear extra", []);
	});

	it.each(["/new", "/clear", "/new extra args"])(
		"blocks %s while a turn is running instead of silently killing it",
		async message => {
			const omp = installMockOmp();
			const submit = planComposerSubmit({ message, images: [], isStreaming: true, commands: [] });
			expect(submit.kind).toBe("blocked");
			expect(omp.rpc.prompt).not.toHaveBeenCalled();
			expect(omp.rpc.steer).not.toHaveBeenCalled();
			expect(useToastStore.getState().toasts.some(toast => toast.variant === "warning")).toBe(true);
		},
	);

	it("allows /new when idle", () => {
		installMockOmp();
		const submit = planComposerSubmit({ message: "/new", images: [], isStreaming: false, commands: [] });
		expect(submit.kind).toBe("send");
		expect(useToastStore.getState().toasts).toHaveLength(0);
	});
});

describe("planComposerSubmit GUI-only routing", () => {
	it("routes typed TUI-only commands through a matching native GUI affordance", () => {
		const omp = installMockOmp();
		const submit = planComposerSubmit({
			message: "/settings",
			images: [],
			isStreaming: false,
			commands: [guiOnly("settings")],
		});
		expect(submit.kind).toBe("handled");
		expect(useUiStore.getState().destination).toBe("settings");
		expect(omp.rpc.prompt).not.toHaveBeenCalled();
	});

	it("maps typed /exit to a real app quit, not closing the focused window", () => {
		const omp = installMockOmp();
		const close = vi.fn();
		((globalThis as Record<string, unknown>).window as Record<string, unknown>).close = close;
		const submit = planComposerSubmit({
			message: "/exit",
			images: [],
			isStreaming: false,
			commands: [guiOnly("exit")],
		});

		// window.close() leaves every other window and its running agents alive
		// while reporting the app as quit; the guard-owned quit is the only one
		// that tears the session down (and confirms first).
		expect(submit.kind).toBe("handled");
		expect(omp.app.quit).toHaveBeenCalledTimes(1);
		expect(close).not.toHaveBeenCalled();
		expect(omp.rpc.prompt).not.toHaveBeenCalled();
	});

	it("passes typed /guided-goal arguments to the native guided interview RPC", () => {
		const omp = installMockOmp();
		const submit = planComposerSubmit({
			message: "/guided-goal ship reliable sync",
			images: [],
			isStreaming: false,
			commands: [guiOnly("guided-goal")],
		});

		expect(submit.kind).toBe("handled");
		expect(omp.rpc.guidedGoal).toHaveBeenCalledWith("ship reliable sync");
		expect(omp.rpc.prompt).not.toHaveBeenCalled();
	});

	it("toggles the process-wide pause gate from typed /pause", async () => {
		const omp = installMockOmp();
		const submit = planComposerSubmit({
			message: "/pause",
			images: [],
			isStreaming: false,
			commands: [guiOnly("pause")],
		});
		await Promise.resolve();
		await Promise.resolve();

		expect(submit.kind).toBe("handled");
		expect(omp.rpc.setAgentsPaused).toHaveBeenCalledWith(true);
		expect(useSessionStore.getState().agentsPaused).toBe(true);
		expect(omp.rpc.prompt).not.toHaveBeenCalled();
	});

	it("leaves /plan to the agent: Plan mode is no command of the composer's", () => {
		installMockOmp();
		const submit = planComposerSubmit({
			message: "/plan",
			images: [],
			isStreaming: false,
			commands: withGuiCommands([{ name: "compact", source: "builtin", description: "compact" }]),
		});
		expect(submit.kind).toBe("send");
	});

	it("describes a stock command that omp advertises with its own name as the description", () => {
		installMockOmp();
		const merged = withGuiCommands([
			{ name: "jobs", source: "builtin", description: "jobs" },
			{ name: "compact", source: "builtin", description: "Compact the conversation" },
		]);

		expect(merged.find(command => command.name === "jobs")?.description).not.toBe("jobs");
		expect(merged.find(command => command.name === "compact")?.description).toBe("Compact the conversation");
	});

	it("describes a command through its native alias and hides a description that only repeats the name", () => {
		installMockOmp();
		const merged = withGuiCommands([
			{ name: "models", source: "builtin", description: "models" },
			{ name: "mystery", source: "builtin", description: "/Mystery" },
		]);

		expect(merged.find(command => command.name === "models")?.description).toBe(translate("cmd.model.desc"));
		expect(merged.find(command => command.name === "mystery")?.description).toBe("");
		for (const command of merged) expect(command.description.trim().toLowerCase()).not.toBe(command.name);
	});

	it("still sends an unknown slash command to the agent", () => {
		installMockOmp();
		const submit = planComposerSubmit({
			message: "/definitely-not-a-command hi",
			images: [],
			isStreaming: false,
			commands: withGuiCommands([{ name: "compact", source: "builtin", description: "compact" }]),
		});
		expect(submit.kind).toBe("send");
	});

	it("opens the native copy selector for typed /copy", () => {
		const omp = installMockOmp();
		const submit = planComposerSubmit({
			message: "/copy",
			images: [],
			isStreaming: false,
			commands: [guiOnly("copy")],
		});

		expect(submit.kind).toBe("handled");
		expect(useUiStore.getState().copySelectorOpen).toBe(true);
		expect(omp.rpc.prompt).not.toHaveBeenCalled();
	});

	it("opens the native ephemeral side-question flow for typed /btw", () => {
		const omp = installMockOmp();
		const submit = planComposerSubmit({
			message: "/btw why did this fail?",
			images: [],
			isStreaming: false,
			commands: [guiOnly("btw")],
		});

		expect(submit.kind).toBe("handled");
		expect(useUiStore.getState().btwRequest).toBe("why did this fail?");
		expect(omp.rpc.prompt).not.toHaveBeenCalled();
	});

	it.each(["/tan investigate the flaky test", "/tan:investigate the flaky test"])(
		"dispatches %s through the background-agent RPC",
		async message => {
			const omp = installMockOmp();
			const submit = planComposerSubmit({ message, images: [], isStreaming: false, commands: [guiOnly("tan")] });
			await Promise.resolve();
			await Promise.resolve();

			expect(submit.kind).toBe("handled");
			expect(omp.rpc.tan).toHaveBeenCalledWith("investigate the flaky test");
			expect(omp.rpc.prompt).not.toHaveBeenCalled();
		},
	);

	it("runs typed /omfg through the RPC-hosted confirmation workflow", async () => {
		const omp = installMockOmp();
		const submit = planComposerSubmit({
			message: "/omfg stop repeating stale advice",
			images: [],
			isStreaming: false,
			commands: [guiOnly("omfg")],
		});
		await Promise.resolve();
		await Promise.resolve();

		expect(submit.kind).toBe("handled");
		expect(omp.rpc.omfg).toHaveBeenCalledWith("stop repeating stale advice");
		expect(omp.rpc.prompt).not.toHaveBeenCalled();
	});

	it("routes typed /drop to the GUI delete, which refuses while the focused tab runs a turn", async () => {
		const omp = installMockOmp();
		useTabsStore.setState({
			tabs: [
				{ id: "t1", cwd: "/a", status: "running", kind: "agent", unreadDone: false, sessionPath: "/s/a.jsonl" },
			],
			activeTabId: "t1",
		});
		try {
			const submit = planComposerSubmit({
				message: "/drop",
				images: [],
				isStreaming: false,
				commands: [guiOnly("drop")],
			});
			await Promise.resolve();

			expect(submit.kind).toBe("handled");
			// Closing a running tab would kill its turn: nothing is asked, closed or deleted.
			expect(window.confirm).not.toHaveBeenCalled();
			expect(useToastStore.getState().toasts.at(-1)?.message).toBe(translate("sidebar.menu.taskRunning"));
			expect(omp.rpc.prompt).not.toHaveBeenCalled();
		} finally {
			useTabsStore.setState({ tabs: [], activeTabId: null });
		}
	});

	it("blocks an advertised non-text command until it has a native GUI affordance", () => {
		const omp = installMockOmp();
		const submit = planComposerSubmit({
			message: "/future-native",
			images: [],
			isStreaming: false,
			commands: [guiOnly("future-native")],
		});
		expect(submit.kind).toBe("blocked");
		expect(omp.rpc.prompt).not.toHaveBeenCalled();
		expect(useToastStore.getState().toasts.some(toast => toast.variant === "warning")).toBe(true);
	});

	it.each([
		["/collab start", "terminal app"],
		["/join https://relay.example/s/abc", "terminal app"],
		["/leave", "terminal app"],
		["/record", "terminal"],
	])("keeps %s away from the model and says where it runs", (message, hint) => {
		const omp = installMockOmp();
		// Stock lists none of them: they only have a TUI handler.
		const submit = planComposerSubmit({ message, images: [], isStreaming: false, commands: withGuiCommands([]) });
		expect(submit.kind).toBe("blocked");
		expect(omp.rpc.prompt).not.toHaveBeenCalled();
		const warning = useToastStore.getState().toasts.find(toast => toast.variant === "warning");
		expect(warning?.message).toContain(hint);
	});

	it("runs /cleanse as stock's omp cleanse in the tab's terminal, request and flags as typed", async () => {
		const omp = installMockOmp();
		useTabsStore.setState({
			activeTabId: "t1",
			tabs: [{ id: "t1", cwd: "/repo", status: "ready", kind: "agent", unreadDone: false }],
		});
		const submit = planComposerSubmit({
			message: '/cleanse "ts errors" -n 4',
			images: [],
			isStreaming: false,
			commands: withGuiCommands([]),
		});
		expect(submit.kind).toBe("handled");
		await vi.waitFor(() =>
			expect(omp.terminal.request).toHaveBeenCalledWith("t1", {
				action: "write",
				id: "term-1",
				data: 'omp cleanse "ts errors" -n 4\r',
			}),
		);
		expect(omp.rpc.prompt).not.toHaveBeenCalled();
		expect(useUiStore.getState().panelTab).toBe("terminal");
		useTabsStore.getState().reset();
	});

	it("opens the conversation's newest link for typed /open, like stock's TUI command", async () => {
		const omp = installMockOmp();
		const submit = planComposerSubmit({
			message: "/open",
			images: [],
			isStreaming: false,
			commands: withGuiCommands([]),
		});
		expect(submit.kind).toBe("handled");
		await vi.waitFor(() => expect(omp.system.openExternal).toHaveBeenCalledWith("https://example.com/report"));
		expect(omp.rpc.prompt).not.toHaveBeenCalled();
		expect(useToastStore.getState().toasts.at(-1)?.message).toContain("https://example.com/report");
	});

	it("says there is no link for /open when the conversation has none, and rejects other arguments", async () => {
		const omp = installMockOmp();
		omp.rpc.getLastLink.mockResolvedValueOnce(success({ href: null }));
		planComposerSubmit({ message: "/open", images: [], isStreaming: false, commands: withGuiCommands([]) });
		await vi.waitFor(() => expect(useToastStore.getState().toasts).toHaveLength(1));
		expect(useToastStore.getState().toasts[0]?.message).toBe("No link to open.");
		planComposerSubmit({ message: "/open docs", images: [], isStreaming: false, commands: withGuiCommands([]) });
		await vi.waitFor(() => expect(useToastStore.getState().toasts).toHaveLength(2));
		expect(omp.system.openExternal).not.toHaveBeenCalled();
		expect(omp.rpc.getLastLink).toHaveBeenCalledTimes(1);
		expect(omp.rpc.prompt).not.toHaveBeenCalled();
	});
});

describe("planComposerSubmit typed /mcp", () => {
	const submitTyped = (message: string) =>
		planComposerSubmit({ message, images: [], isStreaming: false, commands: [] });
	const toastMessages = () => useToastStore.getState().toasts.map(toast => toast.message);

	it("signs in through the bridge for /mcp reauth <name> instead of sending prompt text", async () => {
		const omp = installMockOmp();
		expect(submitTyped("/mcp reauth foo").kind).toBe("handled");
		expect(omp.rpc.mcpReauth).toHaveBeenCalledExactlyOnceWith("foo");
		await vi.waitFor(() => expect(toastMessages()).toContain(translate("mcp.reauth.ok", { name: "foo" })));
		expect(omp.rpc.prompt).not.toHaveBeenCalled();
	});

	it("says a sign-in the person closed was cancelled, and one already running was busy", async () => {
		const omp = installMockOmp();
		omp.rpc.mcpReauth.mockResolvedValueOnce(success({ ok: false, error: "cancelled" }));
		submitTyped("/mcp reauth foo");
		await vi.waitFor(() => expect(toastMessages()).toContain(translate("mcp.reauth.cancelled")));
		omp.rpc.mcpReauth.mockResolvedValueOnce({
			type: "response",
			command: "mcp_reauth",
			success: false,
			error: "busy",
			code: "oauth_busy",
		});
		submitTyped("/mcp reauth bar");
		await vi.waitFor(() => expect(toastMessages()).toContain(translate("mcp.reauth.busy")));
		expect(omp.rpc.prompt).not.toHaveBeenCalled();
	});

	it("opens the MCP tab for a bare /mcp reauth", () => {
		const omp = installMockOmp();
		expect(submitTyped("/mcp reauth").kind).toBe("handled");
		expect(useUiStore.getState().destination).toBe("settings");
		expect(useUiStore.getState().settingsTab).toBe("tools:mcp");
		expect(omp.rpc.mcpReauth).not.toHaveBeenCalled();
		expect(omp.rpc.prompt).not.toHaveBeenCalled();
	});

	it("reloads every MCP server through the bridge for /mcp reload", async () => {
		const omp = installMockOmp();
		expect(submitTyped("/mcp reload").kind).toBe("handled");
		expect(omp.rpc.mcpReload).toHaveBeenCalledOnce();
		await vi.waitFor(() => expect(toastMessages()).toContain(translate("mcpAction.reload")));
		expect(omp.rpc.prompt).not.toHaveBeenCalled();
	});

	it("runs the other GUI verbs with their arguments", () => {
		const omp = installMockOmp();
		expect(submitTyped("/mcp enable foo").kind).toBe("handled");
		expect(omp.rpc.mcpAction).toHaveBeenCalledExactlyOnceWith("foo", "enable");
		expect(submitTyped("/mcp add").kind).toBe("handled");
		expect(useUiStore.getState().settingsTab).toBe("tools:mcp");
		expect(omp.rpc.prompt).not.toHaveBeenCalled();
	});

	it("keeps MCP management in Momo even before command discovery", () => {
		const omp = installMockOmp();
		for (const message of ["/mcp list", "/mcp unauth foo", "/mcp", "/mcp install foo"]) {
			expect(submitTyped(message).kind).toBe("handled");
		}
		expect(omp.rpc.mcpAction).toHaveBeenCalledExactlyOnceWith("foo", "unauth");
		expect(omp.rpc.prompt).not.toHaveBeenCalled();
	});
});

describe("settleComposerResponse", () => {
	it("rehydrates on agentInvoked:false (local-only slash command)", async () => {
		const omp = installMockOmp();
		await settleComposerResponse(success({ agentInvoked: false }));
		expect(omp.rpc.getState).toHaveBeenCalled();
		expect(omp.rpc.getTranscriptPage).toHaveBeenCalled();
	});

	it("rehydrates after dedicated compaction completes", async () => {
		const omp = installMockOmp();
		await settleComposerResponse({ ...success({}), command: "compact" });
		expect(omp.rpc.getState).toHaveBeenCalled();
		expect(omp.rpc.getTranscriptPage).toHaveBeenCalled();
	});

	it("does not rehydrate when the agent was invoked (events stream normally)", async () => {
		const omp = installMockOmp();
		await settleComposerResponse(success({ agentInvoked: true }));
		expect(omp.rpc.getState).not.toHaveBeenCalled();
	});

	it("does not rehydrate on failure responses or missing data", async () => {
		const omp = installMockOmp();
		await settleComposerResponse({ type: "response", command: "prompt", success: false, error: "boom" });
		await settleComposerResponse(success({}));
		expect(omp.rpc.getState).not.toHaveBeenCalled();
	});
});
