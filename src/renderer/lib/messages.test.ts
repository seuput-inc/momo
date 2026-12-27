import { afterEach, describe, expect, it, vi } from "vitest";
import type { RpcAbortAndRestoreQueueResult, RpcForkFromResult, RpcSessionTreeNode } from "../../shared/rpc-types";
import { draftKeys, loadDraft } from "../components/layout/composer/draft-persistence";
import { type ComposerStore, DOUBLE_ESC_MS, useComposerStore } from "../stores/composer";
import { useMessagesStore } from "../stores/messages";
import { useSessionStore } from "../stores/session";
import { replacedSessionResponse, sessionRuntimeStore } from "../stores/session-runtime-context";
import { useTabsStore } from "../stores/tabs";
import { useToastStore } from "../stores/toast";
import { translate } from "./i18n";
import {
	abortActiveTurn,
	branchSessionFromEntry,
	forkSessionFromEntryInNewTab,
	forkSessionFromMessageInNewTab,
	restoreQueuedMessages,
	resumeRestoredQueue,
	runManualMaintenance,
	splitReaction,
	stopFromEscape,
} from "./messages";

interface FillComposerDetail {
	text?: string;
	images?: unknown[];
	prepend?: boolean;
	tabId?: string;
}

interface SessionTreeResponse {
	success: true;
	data: { tree: RpcSessionTreeNode[]; activeLeafId: string | null };
}

function installWindow(messages: Array<{ text: string }>) {
	const deliveryOrder: string[] = [];
	let fillDetail: FillComposerDetail | undefined;
	const rpc = {
		abortAndRestoreQueue: vi.fn(
			async (): Promise<{ success: true; data: RpcAbortAndRestoreQueueResult }> => ({
				success: true,
				data: { steering: [], followUp: [] },
			}),
		),
		abortRetry: vi.fn(async () => ({ success: true as const })),
		abortMaintenance: vi.fn(async () => ({ success: true as const, data: { aborted: true } })),
		dequeue: vi.fn(async () => ({ success: true as const, data: { messages } })),
		steer: vi.fn(async (text: string) => {
			deliveryOrder.push(`steer:${text}`);
			return { success: true as const };
		}),
		followUp: vi.fn(async (text: string) => {
			deliveryOrder.push(`followUp:${text}`);
			return { success: true as const };
		}),
		branch: vi.fn(),
		forkFrom: vi.fn(async () => ({
			success: true as const,
			data: { sessionPath: "/sessions/branch.jsonl", sessionId: "branch-session" },
		})),
		getSessionTree: vi.fn(
			async (): Promise<SessionTreeResponse> => ({
				success: true,
				data: { tree: [], activeLeafId: null },
			}),
		),
	};
	(globalThis as Record<string, unknown>).window = {
		omp: { rpc },
		dispatchEvent: (event: CustomEvent<FillComposerDetail>) => {
			fillDetail = event.detail;
			return true;
		},
	};
	return { rpc, deliveryOrder, fillDetail: () => fillDetail };
}

function memoryStorage(): Storage {
	const values = new Map<string, string>();
	return {
		get length() {
			return values.size;
		},
		clear: () => values.clear(),
		getItem: key => values.get(key) ?? null,
		key: index => [...values.keys()][index] ?? null,
		removeItem: key => void values.delete(key),
		setItem: (key, value) => void values.set(key, value),
	};
}

afterEach(() => {
	delete (globalThis as Record<string, unknown>).window;
	delete (globalThis as Record<string, unknown>).localStorage;
	useMessagesStore.getState().reset();
	useSessionStore.getState().reset();
	useComposerStore.getState().reset();
	useToastStore.setState({ toasts: [] });
	useTabsStore.getState().reset();
	useSessionStore.setState({ switchPending: null });
	vi.restoreAllMocks();
});

describe("splitReaction", () => {
	it("keeps a complete emoji grapheme together and removes its following whitespace", () => {
		expect(splitReaction("👨‍👩‍👧‍👦 \n\nDone")).toEqual({ emoji: "👨‍👩‍👧‍👦", body: "\nDone" });
		expect(splitReaction("1. First")).toEqual({ body: "1. First" });
	});
});

