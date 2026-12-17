/**
 * A view reads the session targets it draws, never the whole store: this computer's sidebar re-renders for none of a
 * paired host's answers (and the reverse), and the work board's head for none of another row's.
 */
import { parseHTML } from "linkedom";
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, expect, it } from "vitest";
import type { SessionTarget } from "../../shared/session-target";
import { I18nProvider } from "../lib/i18n";
import {
	resetSessionTargetsForTest,
	type SessionTargetMaps,
	targetKey,
	useSessionTargetOf,
	useSessionTargets,
	useSessionTargetsOn,
} from "./session-targets";

const { document, window } = parseHTML("<html><body></body></html>");
const globals = globalThis as Record<string, unknown>;
globals.document = document;
globals.window = window;
globals.IS_REACT_ACT_ENVIRONMENT = true;

const target = (branch: string, root = "/repo/app"): SessionTarget => ({
	path: root,
	repository: { root, name: "app" },
	head: { kind: "branch", name: branch },
});
const seen: Record<string, SessionTargetMaps[]> = {};
let root: Root;

function record(view: string, maps: SessionTargetMaps): null {
	seen[view] = [...(seen[view] ?? []), maps];
	return null;
}

function Computer({ device }: { device: string | undefined }) {
	return record(device ?? "local", useSessionTargetsOn(device));
}

function Board({ sessionPath }: { sessionPath: string | undefined }) {
	return record("board", useSessionTargetOf(undefined, sessionPath));
}

function land(device: string | undefined, path: string, value: SessionTarget | null): Promise<void> {
	return act(async () => {
		useSessionTargets.setState(state => ({ targets: { ...state.targets, [targetKey(device, path)]: value } }));
	});
}

beforeEach(async () => {
	for (const key of Object.keys(seen)) delete seen[key];
	useSessionTargets.setState({
		targets: { [targetKey(undefined, "/s/a")]: target("main"), [targetKey("host", "/s/h")]: target("main") },
		artworks: { [targetKey(undefined, "/repo/app")]: { src: "data:image/png;base64,AAAA", source: "owner" } },
	});
	root = createRoot(document.createElement("div") as unknown as Element);
	await act(async () => {
		root.render(
			<I18nProvider>
				<Computer device={undefined} />
				<Computer device="host" />
				<Board sessionPath="/s/a" />
				<Board sessionPath={undefined} />
			</I18nProvider>,
		);
	});
});

afterEach(async () => {
	await act(async () => root.unmount());
	resetSessionTargetsForTest();
});

it("re-renders a computer's rows only for that computer's answers", async () => {
	expect(seen.local).toHaveLength(1);
	expect(Object.keys(seen.local?.[0]?.targets ?? {})).toEqual([targetKey(undefined, "/s/a")]);
	expect(Object.keys(seen.host?.[0]?.artworks ?? {})).toEqual([]);
	await land("host", "/s/h", target("feature"));
	expect(seen.local).toHaveLength(1);
	expect(seen.host).toHaveLength(2);
	await land(undefined, "/s/b", target("other"));
	expect(seen.local).toHaveLength(2);
	expect(seen.host).toHaveLength(2);
	// The store's own entries: `resolveRowTarget` reads them as it read the whole store.
	expect(seen.local?.[1]?.targets[targetKey(undefined, "/s/b")]).toBe(
		useSessionTargets.getState().targets[targetKey(undefined, "/s/b")],
	);
});

it("re-renders the board's head only for its own session's answer and picture", async () => {
	// Two boards: the one with a session and the one without (a tab before its first run).
	expect(seen.board).toHaveLength(2);
	expect(Object.keys(seen.board?.[0]?.artworks ?? {})).toEqual([targetKey(undefined, "/repo/app")]);
	expect(seen.board?.[1]).toEqual({ targets: {}, artworks: {} });
	await land(undefined, "/s/b", target("other"));
	await land("host", "/s/a", target("other"));
	expect(seen.board).toHaveLength(2);
	await land(undefined, "/s/a", target("feature"));
	expect(seen.board).toHaveLength(3);
	expect(seen.board?.[2]?.targets[targetKey(undefined, "/s/a")]?.head).toEqual({ kind: "branch", name: "feature" });
});
