import { afterEach, expect, it, vi } from "vitest";
import type { CliToolsState } from "../../shared/cli-tools";
import { useCliToolsStore } from "./cli-tools";

afterEach(() => {
	useCliToolsStore.getState().reset();
	vi.unstubAllGlobals();
});

it("keeps newer CLI pushes when an initial read or an action replies with its previous snapshot", async () => {
	const read = Promise.withResolvers<CliToolsState>();
	const update = Promise.withResolvers<CliToolsState>();
	let publish: ((state: CliToolsState) => void) | undefined;
	vi.stubGlobal("window", {
		omp: {
			cliTools: {
				getState: () => read.promise,
				update: () => update.promise,
				onState: (listener: (state: CliToolsState) => void) => {
					publish = listener;
					return () => {
						publish = undefined;
					};
				},
			},
		},
	});
	const previous = { tools: [], autoUpdate: true };
	const latest = { tools: [], autoUpdate: false };
	const store = useCliToolsStore.getState();
	const loading = store.load();
	publish?.(latest);
	read.resolve(previous);
	await loading;
	expect(useCliToolsStore.getState().state).toBe(latest);

	const updating = store.run("update", "codex");
	const finished = { ...latest };
	publish?.(finished);
	update.resolve(previous);
	await updating;
	expect(useCliToolsStore.getState().state).toBe(finished);
});

it("follows a tool preference written from another window or a paired computer", async () => {
	let changed: ((payload: { key: string }) => void) | undefined;
	const off = vi.fn();
	const getState = vi
		.fn<() => Promise<CliToolsState>>()
		.mockResolvedValueOnce({ tools: [], autoUpdate: true })
		.mockResolvedValue({ tools: [], autoUpdate: false });
	vi.stubGlobal("window", {
		omp: {
			cliTools: { getState, onState: () => () => {} },
			prefs: {
				onChanged: (listener: (payload: { key: string }) => void) => {
					changed = listener;
					return off;
				},
			},
		},
	});
	await useCliToolsStore.getState().load();
	changed?.({ key: "themeName" });
	expect(getState).toHaveBeenCalledTimes(1);
	changed?.({ key: "toolsAutoUpdate" });
	await Promise.resolve();
	expect(useCliToolsStore.getState().state?.autoUpdate).toBe(false);
	useCliToolsStore.getState().reset();
	expect(off).toHaveBeenCalledOnce();
});