describe("forkSessionFromEntryInNewTab", () => {
	it("stops stale branch and fork actions in bot Home before either RPC", async () => {
		const { rpc } = installWindow([]);
		useTabsStore.setState({
			activeTabId: "home",
			tabs: [{ id: "home", cwd: "/bot", botChatId: "maple", status: "ready", kind: "agent", unreadDone: false }],
		});
		await expect(branchSessionFromEntry("user-entry")).rejects.toThrow(translate("bots.homeOnly"));
		await expect(forkSessionFromEntryInNewTab("assistant-entry")).rejects.toThrow(translate("bots.homeOnly"));
		expect(rpc.branch).not.toHaveBeenCalled();
		expect(rpc.forkFrom).not.toHaveBeenCalled();
	});

	it("copies the tree path and opens the independent session in the source tab kind", async () => {
		const harness = installWindow([]);
		useSessionStore.setState({ cwd: "/project" });
		useTabsStore.setState({
			activeTabId: "source-tab",
			tabs: [
				{
					id: "source-tab",
					cwd: "/project",
					status: "ready",
					kind: "chat",
					unreadDone: false,
				},
			],
		});
		const openTab = vi.spyOn(useTabsStore.getState(), "openTab").mockResolvedValue("branch-tab");

		expect(await forkSessionFromEntryInNewTab("assistant-entry")).toBe("opened");
		expect(harness.rpc.forkFrom).toHaveBeenCalledWith("assistant-entry");
		expect(openTab).toHaveBeenCalledWith({
			cwd: "/project",
			sessionPath: "/sessions/branch.jsonl",
			kind: "chat",
		});
	});

	it("resolves a legacy transcript message by content when its tree timestamp differs", async () => {
		const harness = installWindow([]);
		useTabsStore.setState({
			activeTabId: "source-tab",
			tabs: [{ id: "source-tab", cwd: "/project", status: "ready", kind: "agent", unreadDone: false }],
		});
		const timestamp = "2026-08-21T06:38:00.000Z";
		harness.rpc.getSessionTree.mockResolvedValue({
			success: true as const,
			data: {
				activeLeafId: "assistant-entry",
				tree: [
					{
						entryId: "assistant-entry",
						parentId: "user-entry",
						role: "assistant",
						textPreview: "legacy answer",
						timestamp: Date.parse(timestamp) + 1_000,
						onActiveBranch: true,
						isLeaf: true,
					},
				],
			},
		});
		vi.spyOn(useTabsStore.getState(), "openTab").mockResolvedValue("branch-tab");

		await forkSessionFromMessageInNewTab({
			role: "assistant",
			content: [{ type: "text", text: "legacy answer" }],
			timestamp,
		});

		expect(harness.rpc.getSessionTree).toHaveBeenCalledTimes(1);
		expect(harness.rpc.forkFrom).toHaveBeenCalledWith("assistant-entry");
	});

	it("resolves repeated legacy messages by their transcript occurrence", async () => {
		const harness = installWindow([]);
		useTabsStore.setState({
			activeTabId: "source-tab",
			tabs: [{ id: "source-tab", cwd: "/project", status: "ready", kind: "agent", unreadDone: false }],
		});
		const first = { role: "user" as const, content: "continue", timestamp: 1 };
		const second = { role: "user" as const, content: "continue", timestamp: 2 };
		useMessagesStore.setState({ messages: [first, second] });
		harness.rpc.getSessionTree.mockResolvedValue({
			success: true as const,
			data: {
				activeLeafId: "second-entry",
				tree: [
					{
						entryId: "first-entry",
						parentId: null,
						role: "user",
						textPreview: "continue",
						timestamp: 10,
						onActiveBranch: true,
						isLeaf: false,
					},
					{
						entryId: "second-entry",
						parentId: "first-entry",
						role: "user",
						textPreview: "continue",
						timestamp: 20,
						onActiveBranch: true,
						isLeaf: true,
					},
				],
			},
		});
		vi.spyOn(useTabsStore.getState(), "openTab").mockResolvedValue("branch-tab");

		await forkSessionFromMessageInNewTab(second);

		expect(harness.rpc.forkFrom).toHaveBeenCalledWith("second-entry");
	});

	it("does not send fork_from after the source tab changes", async () => {
		const harness = installWindow([]);
		useTabsStore.setState({
			activeTabId: "source-tab",
			tabs: [
				{ id: "source-tab", cwd: "/source", status: "ready", kind: "agent", unreadDone: false },
				{ id: "other-tab", cwd: "/other", status: "ready", kind: "agent", unreadDone: false },
			],
		});
		const tree = Promise.withResolvers<SessionTreeResponse>();
		harness.rpc.getSessionTree.mockReturnValue(tree.promise);
		const branch = forkSessionFromMessageInNewTab({ role: "user", content: "question", timestamp: 1 });
		useTabsStore.setState({ activeTabId: "other-tab" });
		tree.resolve({
			success: true,
			data: {
				activeLeafId: "user-entry",
				tree: [
					{
						entryId: "user-entry",
						parentId: null,
						role: "user",
						textPreview: "question",
						timestamp: 1,
						onActiveBranch: true,
						isLeaf: true,
					},
				],
			},
		});

		await expect(branch).rejects.toThrow("active session changed");
		expect(harness.rpc.forkFrom).not.toHaveBeenCalled();
	});

	it("does not steal focus when the user switches tabs while fork_from is running", async () => {
		const harness = installWindow([]);
		useTabsStore.setState({
			activeTabId: "source-tab",
			tabs: [
				{ id: "source-tab", cwd: "/source", status: "ready", kind: "agent", unreadDone: false },
				{ id: "other-tab", cwd: "/other", status: "ready", kind: "agent", unreadDone: false },
			],
		});
		const fork = Promise.withResolvers<{
			success: true;
			data: { sessionPath: string; sessionId: string };
		}>();
		harness.rpc.forkFrom.mockReturnValue(fork.promise);
		const openTab = vi.spyOn(useTabsStore.getState(), "openTab").mockResolvedValue("branch-tab");
		const branch = forkSessionFromEntryInNewTab("user-entry");
		useTabsStore.setState({ activeTabId: "other-tab" });
		fork.resolve({ success: true, data: { sessionPath: "/sessions/branch.jsonl", sessionId: "branch-session" } });

		expect(await branch).toBe("saved");
		expect(openTab).not.toHaveBeenCalled();
	});

	it("puts a branched prompt into the new tab's composer, with its pictures", async () => {
		const harness = installWindow([]);
		useTabsStore.setState({
			activeTabId: "source-tab",
			tabs: [{ id: "source-tab", cwd: "/project", status: "ready", kind: "agent", unreadDone: false }],
		});
		const image = { type: "image" as const, data: "aGk=", mimeType: "image/png" };
		harness.rpc.forkFrom.mockResolvedValue({
			success: true,
			data: {
				sessionPath: "/sessions/branch.jsonl",
				sessionId: "branch-session",
				draft: { text: "second question", images: [image] },
			},
		} as never);
		vi.spyOn(useTabsStore.getState(), "openTab").mockResolvedValue("branch-draft-tab");

		expect(await forkSessionFromEntryInNewTab("user-entry")).toBe("opened");
		const composer = sessionRuntimeStore<ComposerStore>("branch-draft-tab", "composer")?.getState();
		expect(composer?.draft).toBe("second question");
		expect(composer?.images).toEqual([{ content: image, preview: "data:image/png;base64,aGk=" }]);
	});

	it("files a branched prompt as the new session's saved draft when its tab does not open", async () => {
		const storage = memoryStorage();
		(globalThis as Record<string, unknown>).localStorage = storage;
		const harness = installWindow([]);
		useTabsStore.setState({
			activeTabId: "source-tab",
			tabs: [
				{ id: "source-tab", cwd: "/source", status: "ready", kind: "agent", unreadDone: false },
				{ id: "other-tab", cwd: "/other", status: "ready", kind: "agent", unreadDone: false },
			],
		});
		const fork = Promise.withResolvers<{ success: true; data: RpcForkFromResult }>();
		harness.rpc.forkFrom.mockReturnValue(fork.promise as never);
		const branch = forkSessionFromEntryInNewTab("user-entry");
		useTabsStore.setState({ activeTabId: "other-tab" });
		fork.resolve({
			success: true,
			data: {
				sessionPath: "/sessions/branch.jsonl",
				sessionId: "branch-session",
				draft: { text: "second question", images: [] },
			},
		});

		expect(await branch).toBe("saved");
		const keys = draftKeys({ sessionFile: "/sessions/branch.jsonl", empty: false });
		expect(keys && loadDraft(storage, keys, 0)?.text).toBe("second question");
	});
});

