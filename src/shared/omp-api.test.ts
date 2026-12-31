/**
 * `createOmpApi` over a recording transport: the wrappers the preload had (active-tab filtering, the
 * default RPC timeout, isolating a throwing listener) hold for any transport.
 */
import { describe, expect, it, vi } from "vitest";
import { BOTS_COMMAND } from "./bots";
import { IPC_COMMANDS, IPC_EVENTS, type NativeWindowChrome, UPLOAD_PART_BYTES } from "./ipc-types";
import { createOmpApi, type OmpTransport } from "./omp-api";
import { timeoutForCommand } from "./rpc-client";

function recording(native?: NativeWindowChrome) {
	const invoked: Array<{ channel: string; args: unknown[] }> = [];
	const sent: Array<{ channel: string; args: unknown[] }> = [];
	const listeners = new Map<string, Set<(data: unknown) => void>>();
	const answers = new Map<string, unknown>();
	const transport: OmpTransport = {
		invoke: async <T>(channel: string, ...args: unknown[]) => {
			invoked.push({ channel, args });
			return answers.get(channel) as T;
		},
		send: (channel, ...args) => sent.push({ channel, args }),
		on: (channel, listener) => {
			const set = listeners.get(channel) ?? new Set();
			listeners.set(channel, set);
			set.add(listener);
			return () => set.delete(listener);
		},
	};
	const emit = (channel: string, data: unknown) => {
		for (const listener of listeners.get(channel) ?? []) listener(data);
	};
	return { api: createOmpApi(transport, native), invoked, sent, emit, answers, listeners };
}

