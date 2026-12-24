/**
 * What a person sends while the link to the computer is down waits in the outbox (stores/outbox.ts) and goes once
 * the link is back (lib/outbox-delivery.ts): in order, each once, and never silently dropped.
 */
import { afterEach, beforeEach, describe, expect, it, onTestFinished, vi } from "vitest";
import type { IpcOpenExtensionRequest } from "../../shared/ipc-types";
import type { ExtensionUIRequest, RpcCommand, RpcResponse } from "../../shared/rpc-types";
import type { ExtensionUiStore } from "../stores/extension-ui";
import type { MessagesStore } from "../stores/messages";
import type { QueueStore } from "../stores/queue";
import type { SessionTab } from "../stores/tabs";
import type { WebRuntime } from "../web/runtime";
import type { ShimEnv } from "../web/shim";
import type { WsConnectionState } from "../web/ws-transport";

const stored = new Map<string, string>();
vi.stubGlobal("localStorage", {
	getItem: (key: string) => stored.get(key) ?? null,
	setItem: (key: string, value: string) => stored.set(key, value),
	removeItem: (key: string) => stored.delete(key),
});

const commandForTab = vi.fn<(tabId: string, command: RpcCommand) => Promise<RpcResponse>>();
const respondExtensionUi = vi.fn<(response: unknown, tabId?: string) => Promise<void>>();
const openRequests = vi.fn<() => Promise<IpcOpenExtensionRequest[]>>();
vi.stubGlobal("window", { omp: { rpc: { commandForTab }, ui: { respondExtensionUi, openRequests } } });

let link: WsConnectionState = "reconnecting";
const linkListeners = new Set<(state: WsConnectionState) => void>();
function setLink(state: WsConnectionState): void {
	link = state;
	for (const listener of linkListeners) listener(state);
}

const ok: RpcResponse = { type: "response", command: "prompt", success: true };

/**
 * A fresh page: every module read again, the outbox from what the last one stored. Imported dynamically after
 * `vi.resetModules()`: the reload is the boundary under test, and each page needs its own module graph.
 */
async function page() {
	vi.resetModules();
	const runtime = await import("../web/runtime");
	runtime.setWebRuntime({
		connectionState: () => link,
		onConnectionState: listener => {
			linkListeners.add(listener);
			return () => linkListeners.delete(listener);
		},
	} as Partial<WebRuntime> as WebRuntime);
	const delivery = await import("./outbox-delivery");
	const { useOutboxStore } = await import("../stores/outbox");
	const { useTabsStore } = await import("../stores/tabs");
	const { useToastStore } = await import("../stores/toast");
	const { translate } = await import("./i18n");
	const tab = {
		id: "t1",
		cwd: "/p",
		status: "ready",
		kind: "agent",
		sessionId: "s1",
		unreadDone: false,
	} as SessionTab;
	useTabsStore.setState({ tabs: [tab] });
	return { ...delivery, useOutboxStore, useTabsStore, useToastStore, translate, tab };
}

const sentPrompts = () =>
	commandForTab.mock.calls.flatMap(([, command]) =>
		command.type === "prompt" ? [{ message: command.message, deliveryId: command.deliveryId }] : [],
	);

let stop: (() => void) | undefined;

beforeEach(() => {
	stored.clear();
	linkListeners.clear();
	link = "reconnecting";
	commandForTab.mockReset().mockResolvedValue(ok);
	respondExtensionUi.mockReset().mockResolvedValue(undefined);
	openRequests.mockReset().mockResolvedValue([]);
});

afterEach(() => {
	stop?.();
	stop = undefined;
	vi.useRealTimers();
});