describe("abortActiveTurn", () => {
	it("clears a retry immediately and cancels it before aborting the turn", async () => {
		const harness = installWindow([]);
		const retryAbort = Promise.withResolvers<{ success: true }>();
		harness.rpc.abortRetry.mockReturnValue(retryAbort.promise);
		useSessionStore.setState({
			isStreaming: true,
			awaitingModelSince: Date.now(),
			retryInfo: { attempt: 1, maxAttempts: 10, delayMs: 5_000, errorMessage: "timeout", startedAt: Date.now() },
		});

		const aborting = abortActiveTurn();

		expect(useSessionStore.getState().retryInfo).toBeNull();
		expect(useSessionStore.getState().awaitingModelSince).toBeNull();
		expect(harness.rpc.abortRetry).toHaveBeenCalledTimes(1);
		expect(harness.rpc.abortAndRestoreQueue).not.toHaveBeenCalled();

		retryAbort.resolve({ success: true });
		await aborting;

		expect(harness.rpc.abortAndRestoreQueue).toHaveBeenCalledTimes(1);
		expect(harness.rpc.abortRetry.mock.invocationCallOrder[0]).toBeLessThan(
			harness.rpc.abortAndRestoreQueue.mock.invocationCallOrder[0],
		);
	});

	it("stops through abort_and_restore_queue and restores the queue into an empty draft, steers first", async () => {
		const harness = installWindow([]);
		harness.rpc.abortAndRestoreQueue.mockResolvedValue({
			success: true,
			data: { steering: [{ text: "steer one" }], followUp: [{ text: "later a" }, { text: "later b" }] },
		});

		await abortActiveTurn();

		expect(harness.rpc.abortAndRestoreQueue).toHaveBeenCalledTimes(1);
		expect(useComposerStore.getState().draft).toBe("steer one\n\nlater a\n\nlater b");
	});

	it("merges the restored queue ahead of an existing draft without losing it, as the TUI's Esc does", async () => {
		const harness = installWindow([]);
		const image = { type: "image" as const, data: "AAAA", mimeType: "image/png" };
		useComposerStore.getState().setDraft("my unsent draft");
		harness.rpc.abortAndRestoreQueue.mockResolvedValue({
			success: true,
			data: { steering: [], followUp: [{ text: "queued follow-up" }, { text: "[Image]", images: [image] }] },
		});

		await abortActiveTurn();

		expect(useComposerStore.getState().draft).toBe("queued follow-up\n\nmy unsent draft");
		expect(useComposerStore.getState().images.map(entry => entry.content)).toEqual([image]);
	});

	it("leaves the draft alone when nothing was queued and warns when stock truncated the restore", async () => {
		const harness = installWindow([]);
		useComposerStore.getState().setDraft("keep me");
		await abortActiveTurn();
		expect(useComposerStore.getState().draft).toBe("keep me");
		expect(useToastStore.getState().toasts).toEqual([]);

		harness.rpc.abortAndRestoreQueue.mockResolvedValue({
			success: true,
			data: { steering: [{ text: "first" }], followUp: [], truncated: true },
		});
		await abortActiveTurn();
		expect(useComposerStore.getState().draft).toBe("first\n\nkeep me");
		expect(useToastStore.getState().toasts.map(toast => toast.variant)).toEqual(["warning"]);
	});

	it("cancels a manual /compact through abort_maintenance, which stock's serial queue cannot hold back", async () => {
		const harness = installWindow([]);
		const compact = Promise.withResolvers<{ type: "response"; command: string; success: false; error: string }>();
		const running = runManualMaintenance("compact", () => compact.promise);
		expect(useSessionStore.getState().compactionInfo).toMatchObject({ reason: "manual", action: "compact" });
		expect(useSessionStore.getState().isCompacting).toBe(true);

		await abortActiveTurn();

		expect(harness.rpc.abortMaintenance).toHaveBeenCalledTimes(1);
		expect(harness.rpc.abortAndRestoreQueue).not.toHaveBeenCalled();
		expect(useSessionStore.getState().compactionInfo?.cancelling).toBe(true);
		compact.resolve({ type: "response", command: "compact", success: false, error: "Compaction cancelled" });
		expect((await running).cancelled).toBe(true);
		expect(useSessionStore.getState().compactionInfo).toBeNull();
		expect(useSessionStore.getState().isCompacting).toBe(false);
		expect(useSessionStore.getState().compactionRuns).toEqual([]);
	});

	it("keeps how long a manual /compact that ran to its end took, never a handoff's", async () => {
		installWindow([]);
		const done = { type: "response" as const, command: "compact", success: true as const, data: {} };
		await runManualMaintenance("handoff", async () => ({ ...done, command: "handoff" }));
		expect(useSessionStore.getState().compactionRuns).toEqual([]);
		const clock = vi.spyOn(Date, "now").mockReturnValue(5_000);
		await runManualMaintenance("compact", async () => {
			clock.mockReturnValue(43_000);
			return done;
		});
		clock.mockRestore();
		expect(useSessionStore.getState().compactionRuns).toEqual([
			{ action: "compact", startedAt: 5_000, endedAt: 43_000 },
		]);
	});

	const unanswered = {
		type: "response" as const,
		command: "compact",
		success: false as const,
		code: "rpc_delivery_unknown",
		error: "RPC timeout (1020000ms): compact",
	};

	it("leaves an unanswered compaction's row to the backend, which still says its end", async () => {
		installWindow([]);
		const result = await runManualMaintenance("compact", async () => unanswered);
		expect(result).toMatchObject({ cancelled: false, skipped: true });
		expect(useSessionStore.getState().isCompacting).toBe(true);
		const { compactionInfo, compactionRuns } = useSessionStore.getState();
		expect(compactionInfo).toMatchObject({ reason: "manual", action: "compact" });
		expect(compactionInfo?.local).toBeUndefined();
		expect(compactionRuns).toEqual([]);
	});

	it("closes the row of an unanswered compaction whose end was heard, or whose session was replaced", async () => {
		installWindow([]);
		const heard = await runManualMaintenance("compact", async () => {
			const { compactionInfo } = useSessionStore.getState();
			if (compactionInfo) useSessionStore.setState({ compactionInfo: { ...compactionInfo, ended: true } });
			return unanswered;
		});
		expect(heard.skipped).toBe(false);
		expect(useSessionStore.getState()).toMatchObject({ isCompacting: false, compactionInfo: null });

		const replaced = await runManualMaintenance("compact", async () => ({
			...replacedSessionResponse({ type: "compact" }),
			code: "rpc_delivery_unknown",
		}));
		expect(replaced.skipped).toBe(false);
		expect(useSessionStore.getState()).toMatchObject({ isCompacting: false, compactionInfo: null });
	});

	it("ends a manual handoff's row on its own when nobody stopped it", async () => {
		installWindow([]);
		const result = await runManualMaintenance("handoff", async () => ({
			type: "response" as const,
			command: "handoff",
			success: true as const,
			data: { savedPath: "/tmp/handoff.md" },
		}));
		expect(result.cancelled).toBe(false);
		expect(useSessionStore.getState().compactionInfo).toBeNull();
	});
});

