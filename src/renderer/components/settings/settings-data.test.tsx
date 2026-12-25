/**
 * useSettingsDataLoader: a refresh that config_update started before the user's own save cannot put the old value
 * back when it answers after the save.
 */
import { parseHTML } from "linkedom";
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, describe, expect, it } from "vitest";
import { createSessionRpcClient } from "../../../shared/rpc-client";
import type { RpcCommand, RpcResponse } from "../../../shared/rpc-types";
import { I18nProvider } from "../../lib/i18n";
import { useSessionStore } from "../../stores/session";
import { useTabsStore } from "../../stores/tabs";
import { flushTimeout as settle } from "../../test-support/clock";
import { type SettingsData, useSettingsDataLoader } from "./settings-data";

const { document, window, Event, HTMLElement, Node } = parseHTML("<html><body></body></html>");
Object.assign(globalThis as Record<string, unknown>, {
	document,
	window,
	Event,
	HTMLElement,
	Node,
	IS_REACT_ACT_ENVIRONMENT: true,
});

let root: Root | undefined;

afterEach(async () => {
	if (root) await act(async () => root?.unmount());
	root = undefined;
	useTabsStore.getState().reset();
	useSessionStore.getState().reset();
});

const PATH = "compaction.reserveTokens";
const response = (command: string, data: unknown): RpcResponse => ({ type: "response", command, success: true, data });