describe("outbox delivery", () => {
	it("holds a reconnecting outbox until the tab's model selection is confirmed", async () => {
		vi.useFakeTimers();
		const { holdMessage, installOutboxDelivery, useOutboxStore, useTabsStore, tab } = await page();
		const { beginModelRequest, ensureTabRuntime } = await import("../stores/tab-runtime");
		const { applyModelSelection } = await import("../stores/turn-selection");
		const { useRemoteStore } = await import("../stores/remote");
		const paired = { ...tab, device: "studio" };
		const host = (state: "online" | "offline") =>
			useRemoteStore.setState({
				state: { hosts: [{ deviceId: paired.device, state }] } as ReturnType<
					typeof useRemoteStore.getState
				>["state"],
			});
		useTabsStore.setState({ tabs: [paired] });
		ensureTabRuntime(tab.id);
		setLink("open");
		host("online");
		stop = installOutboxDelivery();
		let live = "neon";
		const deliveries: string[] = [];
		commandForTab.mockImplementation(async (_, cmd) => {
			if (cmd.type === "prompt") deliveries.push(live);
			return ok;
		});
		const lost = applyModelSelection(tab.id, () => {
			beginModelRequest(tab.id);
			return new Promise(() => {});
		});
		host("offline");
		await expect(lost).rejects.toThrow("remote_offline");
		holdMessage(paired, { text: "keep", images: [] });
		const id = useOutboxStore.getState().items[0].id;
		host("online");
		await vi.advanceTimersByTimeAsync(4000);
		expect(sentPrompts()).toEqual([]);
		expect(useOutboxStore.getState().items).toMatchObject([{ id, state: "held" }]);
		const receipt = Promise.withResolvers<void>();
		const confirmed = applyModelSelection(tab.id, async () => {
			const request = beginModelRequest(tab.id);
			await receipt.promise;
			live = "codex";
			request.settle(true);
			return true;
		});
		await vi.advanceTimersByTimeAsync(2000);
		expect(sentPrompts()).toEqual([]);
		expect(useOutboxStore.getState().items).toMatchObject([{ id, state: "held" }]);
		receipt.resolve();
		await confirmed;
		await vi.advanceTimersByTimeAsync(4000);
		expect(sentPrompts()).toEqual([{ message: "keep", deliveryId: id }]);
		expect(deliveries).toEqual(["codex"]);
		expect(useOutboxStore.getState().items).toEqual([]);
	});

	it.each(["sidecar_not_ready", "model_selection_unconfirmed"] as const)(
		"keeps thrown %s in the outbox for retry",
		async code => {
			vi.useFakeTimers();
			const { holdMessage, installOutboxDelivery, useOutboxStore, tab } = await page();
			holdMessage(tab, { text: "retry", images: [] });
			const id = useOutboxStore.getState().items[0].id;
			commandForTab.mockRejectedValueOnce(new Error(`[${code}] wait`));
			setLink("open");
			stop = installOutboxDelivery();
			await vi.advanceTimersByTimeAsync(0);
			expect(useOutboxStore.getState().items).toMatchObject([{ id, state: "held" }]);
			await vi.advanceTimersByTimeAsync(2000);
			expect(sentPrompts().map(item => item.deliveryId)).toEqual([id, id]);
			expect(useOutboxStore.getState().items).toEqual([]);
		},
	);

	it("holds messages while the link is down and sends each once, in order, with its own id, when it is back", async () => {
		const { holdMessage, sendsHeld, installOutboxDelivery, useOutboxStore, tab } = await page();
		stop = installOutboxDelivery();
		expect(sendsHeld(tab)).toBe(true);
		holdMessage(tab, { text: "one", images: [] });
		holdMessage(tab, { text: "two", images: [] });
		await Promise.resolve();
		expect(commandForTab).not.toHaveBeenCalled();
		const ids = useOutboxStore.getState().items.map(item => item.id);

		setLink("open");
		await vi.waitFor(() => expect(useOutboxStore.getState().items).toEqual([]));
		expect(sentPrompts()).toEqual([
			{ message: "one", deliveryId: ids[0] },
			{ message: "two", deliveryId: ids[1] },
		]);
		expect(commandForTab.mock.calls.find(([, command]) => command.type === "prompt")?.[1]).toMatchObject({
			streamingBehavior: "steer",
		});
	});

	describe("the full pictures of a held message", () => {
		const copy = { type: "image" as const, mimeType: "image/jpeg", data: "AQ==" };
		const sentPaths = () =>
			commandForTab.mock.calls.flatMap(([, command]) =>
				command.type === "prompt" ? [command.images?.map(image => image.path)] : [],
			);

		it("go with it by path, one that landed before a reload too", async () => {
			const first = await page();
			const landed = Promise.withResolvers<string | undefined>();
			first.holdMessage(first.tab, { text: "look", images: [copy, copy] }, [undefined, landed.promise]);
			landed.resolve("/up/b.png");
			await vi.waitFor(() =>
				expect(first.useOutboxStore.getState().items[0]?.send).toMatchObject({
					images: [copy, { ...copy, path: "/up/b.png" }],
				}),
			);
			const second = await page();
			setLink("open");
			stop = second.installOutboxDelivery();
			await vi.waitFor(() => expect(second.useOutboxStore.getState().items).toEqual([]));
			expect(sentPaths()).toEqual([[undefined, "/up/b.png"]]);
		});

		it("name a message too large for the browser's store without losing it or bringing a sent one back", async () => {
			const { holdMessage, installOutboxDelivery, useOutboxStore, tab } = await page();
			holdMessage(tab, { text: "sent by another window", images: [] });
			holdMessage(tab, { text: "small", images: [] });
			const setItem = vi.spyOn(localStorage, "setItem").mockImplementation((key, value) => {
				if (value.length > 1000) throw new DOMException("full", "QuotaExceededError");
				stored.set(key, value);
			});
			onTestFinished(() => setItem.mockRestore());
			const landed = Promise.withResolvers<string | undefined>();
			const large = { ...copy, data: "A".repeat(2000) };
			holdMessage(tab, { text: "large", images: [large] }, [landed.promise]);
			const { items, patch, reload } = useOutboxStore.getState();
			const waiting = () =>
				useOutboxStore.getState().items.map(({ send }) => (send.kind === "message" ? send.text : send.kind));
			expect(useOutboxStore.getState().saved).toBe(false);

			landed.resolve("/up/large.png");
			await vi.waitFor(() =>
				expect(useOutboxStore.getState().items[2]?.send).toMatchObject({
					images: [{ ...large, path: "/up/large.png" }],
				}),
			);
			expect(waiting()).toEqual(["sent by another window", "small", "large"]);

			// Another window sends the first one, which this window had changed without being able to store that.
			patch(items[0].id, { tried: true });
			stored.set("omp.outbox.v1", JSON.stringify([items[1]]));
			reload();
			expect(waiting()).toEqual(["small", "large"]);

			setLink("open");
			stop = installOutboxDelivery();
			await vi.waitFor(() => expect(useOutboxStore.getState().items).toEqual([]));
			expect(sentPrompts().map(sent => sent.message)).toEqual(["small", "large"]);
			expect(sentPaths()).toEqual([[], ["/up/large.png"]]);
			expect(useOutboxStore.getState().saved).toBe(true);
			expect(stored.has("omp.outbox.v1")).toBe(false);
		});

		it("are waited for a while once the link is back, and hold no other session", async () => {
			vi.useFakeTimers();
			const { holdMessage, installOutboxDelivery, useOutboxStore, useTabsStore, tab } = await page();
			const other = { ...tab, id: "t2", sessionId: "s2" } as SessionTab;
			useTabsStore.setState({ tabs: [tab, other] });
			const landed = Promise.withResolvers<string | undefined>();
			holdMessage(tab, { text: "one", images: [copy] }, [landed.promise]);
			holdMessage(tab, { text: "two", images: [copy] }, [Promise.withResolvers<undefined>().promise]);
			holdMessage(other, { text: "elsewhere", images: [] });
			setLink("open");
			stop = installOutboxDelivery();
			await vi.advanceTimersByTimeAsync(5000);
			expect(sentPrompts().map(sent => sent.message)).toEqual(["elsewhere"]);
			landed.resolve("/up/a.png");
			await vi.advanceTimersByTimeAsync(0);
			expect(sentPrompts().map(sent => sent.message)).toEqual(["elsewhere", "one"]);
			// One that never lands costs its message a wait, not the message.
			await vi.advanceTimersByTimeAsync(34_000);
			expect(sentPrompts().map(sent => sent.message)).toEqual(["elsewhere", "one", "two"]);
			expect(sentPaths()).toEqual([[], ["/up/a.png"], [undefined]]);
			expect(useOutboxStore.getState().items).toEqual([]);
		});

		it("are sent again once the link that cut them is back, and a refused one is not", async () => {
			vi.useFakeTimers();
			const { overLink, useTabsStore, tab } = await page();
			const send = vi.fn(async () => "/up/a.png");
			send.mockRejectedValueOnce(new Error("Failed to fetch"));
			const kept = overLink(tab.id, send);
			await vi.advanceTimersByTimeAsync(60_000);
			expect(send).toHaveBeenCalledTimes(1);
			setLink("open");
			await expect(kept).resolves.toBe("/up/a.png");
			expect(linkListeners.size).toBe(0);

			// The link seems up, but the call says it was not.
			send.mockRejectedValueOnce({ ok: false, code: "remote_offline" });
			const again = overLink(tab.id, send);
			await vi.advanceTimersByTimeAsync(1000);
			await expect(again).resolves.toBe("/up/a.png");

			send.mockClear();
			const full = { ok: false, code: "disk_full" };
			send.mockRejectedValueOnce(full);
			await expect(overLink(tab.id, send)).rejects.toBe(full);
			expect(send).toHaveBeenCalledTimes(1);

			// A closed tab ends the wait.
			setLink("reconnecting");
			send.mockRejectedValueOnce(new Error("Failed to fetch"));
			const closed = expect(overLink(tab.id, send)).rejects.toThrow("Failed to fetch");
			await vi.advanceTimersByTimeAsync(0);
			useTabsStore.setState({ tabs: [] });
			await closed;
		});
	});

	it("keeps what waits across a reload, and a send a reload cut off waits again with the same id", async () => {
		const first = await page();
		first.holdMessage(first.tab, { text: "one", images: [] });
		first.holdMessage(first.tab, { text: "two", images: [] });
		const [id] = first.useOutboxStore.getState().items.map(item => item.id);
		if (!id) throw new Error("nothing held");
		first.useOutboxStore.getState().patch(id, { state: "sending" });

		const second = await page();
		expect(second.useOutboxStore.getState().items.map(item => [item.send, item.state])).toEqual([
			[{ kind: "message", text: "one", images: [] }, "held"],
			[{ kind: "message", text: "two", images: [] }, "held"],
		]);
		setLink("open");
		stop = second.installOutboxDelivery();
		await vi.waitFor(() => expect(second.useOutboxStore.getState().items).toEqual([]));
		expect(sentPrompts()[0]).toEqual({ message: "one", deliveryId: id });
	});

	it.each(["before", "after"])("never replays a held picture delivered %s the reply times out", async when => {
		vi.useFakeTimers();
		const { holdMessage, installOutboxDelivery, useOutboxStore, tab } = await page();
		const { sessionRuntimeStore } = await import("../stores/session-runtime-context");
		const { ensureTabRuntime } = await import("../stores/tab-runtime");
		ensureTabRuntime(tab.id);
		const messages = sessionRuntimeStore<MessagesStore>(tab.id, "messages")!;
		messages.getState().setSharedTab(true);
		const lost = Promise.withResolvers<RpcResponse>();
		commandForTab.mockReturnValueOnce(lost.promise);
		holdMessage(tab, { text: "[Image #1]", images: [{ type: "image", mimeType: "image/png", data: "AQ==" }] });
		setLink("open");
		stop = installOutboxDelivery();
		const request = commandForTab.mock.calls[0][1];
		if (request.type !== "prompt") throw new Error("missing prompt");
		const picture = { ...request.images![0], data: "Ag==", mimeType: "image/webp" };
		expect(picture.clientMessageId).toBe(request.deliveryId);
		const timeOut = () => lost.resolve({ ...ok, success: false, code: "rpc_delivery_unknown", error: "timeout" });
		if (when === "after") {
			timeOut();
			await vi.advanceTimersByTimeAsync(1900);
		}
		messages.getState().applyEvents([
			{
				type: "message_end",
				message: { role: "user", content: [{ type: "text", text: request.message }, picture], timestamp: 1 },
			},
		]);
		await vi.advanceTimersByTimeAsync(0);
		expect(useOutboxStore.getState().items).toEqual([]);
		expect(messages.getState().liveMessages[0].fromOtherViewer).toBeUndefined();
		if (when === "before") timeOut();
		await vi.advanceTimersByTimeAsync(5000);
		expect(sentPrompts()).toHaveLength(1);
	});

	async function uploadPicture(retry = false, next?: string) {
		vi.useFakeTimers();
		const { holdMessage, installOutboxDelivery, useOutboxStore, tab } = await page();
		const { ensureTabRuntime } = await import("../stores/tab-runtime");
		const { createWebOmp } = await import("../web/shim");
		ensureTabRuntime(tab.id);
		const upload = Promise.withResolvers<Response>();
		const fetch = vi.fn((_url: string, _init?: RequestInit) => upload.promise);
		const first = Promise.withResolvers<RpcResponse>();
		const invoke = vi.fn(async () => ok);
		if (retry) {
			fetch.mockResolvedValueOnce(new Response(JSON.stringify({ path: "/up/first.png" })));
			invoke.mockReturnValueOnce(first.promise);
		}
		const { api } = createWebOmp({ fetch, transport: { invoke }, t: (key: string) => key } as unknown as ShimEnv);
		commandForTab.mockImplementation(async (id, command) =>
			command.type === "prompt" ? api.rpc.commandForTab(id, command) : ok,
		);
		holdMessage(tab, { text: "slow", images: [{ type: "image", data: "AQ==", mimeType: "image/png" }] });
		if (next) holdMessage(tab, { text: next, images: [] });
		const id = useOutboxStore.getState().items[0].id;
		setLink("open");
		stop = installOutboxDelivery();
		return { useOutboxStore, tab, upload, fetch, invoke, id, first };
	}

	it.each(["success", "refusal", "restart"])(
		"accepts a late RPC reply while the same outbox picture is uploading again (%s)",
		async outcome => {
			const { first, tab, id, fetch, invoke, upload, useOutboxStore } = await uploadPicture(true);
			await vi.advanceTimersByTimeAsync(30_000);
			expect(useOutboxStore.getState().items).toMatchObject([{ id, state: "held" }]);
			if (outcome === "restart") (await import("../stores/tab-runtime")).replaceTabRuntime(tab.id);
			await vi.advanceTimersByTimeAsync(2_000);
			expect(fetch).toHaveBeenCalledTimes(2);
			expect(invoke).toHaveBeenCalledTimes(1);
			const retry = fetch.mock.calls[1][1]?.signal;
			expect(retry?.aborted).toBe(false);
			first.resolve(ok);
			await vi.advanceTimersByTimeAsync(0);
			expect(retry?.aborted).toBe(true);
			expect(useOutboxStore.getState().items).toEqual([]);
			upload.resolve(
				outcome === "refusal"
					? new Response("{}", { status: 403 })
					: new Response(JSON.stringify({ path: "/up/retry.png" })),
			);
			await vi.advanceTimersByTimeAsync(35_000);
			expect(invoke).toHaveBeenCalledTimes(1);
			expect(useOutboxStore.getState().items).toEqual([]);
		},
	);

	it.each(["held", "failed"])("completes a %s outbox item on the first RPC's late success", async state => {
		const { first, id, fetch, invoke, upload, useOutboxStore } = await uploadPicture(true);
		await vi.advanceTimersByTimeAsync(30_000);
		if (state === "failed") {
			await vi.advanceTimersByTimeAsync(2_000);
			upload.resolve(new Response("{}", { status: 403 }));
			await vi.advanceTimersByTimeAsync(0);
		}
		expect(useOutboxStore.getState().items).toMatchObject([{ id, state }]);
		first.resolve(ok);
		await vi.advanceTimersByTimeAsync(35_000);
		expect(fetch).toHaveBeenCalledTimes(state === "held" ? 1 : 2);
		expect(invoke).toHaveBeenCalledTimes(1);
		expect(useOutboxStore.getState().items).toEqual([]);
	});

	it("immediately resumes the session when late success removes a failed upload ahead of another message", async () => {
		const { first, id, fetch, invoke, upload, useOutboxStore } = await uploadPicture(true, "next");
		const nextId = useOutboxStore.getState().items[1].id;
		await vi.advanceTimersByTimeAsync(32_000);
		upload.resolve(new Response("{}", { status: 403 }));
		await vi.advanceTimersByTimeAsync(0);
		expect(useOutboxStore.getState().items).toMatchObject([
			{ id, state: "failed" },
			{ id: nextId, state: "held" },
		]);
		expect(invoke).toHaveBeenCalledTimes(1);
		first.resolve(ok);
		await vi.advanceTimersByTimeAsync(0);
		expect(useOutboxStore.getState().items).toEqual([]);
		expect(sentPrompts().at(-1)).toEqual({ message: "next", deliveryId: nextId });
		await vi.advanceTimersByTimeAsync(35_000);
		expect(fetch).toHaveBeenCalledTimes(2);
		expect(invoke).toHaveBeenCalledTimes(2);
	});

	it("accepts a replayed chip only once it identifies the picture from the previous attempt", async () => {
		const { tab, id, fetch, invoke, upload, useOutboxStore } = await uploadPicture(true);
		const { sessionRuntimeStore } = await import("../stores/session-runtime-context");
		const queue = sessionRuntimeStore<QueueStore>(tab.id, "queue")!;
		await vi.advanceTimersByTimeAsync(30_000);
		const chip = { id: "chip", text: "slow", editable: true, timestamp: 1 };
		queue.getState().setFromFrame({ steering: [chip], followUp: [] });
		await vi.advanceTimersByTimeAsync(2_000);
		expect(fetch).toHaveBeenCalledTimes(2);
		const images = [{ type: "image" as const, data: "Ag==", mimeType: "image/webp", clientMessageId: id }];
		queue.getState().setFromFrame({ steering: [{ ...chip, images }], followUp: [] });
		await vi.advanceTimersByTimeAsync(0);
		expect(fetch.mock.calls[1][1]?.signal?.aborted).toBe(true);
		upload.resolve(new Response(JSON.stringify({ path: "/up/retry.png" })));
		await vi.advanceTimersByTimeAsync(35_000);
		expect(invoke).toHaveBeenCalledTimes(1);
		expect(useOutboxStore.getState().items).toEqual([]);
	});

	it.each(["omitted", "empty", "no id"])("ignores a matching caption during upload (images %s)", async shape => {
		const { tab, id, fetch, invoke, upload, useOutboxStore } = await uploadPicture();
		const { sessionRuntimeStore } = await import("../stores/session-runtime-context");
		const queue = sessionRuntimeStore<QueueStore>(tab.id, "queue")!;
		const images = shape === "no id" ? [{ type: "image" as const, data: "AQ==", mimeType: "image/png" }] : [];
		queue.getState().setFromFrame({
			steering: [
				{ id: "other", text: "slow", editable: true, timestamp: 1, ...(shape !== "omitted" && { images }) },
			],
			followUp: [],
		});
		await vi.advanceTimersByTimeAsync(0);
		expect(fetch.mock.calls[0][1]?.signal?.aborted).toBe(false);
		expect(useOutboxStore.getState().items).toMatchObject([{ id, state: "sending" }]);
		expect(invoke).not.toHaveBeenCalled();
		upload.resolve(new Response(JSON.stringify({ path: "/up/slow.png" })));
		await vi.advanceTimersByTimeAsync(35_000);
		expect(invoke).toHaveBeenCalledTimes(1);
		expect(useOutboxStore.getState().items).toEqual([]);
		expect(queue.getState().steering[0].images).toEqual(shape === "omitted" ? undefined : images);
	});

	it("keeps one outbox upload in flight through multiple retry intervals and dispatches once", async () => {
		const { id, fetch, invoke, upload, useOutboxStore } = await uploadPicture();
		await vi.advanceTimersByTimeAsync(65_000);
		expect(fetch).toHaveBeenCalledTimes(1);
		expect(invoke).not.toHaveBeenCalled();
		expect(useOutboxStore.getState().items).toMatchObject([{ id, state: "sending" }]);
		upload.resolve(new Response(JSON.stringify({ path: "/up/slow.png" })));
		await vi.advanceTimersByTimeAsync(35_000);
		expect(sentPrompts()).toEqual([{ message: "slow", deliveryId: id }]);
		expect(invoke).toHaveBeenCalledTimes(1);
		expect(useOutboxStore.getState().items).toEqual([]);
	});

	it.each([false, true])(
		"stops a retry when the queue identifies the converted picture (restart %s)",
		async restart => {
			vi.useFakeTimers();
			const { holdMessage, installOutboxDelivery, useOutboxStore, tab } = await page();
			const { sessionRuntimeStore } = await import("../stores/session-runtime-context");
			const { ensureTabRuntime, replaceTabRuntime } = await import("../stores/tab-runtime");
			ensureTabRuntime(tab.id);
			commandForTab.mockResolvedValueOnce({ ...ok, success: false, code: "rpc_delivery_unknown", error: "timeout" });
			holdMessage(tab, { text: "same", images: [{ type: "image", data: "AQ==", mimeType: "image/avif" }] });
			const id = useOutboxStore.getState().items[0].id;
			setLink("open");
			stop = installOutboxDelivery();
			await vi.advanceTimersByTimeAsync(1900);
			if (restart) replaceTabRuntime(tab.id);
			const queue = sessionRuntimeStore<QueueStore>(tab.id, "queue")!;
			const chip = (clientMessageId: string) => ({
				id: `chip-${clientMessageId}`,
				text: "same",
				editable: true,
				timestamp: 1,
				images: [{ type: "image" as const, data: "Ag==", mimeType: "image/png", clientMessageId }],
			});
			queue.getState().setFromFrame({ steering: [chip("other")], followUp: [] });
			await vi.advanceTimersByTimeAsync(0);
			expect(useOutboxStore.getState().items).toHaveLength(1);
			queue.getState().setFromFrame({ steering: [chip("other"), chip(id)], followUp: [] });
			await vi.advanceTimersByTimeAsync(3000);
			expect(sentPrompts()).toHaveLength(1);
			expect(useOutboxStore.getState().items).toEqual([]);
		},
	);

	it.each(["rpc_delivery_unknown", "busy"])("retries %s with the same id", async code => {
		vi.useFakeTimers();
		const { holdMessage, installOutboxDelivery, useOutboxStore, tab } = await page();
		holdMessage(tab, { text: "cut", images: [] });
		holdMessage(tab, { text: "refused", images: [] });
		holdMessage(tab, { text: "after", images: [] });
		// The first prompt needs one retry; the second needs the person to intervene.
		let cutTries = 0;
		let refusing = true;
		commandForTab.mockImplementation(async (_tabId, command) => {
			if (command.type !== "prompt") return ok;
			if (command.message === "cut" && cutTries++ === 0) return { ...ok, success: false, code, error: code };
			if (command.message === "refused" && refusing) return { ...ok, success: false, error: "no model" };
			return ok;
		});
		setLink("open");
		stop = installOutboxDelivery();
		// waitFor sleeps between polls even with a fake clock. Drive the retry itself,
		// checking that the first failure doesn't immediately resend the prompt.
		await vi.advanceTimersByTimeAsync(1999);
		expect(sentPrompts().map(prompt => prompt.message)).toEqual(["cut"]);
		await vi.advanceTimersByTimeAsync(1);
		expect(useOutboxStore.getState().items.map(item => [item.state, item.error])).toEqual([
			["failed", "no model"],
			["held", undefined],
		]);
		const prompts = sentPrompts();
		expect(prompts.map(prompt => prompt?.message)).toEqual(["cut", "cut", "refused"]);
		expect(prompts[0]?.deliveryId).toBe(prompts[1]?.deliveryId);

		const refused = useOutboxStore.getState().items[0];
		if (!refused) throw new Error("the refused message is gone");
		refusing = false;
		useOutboxStore.getState().patch(refused.id, { state: "held", error: undefined });
		await vi.advanceTimersByTimeAsync(0);
		expect(useOutboxStore.getState().items).toEqual([]);
		expect(sentPrompts().map(prompt => prompt?.message)).toEqual(["cut", "cut", "refused", "refused", "after"]);
	});

	it("never sends an answer to a question that closed meanwhile, and says so", async () => {
		vi.useFakeTimers();
		const { holdAnswer, installOutboxDelivery, useOutboxStore, useToastStore, translate, tab } = await page();
		const request: ExtensionUIRequest = {
			type: "extension_ui_request",
			id: "ask-1",
			method: "confirm",
			title: "Deploy?",
			message: "Deploy now?",
		};
		const { sessionRuntimeStore } = await import("../stores/session-runtime-context");
		const { ensureTabRuntime } = await import("../stores/tab-runtime");
		ensureTabRuntime(tab.id);
		sessionRuntimeStore<ExtensionUiStore>(tab.id, "extensionUi")?.getState().pushRequest(request);
		holdAnswer(tab, { type: "extension_ui_response", id: "ask-1", confirmed: true });
		const summary = translate("common.yes");
		expect(useOutboxStore.getState().items[0]?.send).toMatchObject({ kind: "answer", request, summary });

		setLink("open");
		stop = installOutboxDelivery();
		await vi.advanceTimersByTimeAsync(2000);
		expect(useOutboxStore.getState().items[0]?.misses).toBe(2);
		await vi.advanceTimersByTimeAsync(2000);
		expect(openRequests).toHaveBeenCalledTimes(3);
		expect(useOutboxStore.getState().items).toEqual([]);
		expect(respondExtensionUi).not.toHaveBeenCalled();
		expect(useToastStore.getState().toasts.map(toast => toast.message)).toEqual([
			translate("outbox.answerClosed", { summary }),
		]);
	});

	it("keeps the submitted form intact without showing field names or values in its outbox preview", async () => {
		const { holdAnswer, useOutboxStore, translate, tab } = await page();
		const response = { type: "extension_ui_response" as const, id: "form", data: { hidden: "private", note: "" } };
		holdAnswer(tab, response);
		expect(useOutboxStore.getState().items[0]?.send).toMatchObject({
			kind: "answer",
			response,
			summary: translate("outbox.formAnswer"),
		});
	});

	it("sends an answer whose question is still open to the process that asked", async () => {
		const { holdAnswer, installOutboxDelivery, useOutboxStore, tab } = await page();
		const response = { type: "extension_ui_response" as const, id: "ask-2", value: "Staging" };
		holdAnswer(tab, response);
		setLink("open");
		stop = installOutboxDelivery();
		await vi.waitFor(() => expect(useOutboxStore.getState().items).toEqual([]));
		expect(respondExtensionUi).toHaveBeenCalledWith(response, "t1");
	});
});