describe("Stop with a queue", () => {
	const image = { type: "image" as const, data: "AAAA", mimeType: "image/png" };

	it("tells the reader, once, that the queue went ahead of their draft when no tray shows it", async () => {
		const harness = installWindow([]);
		useComposerStore.getState().setDraft("my draft");
		harness.rpc.abortAndRestoreQueue.mockResolvedValue({
			success: true,
			data: { steering: [{ text: "one" }], followUp: [{ text: "two" }] },
		});
		await abortActiveTurn();
		expect(useComposerStore.getState().draft).toBe("one\n\ntwo\n\nmy draft");
		expect(useToastStore.getState().toasts.map(toast => [toast.variant, toast.message])).toEqual([
			["info", "Stop took 2 queued messages back into the composer, above your draft"],
		]);
	});

	it("holds each queued message apart from the draft while a tray shows them, and sends nothing", async () => {
		const harness = installWindow([]);
		const composer = useComposerStore.getState();
		composer.setRestoredTrayMounted(true);
		composer.setDraft("my half-typed draft");
		harness.rpc.abortAndRestoreQueue.mockResolvedValue({
			success: true,
			data: {
				steering: [{ text: "queued one" }],
				followUp: [{ text: "queued two" }, { text: "[Image]", images: [image] }],
			},
		});

		await abortActiveTurn();

		const state = useComposerStore.getState();
		expect(state.draft).toBe("my half-typed draft");
		expect(state.images).toEqual([]);
		expect(state.restoredQueue.map(item => [item.lane, item.text, item.images.length])).toEqual([
			["steering", "queued one", 0],
			["followUp", "queued two", 0],
			["followUp", "", 1],
		]);
		// The queue stays paused: nothing was re-sent, and the reader is not toasted about a merge that did not happen.
		expect(harness.rpc.steer).not.toHaveBeenCalled();
		expect(harness.rpc.followUp).not.toHaveBeenCalled();
		expect(useToastStore.getState().toasts).toEqual([]);
		composer.setRestoredTrayMounted(false);
	});

	it("moves a held message into the field on demand, ahead of the draft, and its pictures with it", () => {
		const composer = useComposerStore.getState();
		composer.setDraft("draft");
		composer.holdRestored([
			{ lane: "steering", text: "one", images: [] },
			{
				lane: "followUp",
				text: "",
				images: [{ content: image, preview: "data:image/png;base64,AAAA" }],
			},
		]);
		const [first, second] = useComposerStore.getState().restoredQueue;
		useComposerStore.getState().restoreHeldToDraft(second.id);
		expect(useComposerStore.getState().draft).toBe("draft");
		expect(useComposerStore.getState().images.map(entry => entry.content)).toEqual([image]);
		useComposerStore.getState().restoreHeldToDraft(first.id);
		expect(useComposerStore.getState().draft).toBe("one\n\ndraft");
		expect(useComposerStore.getState().restoredQueue).toEqual([]);
	});

	it("resumes the held messages in order: the first starts the turn again, the rest queue behind it", async () => {
		const composer = useComposerStore.getState();
		composer.holdRestored([
			{ lane: "steering", text: "one", images: [] },
			{ lane: "followUp", text: "two", images: [] },
			{ lane: "followUp", text: "three", images: [] },
		]);
		const sent: string[] = [];
		const rpc = {
			prompt: vi.fn(async (text: string, _images?: unknown, behavior?: string) => {
				sent.push(`prompt:${text}:${behavior}`);
				return { type: "response" as const, command: "prompt", success: true as const };
			}),
			followUp: vi.fn(async (text: string) => {
				sent.push(`followUp:${text}`);
				return { type: "response" as const, command: "follow_up", success: true as const };
			}),
		};
		await resumeRestoredQueue(rpc);
		expect(sent).toEqual(["prompt:one:followUp", "followUp:two", "followUp:three"]);
		expect(useComposerStore.getState().restoredQueue).toEqual([]);
	});

	it("keeps the refused message and the ones after it held, and says so", async () => {
		const composer = useComposerStore.getState();
		composer.holdRestored([
			{ lane: "steering", text: "one", images: [] },
			{ lane: "followUp", text: "two", images: [] },
		]);
		const rpc = {
			prompt: vi.fn(async () => ({ type: "response" as const, command: "prompt", success: true as const })),
			followUp: vi.fn(async () => ({
				type: "response" as const,
				command: "follow_up",
				success: false as const,
				error: "busy",
			})),
		};
		await resumeRestoredQueue(rpc);
		expect(useComposerStore.getState().restoredQueue.map(item => item.text)).toEqual(["two"]);
		expect(useToastStore.getState().toasts.map(toast => toast.variant)).toEqual(["error"]);
	});

	it("sends each held message once when a second Resume (⌘↵, the tray's) comes while one runs", async () => {
		useComposerStore.getState().holdRestored([
			{ lane: "steering", text: "one", images: [] },
			{ lane: "followUp", text: "two", images: [] },
		]);
		const { promise: answered, resolve } = Promise.withResolvers<void>();
		const sent: string[] = [];
		const rpc = {
			prompt: vi.fn(async (text: string) => {
				sent.push(text);
				await answered;
				return { type: "response" as const, command: "prompt", success: true as const };
			}),
			followUp: vi.fn(async (text: string) => {
				sent.push(text);
				return { type: "response" as const, command: "follow_up", success: true as const };
			}),
		};
		const first = resumeRestoredQueue(rpc);
		await resumeRestoredQueue(rpc);
		resolve();
		await first;
		expect(sent).toEqual(["one", "two"]);
		expect(useComposerStore.getState().restoredQueue).toEqual([]);
		// Done: the next Stop's held messages resume again.
		useComposerStore.getState().holdRestored([{ lane: "steering", text: "three", images: [] }]);
		await resumeRestoredQueue(rpc);
		expect(sent).toEqual(["one", "two", "three"]);
	});
});