describe("useSettingsDataLoader", () => {
	it("locks a switched tab until its values arrive and rejects old saves, config pushes and reads", async () => {
		const first = Promise.withResolvers<RpcResponse>();
		const second = Promise.withResolvers<RpcResponse>();
		const third = Promise.withResolvers<RpcResponse>();
		const stale = Promise.withResolvers<RpcResponse>();
		const revisit = Promise.withResolvers<RpcResponse>();
		const reads = [first, second, third, stale, revisit];
		let push: () => void = () => {};
		const rpc = createSessionRpcClient(async command => {
			if (command.type === "get_settings_schema")
				return response(command.type, { tabs: [], entries: [{ path: PATH, value: 0 }] });
			return reads.shift()!.promise;
		});
		Object.assign(window, {
			omp: {
				rpc,
				events: {
					onConfigUpdate: (listener: () => void) => {
						push = listener;
						return () => {};
					},
				},
			},
		});
		useSessionStore.setState({ status: "ready" });
		useTabsStore.setState({ activeTabId: "first" });
		let data!: SettingsData;
		function Probe() {
			data = useSettingsDataLoader();
			return null;
		}
		root = createRoot(document.createElement("div"));
		await act(async () =>
			root?.render(
				<I18nProvider>
					<Probe />
				</I18nProvider>,
			),
		);
		const settings = (value: number) =>
			response("get_settings", { values: { [PATH]: value }, advisorActive: value === 1 });
		await act(async () => first.resolve(settings(1)));
		expect(data.values[PATH]).toBe(1);
		const saveFirst = data.onCommitted;
		await act(async () => push());
		await act(async () => useTabsStore.setState({ activeTabId: "second" }));
		expect(data).toMatchObject({ schema: null, values: {}, loadState: "loading", advisorActive: undefined });
		await act(async () => third.resolve(settings(2)));
		await act(async () => {
			saveFirst(PATH, 99);
			second.resolve(settings(1));
		});
		expect(data.loadState).toBe("ready");
		expect(data.values[PATH]).toBe(2);
		expect(data.advisorActive).toBe(false);

		await act(async () => useTabsStore.setState({ activeTabId: "third" }));
		await act(async () => useTabsStore.setState({ activeTabId: "first" }));
		expect(data.loadState).toBe("loading");
		expect(data.schema).toBeNull();
		await act(async () => revisit.resolve(settings(4)));
		await act(async () => {
			stale.resolve(settings(3));
			saveFirst(PATH, 100);
		});
		expect(data.values[PATH]).toBe(4);
	});

	it("ignores a refresh that answers after the user's own save", async () => {
		let stored = 8192;
		const held: Array<() => void> = [];
		let holdReads = false;
		const configListeners: Array<() => void> = [];
		const rpc = createSessionRpcClient(async (command: RpcCommand): Promise<RpcResponse> => {
			if (command.type === "get_settings_schema")
				return response(command.type, {
					tabs: ["context"],
					entries: [{ path: PATH, type: "number", value: stored, default: 16_384, tab: "context" }],
				});
			if (command.type === "get_settings") {
				const value = stored;
				const answer = response(command.type, { values: { [PATH]: value } });
				if (!holdReads) return answer;
				const { promise, resolve } = Promise.withResolvers<RpcResponse>();
				held.push(() => resolve(answer));
				return promise;
			}
			return response(command.type, {});
		});
		Object.assign(window, {
			omp: {
				rpc,
				events: {
					onConfigUpdate: (listener: () => void) => {
						configListeners.push(listener);
						return () => {};
					},
				},
			},
		});
		useSessionStore.setState({ status: "ready" });
		let data: SettingsData | undefined;
		function Probe() {
			data = useSettingsDataLoader();
			return null;
		}
		const container = document.createElement("div");
		root = createRoot(container);
		await act(async () =>
			root?.render(
				<I18nProvider>
					<Probe />
				</I18nProvider>,
			),
		);
		await settle();
		expect(data?.values[PATH]).toBe(8192);

		// Another client edits the config: the page re-reads, and that read is slow (it saw 8192).
		holdReads = true;
		await act(async () => {
			for (const listener of configListeners) listener();
		});
		// Meanwhile the user saves 12345 here.
		stored = 12345;
		await act(async () => data?.onCommitted(PATH, 12345));
		expect(data?.values[PATH]).toBe(12345);
		// The old read lands: it must not undo the save.
		await act(async () => {
			for (const answer of held.splice(0)) answer();
		});
		await settle();
		expect(data?.values[PATH]).toBe(12345);
	});

	it.each(["claude_code", "antigravity"])(
		"loads a %s tab's empty omp settings as ready, not as the lane's refusal",
		async () => {
			// A provider CLI tab on a computer without omp tabs: its host answers no omp settings (main/local/agent-host.ts).
			const rpc = createSessionRpcClient(async (command: RpcCommand): Promise<RpcResponse> => {
				if (command.type === "get_settings_schema") return response(command.type, { entries: [], tabs: [] });
				if (command.type === "get_settings") return response(command.type, { values: {} });
				return { type: "response", command: command.type, success: false, error: "unexpected" };
			});
			Object.assign(window, { omp: { rpc, events: { onConfigUpdate: () => () => {} } } });
			useSessionStore.setState({ status: "ready" });
			let data: SettingsData | undefined;
			function Probe() {
				data = useSettingsDataLoader();
				return null;
			}
			root = createRoot(document.createElement("div"));
			await act(async () =>
				root?.render(
					<I18nProvider>
						<Probe />
					</I18nProvider>,
				),
			);
			await settle();
			expect(data?.loadState).toBe("ready");
			expect(data?.loadError).toBeNull();
			expect(data?.schema).toEqual({ entries: [], tabs: [] });
		},
	);

	it("keeps where a setting is set from when a slow first read answers after the user's own save (#1040)", async () => {
		const slow: Array<() => void> = [];
		let hold = false;
		const rpc = createSessionRpcClient(async (command: RpcCommand): Promise<RpcResponse> => {
			const answer =
				command.type === "get_settings_schema"
					? response(command.type, {
							tabs: [],
							entries: [{ path: PATH, value: 1, provenance: { layers: ["global"], globalValue: 1 } }],
						})
					: response(command.type, { values: { [PATH]: 1 } });
			if (!hold) return answer;
			const { promise, resolve } = Promise.withResolvers<RpcResponse>();
			slow.push(() => resolve(answer));
			return promise;
		});
		Object.assign(window, { omp: { rpc, events: { onConfigUpdate: () => () => {} } } });
		useSessionStore.setState({ status: "ready" });
		let data!: SettingsData;
		function Probe() {
			data = useSettingsDataLoader();
			return null;
		}
		root = createRoot(document.createElement("div"));
		await act(async () =>
			root?.render(
				<I18nProvider>
					<Probe />
				</I18nProvider>,
			),
		);
		await settle();
		const provenance = data.schema?.entries[0]?.provenance;
		expect(provenance).toMatchObject({ globalValue: 1 });

		hold = true;
		await act(async () => data.retry());
		await act(async () => data.onCommitted(PATH, 2));
		await act(async () => {
			for (const answer of slow.splice(0)) answer();
		});
		expect(data.values[PATH]).toBe(2);
		// The same object: a new one tells the writer to forget the provenance its own save brought.
		expect(data.schema?.entries[0]?.provenance).toBe(provenance);
	});
});