describe("createOmpApi", () => {
	it("keeps Preview password management on the native window transport only", async () => {
		expect(recording().api.preview.vault).toBeUndefined();
		const { api, invoked, sent } = recording({
			getState: vi.fn(),
			onStateChanged: vi.fn(),
			minimize: vi.fn(),
			toggleMaximize: vi.fn(),
			close: vi.fn(),
			showMenu: vi.fn(),
		});
		await api.preview.vault?.({ action: "vaultList" });
		expect(invoked).toEqual([{ channel: "preview:vault", args: [{ action: "vaultList" }] }]);
		expect(sent).toEqual([]);
	});

	it("keeps a folder pick, one confirmation and owner cleanup separate from bot messages", async () => {
		const { api, invoked } = recording();
		const target = { tabId: "tab", botId: "maple", device: "studio" };
		const scan = { selectionId: "pick", target, includeDirs: ["tree/dist"] };
		const start = { id: "preview", target, secrets: ["tree/.env"] };
		const folders = api.bots.folders;
		await folders.pick();
		await folders.pick("tree");
		await folders.scan(scan);
		await folders.start(start);
		await folders.status(start.id);
		await folders.cancel(start.id);
		await folders.list();
		await folders.remove("copy");
		expect(invoked).toEqual(
			[
				{ action: "folderPick" },
				{ action: "folderPick", dropped: "tree" },
				{ action: "folderScan", request: scan },
				{ action: "folderStart", request: start },
				{ action: "folderStatus", id: start.id },
				{ action: "folderCancel", id: start.id },
				{ action: "folderList" },
				{ action: "folderRemove", key: "copy" },
			].map(request => ({ channel: BOTS_COMMAND, args: [request] })),
		);
	});

	it("passes completed room selections separately from ordinary uploads", async () => {
		const { api, invoked } = recording();
		const target = { roomId: "crew", device: "desk", messageId: "post", text: "draft" };
		const start = { id: "preview", target, secrets: [] };
		await api.bots.folders.start(start);
		const post = {
			action: "roomPost" as const,
			id: target.roomId,
			device: target.device,
			messageId: target.messageId,
			text: target.text,
			attachments: [{ path: "upload" }],
			folders: [{ selectionId: start.id }],
		};
		await api.bots.command(post);
		expect(invoked).toEqual([
			{ channel: BOTS_COMMAND, args: [{ action: "folderStart", request: start }] },
			{ channel: BOTS_COMMAND, args: [post] },
		]);
	});

	it("keeps home reads, administration, saves and subscription lifetimes separate", async () => {
		const { api, invoked, emit } = recording();
		const changed = vi.fn();
		const off = api.homeRepo.onChanged(changed);
		const search = { op: "search", query: "HTTPServer", binding: "repo" } as const;
		const sync = { op: "sync", ownerDevice: "host", binding: "repo" } as const;
		const save = { path: "index.md", opId: "once", expectedBlob: null, markdown: "# Home" };
		await api.homeRepo.read(search);
		await api.homeRepo.manage(sync);
		await api.homeRepo.save(save);
		expect(invoked).toEqual([
			{ channel: "home-repo:read", args: [search] },
			{ channel: "home-repo:manage", args: [sync] },
			{ channel: "home-repo:save", args: [save] },
		]);
		emit("home-repo:changed", { generation: 1 });
		off();
		emit("home-repo:changed", { generation: 2 });
		expect(changed).toHaveBeenCalledExactlyOnceWith({ generation: 1 });
	});

	it("opts into compact read acknowledgements only on the negotiated path (#1098)", async () => {
		const { api, invoked, answers } = recording();
		const request = { action: "roomSeen", device: "desk", id: "crew", seq: 9 } as const;
		const answer = { roomSeen: { id: "crew", seq: 9 } };
		answers.set(BOTS_COMMAND, answer);
		await expect(api.bots.roomSeen(request)).resolves.toEqual(answer);
		await api.bots.command(request);
		expect(invoked).toEqual([
			{ channel: BOTS_COMMAND, args: [{ ...request, roomSeenDelta: true }] },
			{ channel: BOTS_COMMAND, args: [request] },
		]);
	});

	it("sends Home for legacy bot creation requests and preserves saved sessions and workers (#1096)", async () => {
		const { api, invoked } = recording();
		const botId = "maple";
		const tabId = "0123456789abcdef";
		const device = "studio";
		// A page left open during an update can still pass the old arguments to the preload.
		await Reflect.apply(api.tabs.openBotChat, api.tabs, [botId, null, "new", tabId]);
		await api.tabs.openBotChat(botId, null);
		await api.tabs.openBotChat(botId, "/saved/old.jsonl");
		await Reflect.apply(api.tabs.spawn, api.tabs, [{ device, botHome: { id: botId, rotate: true } }]);
		const worker = { cwd: "/project/tree", device, sessionPath: "thread_worker" };
		await api.tabs.spawn(worker);
		expect(invoked).toEqual([
			{ channel: IPC_COMMANDS.OPEN_BOT_CHAT, args: [{ botId, sessionPath: null, home: "home", tabId }] },
			{ channel: IPC_COMMANDS.OPEN_BOT_CHAT, args: [{ botId, sessionPath: null, home: "home" }] },
			{ channel: IPC_COMMANDS.OPEN_BOT_CHAT, args: [{ botId, sessionPath: "/saved/old.jsonl" }] },
			{ channel: IPC_COMMANDS.SPAWN_TAB, args: [{ device, botHome: { id: botId, rotate: false } }] },
			{ channel: IPC_COMMANDS.SPAWN_TAB, args: [worker] },
		]);
	});

	describe("a file attached to a prompt", () => {
		const sent = (args: unknown[]) => args[0] as { data: Uint8Array; part?: { index: number; last: boolean } };

		it("goes whole when one part holds it", async () => {
			const { api, invoked, answers } = recording();
			answers.set(IPC_COMMANDS.FS_UPLOAD_TO_HOST, { ok: true, path: "/up/a.txt" });
			await expect(api.fs.uploadToHost("t", new File(["abc"], "a.txt"))).resolves.toMatchObject({
				path: "/up/a.txt",
			});
			expect(invoked.map(call => call.args)).toEqual([
				[{ tabId: "t", name: "a.txt", data: new Uint8Array([97, 98, 99]) }],
			]);
		});

		it("goes in ordered parts past that, and never holds more than one of them", async () => {
			const { api, invoked, answers } = recording();
			answers.set(IPC_COMMANDS.FS_UPLOAD_TO_HOST, { ok: true, path: "/up/clip.mp4" });
			const file = new File([new Uint8Array(2 * UPLOAD_PART_BYTES + 5)], "clip.mp4");
			const whole = vi.spyOn(file, "arrayBuffer");
			const shares: number[] = [];
			await api.fs.uploadToHost("t", file, { onProgress: share => shares.push(share) });
			expect(whole).not.toHaveBeenCalled();
			expect(invoked.map(({ args }) => [sent(args).data.byteLength, sent(args).part])).toEqual([
				[UPLOAD_PART_BYTES, { upload: expect.any(String), index: 0, last: false }],
				[UPLOAD_PART_BYTES, { upload: expect.any(String), index: 1, last: false }],
				[5, { upload: expect.any(String), index: 2, last: true }],
			]);
			expect(shares).toEqual([UPLOAD_PART_BYTES / file.size, (2 * UPLOAD_PART_BYTES) / file.size]);
		});

		it("stops at a refused part and at the person's word", async () => {
			const { api, invoked, answers } = recording();
			const file = new File([new Uint8Array(3 * UPLOAD_PART_BYTES)], "clip.mp4");
			answers.set(IPC_COMMANDS.FS_UPLOAD_TO_HOST, { ok: false, code: "disk_full" });
			await expect(api.fs.uploadToHost("t", file)).resolves.toMatchObject({ code: "disk_full" });
			expect(invoked).toHaveLength(1);
			answers.set(IPC_COMMANDS.FS_UPLOAD_TO_HOST, { ok: true, received: UPLOAD_PART_BYTES });
			const stop = new AbortController();
			const stopped = api.fs.uploadToHost("t", file, { signal: stop.signal, onProgress: () => stop.abort() });
			await expect(stopped).rejects.toMatchObject({ name: "AbortError" });
			expect(invoked).toHaveLength(2);
		});
	});

	const preview = { chats: 1, workers: 0, kept: 2, digest: "a".repeat(64) };

	it("targets only the selected computer when writing the tools update switch", async () => {
		const { api, invoked } = recording();
		await api.prefs.set("toolsAutoUpdate", false);
		await api.prefs.set("toolsAutoUpdate", true, "mini");
		expect(invoked).toEqual([
			{ channel: IPC_COMMANDS.PREFS_SET, args: [{ key: "toolsAutoUpdate", value: false }] },
			{ channel: IPC_COMMANDS.PREFS_SET, args: [{ key: "toolsAutoUpdate", value: true, device: "mini" }] },
		]);
	});

	it("reads and changes a project's host without sending a profile or a remote device", async () => {
		const { api, invoked, answers } = recording();
		const state = { selected: null, distributions: [] };
		answers.set(IPC_COMMANDS.WSL_PROJECT_GET, state);
		expect(await api.wslHost.get("C:\\project")).toEqual(state);
		await api.wslHost.set("C:\\project", null);
		expect(invoked).toEqual([
			{ channel: IPC_COMMANDS.WSL_PROJECT_GET, args: ["C:\\project"] },
			{ channel: IPC_COMMANDS.WSL_PROJECT_SET, args: ["C:\\project", null] },
		]);
	});

	it("keeps edits of a bot's memory and skill settings on the selected computer", async () => {
		const { api, invoked } = recording();
		await api.bots.file({ id: "same", device: "owner", file: "MEMORY.md", content: "Keep" });
		await api.bots.memoryHistory("same", "owner");
		await api.bots.access("same", "owner");
		await api.bots.file({ id: "same", device: null, file: "SOUL.md" });
		expect(invoked).toEqual([
			{
				channel: BOTS_COMMAND,
				args: [{ action: "file", id: "same", device: "owner", file: "MEMORY.md", content: "Keep" }],
			},
			{ channel: BOTS_COMMAND, args: [{ action: "memoryHistory", id: "same", device: "owner" }] },
			{ channel: BOTS_COMMAND, args: [{ action: "access", id: "same", device: "owner" }] },
			{ channel: BOTS_COMMAND, args: [{ action: "file", id: "same", device: null, file: "SOUL.md" }] },
		]);
	});

	it("sends only the confirmed folder, counts and membership digest on delete", async () => {
		const { api, invoked, answers } = recording();
		const managed = { ...preview, deleteFolder: "/bots/모모" };
		answers.set(BOTS_COMMAND, { ...managed, paths: ["/private/session"] });
		const expected = await api.bots.deletePreview({ id: "b" });
		expect(expected).toEqual(managed);
		answers.set(BOTS_COMMAND, { bots: [], items: [] });
		await api.bots.command({ action: "delete", id: "b", expected });
		expect(invoked).toEqual([
			{ channel: BOTS_COMMAND, args: [{ action: "deletePreview", id: "b" }] },
			{ channel: BOTS_COMMAND, args: [{ action: "delete", id: "b", expected: managed }] },
		]);
	});

	it("checks the chosen computer's delete reply when another host has the same bot id", async () => {
		const { api, invoked, answers } = recording();
		const remote = { device: "desktop", id: "b" };
		answers.set(BOTS_COMMAND, preview);
		const expected = await api.bots.deletePreview(remote);
		const request = { action: "delete" as const, ...remote, expected };
		const empty = { bots: [], items: [] };
		const other = { bots: [{ id: "b" }], items: [] };
		answers.set(BOTS_COMMAND, {
			...other,
			remote: [
				{ ...empty, device: "desktop" },
				{ ...other, device: "mini" },
			],
		});
		await api.bots.command(request);
		expect(invoked).toEqual([
			{ channel: BOTS_COMMAND, args: [{ action: "deletePreview", ...remote }] },
			{ channel: BOTS_COMMAND, args: [request] },
		]);
		answers.set(BOTS_COMMAND, { ...empty, remote: [{ ...other, device: "desktop" }] });
		await expect(api.bots.command(request)).rejects.toThrow("confirm deletion");
		await api.bots.command({ ...request, device: null });
		answers.set(BOTS_COMMAND, { ...empty, remote: [{ ...empty, device: "mini" }] });
		await expect(api.bots.command(request)).rejects.toThrow("confirm deletion");
	});

	it.each([
		{ version: "old.1", state: { bots: [], items: [] } },
		{ ...preview, workers: -1 },
		{ ...preview, deleteFolder: true },
		{ ...preview, deleteFolder: "   " },
		{ chats: 1, workers: 0, kept: 2 },
		{ ...preview, digest: "A".repeat(64) },
		{ ...preview, digest: "f".repeat(63) },
		{ ...preview, digest: ["a".repeat(64)] },
	])("rejects a preview without valid counts and a lowercase SHA-256 digest", async answer => {
		const { api, answers } = recording();
		answers.set(BOTS_COMMAND, answer);
		await expect(api.bots.deletePreview({ id: "b" })).rejects.toThrow("deletion preview");
	});

	it("refuses to send an unconfirmed plan and returns a host's replacement preview without paths", async () => {
		const { api, answers, invoked } = recording();
		await expect(
			api.bots.command({ action: "delete", id: "b", expected: { ...preview, digest: "" } }),
		).rejects.toThrow();
		expect(invoked).toEqual([]);
		const replacement = { ...preview, digest: "b".repeat(64) };
		answers.set(BOTS_COMMAND, { bots: [{ id: "b" }], items: [], deleteChanged: { ...replacement, paths: [] } });
		const answer = await api.bots.command({ action: "delete", id: "b", expected: preview });
		expect(answer.deleteChanged).toEqual(replacement);
	});

	it("returns a completed delete's confirmed chats, dropping malformed entries; none named is an empty list", async () => {
		const { api, answers } = recording();
		answers.set(BOTS_COMMAND, {
			bots: [],
			items: [],
			deleted: [{ path: "/s/a.jsonl" }, { path: "t-1", device: "mini" }, { path: "" }, { device: "x" }, 7, null],
		});
		const answer = await api.bots.command({ action: "delete", id: "b", expected: preview });
		expect(answer.deleted).toEqual([{ path: "/s/a.jsonl" }, { path: "t-1", device: "mini" }]);
		answers.set(BOTS_COMMAND, { bots: [], items: [] });
		expect((await api.bots.command({ action: "delete", id: "b", expected: preview })).deleted).toEqual([]);
	});

	it.each([
		undefined,
		{ version: "old.1", state: { bots: [], items: [] } },
		{ bots: [], items: [], deleteChanged: null },
		{ bots: [], items: [], deleteChanged: { chats: 1, workers: 0, kept: 2 } },
		{ bots: [{ id: "b" }], items: [] },
		{ bots: [{}], items: [] },
		{ bots: [], items: [], remote: null },
		{ bots: [], items: [], remote: [{ bots: [{ id: "b" }], items: [] }] },
	])("rejects a malformed or unconfirmed delete reply", async answer => {
		const { api, answers } = recording();
		answers.set(BOTS_COMMAND, answer);
		await expect(api.bots.command({ action: "delete", id: "b", expected: preview })).rejects.toThrow();
	});

	it("sends a focused-tab command with its default timeout", async () => {
		const { api, invoked } = recording();
		const command = { type: "get_state" } as const;
		await api.rpc.command(command);
		expect(invoked).toEqual([
			{ channel: IPC_COMMANDS.RPC_COMMAND, args: [{ command, timeoutMs: timeoutForCommand(command) }] },
		]);
	});

	it("reports desktop visibility independently of the selected pane", async () => {
		const { api, invoked, answers, emit } = recording();
		answers.set(IPC_COMMANDS.SET_ACTIVE_TAB, true);
		await api.tabs.setActive("selected");
		answers.set(IPC_COMMANDS.SET_TAB_VIEW, "hidden");
		expect(await api.tabs.syncWindowVisibility(false)).toBe("hidden");
		expect(invoked.at(-1)).toEqual({ channel: IPC_COMMANDS.SET_TAB_VIEW, args: [{ windowVisible: false }] });
		const batches: unknown[] = [];
		api.events.onBatch(events => batches.push(events));
		emit(IPC_EVENTS.EVENTS_BATCH, { tabId: "other", payload: ["other"] });
		emit(IPC_EVENTS.EVENTS_BATCH, { tabId: "selected", payload: ["end"] });
		expect(batches).toEqual([["end"]]);
	});

	it("drops other tabs' full-stream envelopes once a tab is active, and passes every tab's to per-tab listeners", async () => {
		const { api, emit, answers } = recording();
		const focused: unknown[] = [];
		const perTab: Array<[unknown, string]> = [];
		api.events.onBatch(events => focused.push(events));
		api.events.onTabBatch((events, tabId) => perTab.push([events, tabId]));
		emit(IPC_EVENTS.EVENTS_BATCH, { tabId: "a", payload: ["before"] });
		answers.set(IPC_COMMANDS.SET_ACTIVE_TAB, true);
		expect(await api.tabs.setActive("b")).toBe(true);
		emit(IPC_EVENTS.EVENTS_BATCH, { tabId: "a", payload: ["hidden"] });
		emit(IPC_EVENTS.EVENTS_BATCH, { tabId: "b", payload: ["shown"] });
		expect(focused).toEqual([["before"], ["shown"]]);
		expect(perTab).toEqual([
			[["before"], "a"],
			[["hidden"], "a"],
			[["shown"], "b"],
		]);
	});

	it("delivers the original subagent batch once and still supports individual frame listeners", () => {
		const { api, emit } = recording();
		const batches: [unknown, string][] = [];
		const singles: [unknown, string][] = [];
		const off = api.events.onTabSubagentBatch((frames, tabId) => batches.push([frames, tabId]));
		api.events.onTabSubagentFrame((frame, tabId) => singles.push([frame, tabId]));
		const payload = ["started", "completed"].map(status => ({
			type: "subagent_lifecycle",
			payload: { id: "a", index: 0, agent: "task", agentSource: "bundled", status },
		}));
		emit(IPC_EVENTS.SUBAGENT_FRAMES, { tabId: "one", payload });
		off();
		emit(IPC_EVENTS.SUBAGENT_FRAMES, { tabId: "two", payload: [payload[0]] });
		expect(batches).toEqual([[payload, "one"]]);
		expect(batches[0][0]).toBe(payload);
		expect(singles).toEqual([
			[payload[0], "one"],
			[payload[1], "one"],
			[payload[0], "two"],
		]);
	});

	it("hands both batch listeners a running call's whole output, rebuilt once, also for a tab that is not active", async () => {
		const { api, emit, answers } = recording();
		const focused: unknown[] = [];
		const perTab: unknown[] = [];
		api.events.onBatch(events => focused.push(events));
		api.events.onTabBatch(events => perTab.push(events));
		answers.set(IPC_COMMANDS.SET_ACTIVE_TAB, true);
		await api.tabs.setActive("b");
		const update = (seq: number, content: unknown) => ({
			type: "tool_execution_update",
			toolCallId: "c1",
			toolName: "bash",
			args: {},
			partialResult: { content },
			"~seq": seq,
		});
		const head = "x".repeat(300);
		emit(IPC_EVENTS.EVENTS_BATCH, { tabId: "a", payload: [update(1, [{ type: "text", text: head }])] });
		emit(IPC_EVENTS.EVENTS_BATCH, {
			tabId: "a",
			payload: [update(2, { "~output": { base: 1, from: 0, add: "y" } })],
		});
		await api.tabs.setActive("a");
		emit(IPC_EVENTS.EVENTS_BATCH, {
			tabId: "a",
			payload: [update(3, { "~output": { base: 2, from: 0, add: "z" } })],
		});
		const whole = (text: string) => [
			{
				type: "tool_execution_update",
				toolCallId: "c1",
				toolName: "bash",
				args: {},
				partialResult: { content: [{ type: "text", text }] },
			},
		];
		expect(perTab).toEqual([whole(head), whole(`${head}y`), whole(`${head}yz`)]);
		expect(focused).toEqual([whole(`${head}yz`)]);
		expect(focused[0]).toBe(perTab[2]);
	});

	it("forgets a tab's running output once the window closed it or main's list no longer names it", async () => {
		const { api, emit, answers, listeners } = recording();
		const perTab: Array<[unknown, string]> = [];
		const update = (seq: number, content: unknown) => ({
			type: "tool_execution_update",
			toolCallId: "c1",
			toolName: "bash",
			args: {},
			partialResult: { content },
			"~seq": seq,
		});
		const head = "x".repeat(300);
		// The list is followed from the first batch listener on, once, and kept when that listener goes.
		expect(listeners.get(IPC_EVENTS.TAB_LIST_CHANGED)).toBeUndefined();
		api.events.onBatch(() => undefined)();
		api.events.onTabBatch((events, tabId) => perTab.push([events, tabId]));
		expect(listeners.get(IPC_EVENTS.TAB_LIST_CHANGED)?.size).toBe(1);
		for (const [index, tabId] of ["a", "b", "c"].entries())
			emit(IPC_EVENTS.EVENTS_BATCH, { tabId, payload: [update(index + 1, [{ type: "text", text: head }])] });
		const next = (tabId: string, seq: number, base: number) => {
			perTab.length = 0;
			emit(IPC_EVENTS.EVENTS_BATCH, { tabId, payload: [update(seq, { "~output": { base, from: 0, add: "!" } })] });
			return perTab[0]?.[0];
		};
		expect(next("a", 4, 1)).toHaveLength(1);
		// Main refuses a close (busy): the tab keeps what it holds.
		answers.set(IPC_COMMANDS.CLOSE_TAB, false);
		expect(await api.tabs.close("b", undefined, { rejectIfBusy: true })).toBe(false);
		expect(next("b", 5, 2)).toHaveLength(1);
		answers.set(IPC_COMMANDS.CLOSE_TAB, true);
		expect(await api.tabs.close("b")).toBe(true);
		expect(next("b", 6, 5)).toEqual([]);
		// Its owner closed tab "a" from another window: main's list for this one no longer names it. Nothing here
		// listens to the list (`onTabListChanged`); the API follows it all the same.
		emit(IPC_EVENTS.TAB_LIST_CHANGED, { tabs: [{ tabId: "c", cwd: "/", status: "idle" }] });
		expect(next("a", 7, 4)).toEqual([]);
		expect(next("c", 8, 3)).toEqual([
			{
				type: "tool_execution_update",
				toolCallId: "c1",
				toolName: "bash",
				args: {},
				partialResult: { content: [{ type: "text", text: `${head}!` }] },
			},
		]);
	});

	it("keeps the active tab when main refuses the switch", async () => {
		const { api, emit, answers } = recording();
		const focused: unknown[] = [];
		api.events.onBatch(events => focused.push(events));
		answers.set(IPC_COMMANDS.SET_TAB_VIEW, true);
		await api.tabs.setView("a", ["a"]);
		answers.set(IPC_COMMANDS.SET_TAB_VIEW, false);
		expect(await api.tabs.setView("b", ["b"])).toBe(false);
		emit(IPC_EVENTS.EVENTS_BATCH, { tabId: "b", payload: ["b"] });
		emit(IPC_EVENTS.EVENTS_BATCH, { tabId: "a", payload: ["a"] });
		expect(focused).toEqual([["a"]]);
	});

	it("isolates a throwing listener and reports it, so the others on the channel still run", () => {
		const { api, emit, sent } = recording();
		const seen: unknown[] = [];
		api.events.onTabStatus(() => {
			throw new Error("boom");
		});
		api.events.onTabStatus(payload => seen.push(payload));
		emit(IPC_EVENTS.TAB_STATUS, { tabId: "a" });
		expect(seen).toEqual([{ tabId: "a" }]);
		expect(sent).toEqual([
			{
				channel: IPC_COMMANDS.RUNTIME_ERROR_REPORT,
				args: [
					expect.objectContaining({
						source: "preload",
						message: `IPC handler for "${IPC_EVENTS.TAB_STATUS}" failed: boom`,
						details: { channel: IPC_EVENTS.TAB_STATUS },
					}),
				],
			},
		]);
	});

	it("unsubscribes, and unwraps the payloads the renderer takes apart", () => {
		const { api, emit, listeners } = recording();
		const asks: unknown[] = [];
		const stop = api.events.onExtensionUi((request, tabId, signIn, resent) =>
			asks.push({ request, tabId, signIn, resent }),
		);
		emit(IPC_EVENTS.EXTENSION_UI, { tabId: "a", request: { id: "r" } });
		stop();
		emit(IPC_EVENTS.EXTENSION_UI, { tabId: "a", request: { id: "late" } });
		expect(asks).toEqual([{ request: { id: "r" }, tabId: "a", signIn: undefined, resent: false }]);
		expect(listeners.get(IPC_EVENTS.EXTENSION_UI)?.size).toBe(0);
	});
});