describe("one Stop per turn", () => {
	it("sends one command for a double click, and takes the next Stop once the turn has ended", async () => {
		const harness = installWindow([]);
		useSessionStore.setState({ isStreaming: true });

		await Promise.all([abortActiveTurn(), abortActiveTurn()]);
		await abortActiveTurn();

		expect(harness.rpc.abortAndRestoreQueue).toHaveBeenCalledTimes(1);
		expect(useComposerStore.getState().stopping).toBe(true);

		useSessionStore.setState({ isStreaming: false });
		expect(useComposerStore.getState().stopping).toBe(false);
		useSessionStore.setState({ isStreaming: true });
		await abortActiveTurn();
		expect(harness.rpc.abortAndRestoreQueue).toHaveBeenCalledTimes(2);
	});

	it("lets go at once when nothing ran, and when omp refused the Stop, and says it was refused", async () => {
		const harness = installWindow([]);
		await abortActiveTurn();
		expect(useComposerStore.getState().stopping).toBe(false);

		useSessionStore.setState({ isStreaming: true });
		harness.rpc.abortAndRestoreQueue.mockResolvedValueOnce({ success: false, error: "no" } as never);
		await abortActiveTurn();
		expect(useComposerStore.getState().stopping).toBe(false);
		expect(useToastStore.getState().toasts.map(toast => [toast.variant, toast.title])).toEqual([
			["error", translate("input.stopRefused")],
		]);
		await abortActiveTurn();
		expect(harness.rpc.abortAndRestoreQueue).toHaveBeenCalledTimes(3);
	});

	it("a Stop whose answer is lost is not read as stopped: it says so, never throws, and Stop works again", async () => {
		const harness = installWindow([]);
		useSessionStore.setState({ isStreaming: true });
		harness.rpc.abortAndRestoreQueue.mockRejectedValueOnce(new Error("link lost"));
		const response = await abortActiveTurn();
		expect(response.success).toBe(false);
		expect(useComposerStore.getState().stopping).toBe(false);
		expect(useToastStore.getState().toasts.map(toast => [toast.variant, toast.title])).toEqual([
			["warning", translate("input.stopUnconfirmed")],
		]);
		await abortActiveTurn();
		expect(harness.rpc.abortAndRestoreQueue).toHaveBeenCalledTimes(2);
	});

	it("never keeps Stop dead when the turn's end is lost, and says the turn has not ended", async () => {
		vi.useFakeTimers();
		try {
			installWindow([]);
			useSessionStore.setState({ isStreaming: true });
			await abortActiveTurn();
			expect(useComposerStore.getState().stopping).toBe(true);
			await vi.advanceTimersByTimeAsync(10_001);
			expect(useComposerStore.getState().stopping).toBe(false);
			expect(useToastStore.getState().toasts.map(toast => toast.message)).toEqual([translate("input.stopNotEnded")]);
		} finally {
			vi.useRealTimers();
		}
	});
});

describe("stopFromEscape", () => {
	it("stops a running turn at once when the field is empty", async () => {
		const harness = installWindow([]);
		useSessionStore.setState({ isStreaming: true });
		expect(stopFromEscape()).toBe("stopping");
		await vi.waitFor(() => expect(harness.rpc.abortAndRestoreQueue).toHaveBeenCalledTimes(1));
	});

	it("only arms on the first Esc while the field holds a draft, and stops on the second", async () => {
		const harness = installWindow([]);
		useSessionStore.setState({ isStreaming: true });
		useComposerStore.getState().setDraft("typed draft");

		expect(stopFromEscape(1_000)).toBe("armed");
		expect(harness.rpc.abortAndRestoreQueue).not.toHaveBeenCalled();
		expect(useComposerStore.getState().stopArmedAt).toBe(1_000);

		expect(stopFromEscape(1_000 + DOUBLE_ESC_MS - 1)).toBe("stopping");
		await vi.waitFor(() => expect(harness.rpc.abortAndRestoreQueue).toHaveBeenCalledTimes(1));
		expect(useComposerStore.getState().stopArmedAt).toBeNull();
		// Stop keeps the draft where it was.
		expect(useComposerStore.getState().draft).toBe("typed draft");
	});

	it("arms again when the second Esc comes too late, and an edit of the draft disarms", () => {
		const harness = installWindow([]);
		useSessionStore.setState({ isStreaming: true });
		useComposerStore.getState().setDraft("typed draft");
		expect(stopFromEscape(1_000)).toBe("armed");
		expect(stopFromEscape(1_000 + DOUBLE_ESC_MS)).toBe("armed");
		expect(harness.rpc.abortAndRestoreQueue).not.toHaveBeenCalled();

		useComposerStore.getState().setDraft("typed draft!");
		expect(useComposerStore.getState().stopArmedAt).toBeNull();
	});

	it("treats a field holding only a picture as a draft", () => {
		installWindow([]);
		useSessionStore.setState({ isStreaming: true });
		useComposerStore
			.getState()
			.setImages([{ content: { type: "image", data: "AAAA", mimeType: "image/png" }, preview: "data:" }]);
		expect(stopFromEscape()).toBe("armed");
	});

	it("forgets the armed Esc by itself after the window", async () => {
		vi.useFakeTimers();
		try {
			installWindow([]);
			useSessionStore.setState({ isStreaming: true });
			useComposerStore.getState().setDraft("typed draft");
			stopFromEscape();
			expect(useComposerStore.getState().stopArmedAt).not.toBeNull();
			await vi.advanceTimersByTimeAsync(DOUBLE_ESC_MS + 1);
			expect(useComposerStore.getState().stopArmedAt).toBeNull();
		} finally {
			vi.useRealTimers();
		}
	});

	it("does nothing on an idle tab with no omp behind it, and still stops a turn that runs", async () => {
		const harness = installWindow([]);
		const toasts = () => useToastStore.getState().toasts.length;
		const before = toasts();
		const tab = (patch: Record<string, unknown>) =>
			useTabsStore.setState({
				activeTabId: "esc-tab",
				tabs: [{ id: "esc-tab", cwd: "/w", status: "ready", ...patch } as never],
			});
		try {
			// Waiting for an account (no omp runs): no abort_and_restore_queue, no "the turn is still running" toast.
			tab({ status: "waiting", needsAccount: true });
			expect(stopFromEscape()).toBe("idle");
			tab({ status: "asleep" });
			expect(stopFromEscape()).toBe("idle");
			expect(harness.rpc.abortAndRestoreQueue).not.toHaveBeenCalled();
			expect(toasts()).toBe(before);

			// A connected idle tab keeps Esc-to-Stop (stock restores what was queued).
			tab({ status: "ready" });
			expect(stopFromEscape()).toBe("stopping");
			await vi.waitFor(() => expect(harness.rpc.abortAndRestoreQueue).toHaveBeenCalledTimes(1));
			useComposerStore.getState().setStopping(false);

			// A running turn stops even while the tab's status says otherwise.
			tab({ status: "starting" });
			useSessionStore.setState({ isStreaming: true });
			expect(stopFromEscape()).toBe("stopping");
			await vi.waitFor(() => expect(harness.rpc.abortAndRestoreQueue).toHaveBeenCalledTimes(2));
		} finally {
			useTabsStore.setState({ activeTabId: null, tabs: [] });
		}
	});

	it("does not ask twice when no turn runs: a stray Esc with a draft still goes through to Stop", async () => {
		const harness = installWindow([]);
		useComposerStore.getState().setDraft("typed draft");
		expect(stopFromEscape()).toBe("stopping");
		await vi.waitFor(() => expect(harness.rpc.abortAndRestoreQueue).toHaveBeenCalledTimes(1));
	});
});

describe("restoreQueuedMessages", () => {
	it("puts the popped message into the composer without re-queuing anything", async () => {
		const harness = installWindow([{ text: "last steer" }]);

		await restoreQueuedMessages(() => {
			throw new Error("queue unexpectedly empty");
		});

		expect(harness.fillDetail()).toMatchObject({ text: "last steer", prepend: true });
		expect(harness.deliveryOrder).toEqual([]);
	});

	it("reports an empty queue without dispatching or re-queuing", async () => {
		const harness = installWindow([]);
		const onEmpty = vi.fn();

		await restoreQueuedMessages(onEmpty);

		expect(onEmpty).toHaveBeenCalledTimes(1);
		expect(harness.fillDetail()).toBeUndefined();
		expect(harness.deliveryOrder).toEqual([]);
	});

	it("names the tab that asked, so on a shared tab only that window's composer takes the popped message", async () => {
		const harness = installWindow([]);
		useTabsStore.setState({ activeTabId: "tab-a" });
		harness.rpc.dequeue.mockImplementationOnce(async () => {
			// Focus moves while the RPC runs; the answer still belongs to the tab the request came from.
			useTabsStore.setState({ activeTabId: "tab-b" });
			return { success: true as const, data: { messages: [{ text: "someone else's steer" }] } };
		});

		await restoreQueuedMessages(() => {
			throw new Error("queue unexpectedly empty");
		});

		expect(harness.fillDetail()).toMatchObject({ text: "someone else's steer", prepend: true, tabId: "tab-a" });
	});
});
