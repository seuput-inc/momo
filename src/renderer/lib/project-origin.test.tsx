/**
 * `useProjectNames` under the sidebar's `version` (its session list, new on every `sessions:changed`): a burst of
 * changes asks main about the known linked worktrees once a wait, never once a change, and an answer that says what
 * was already known re-renders nothing (Windows, 70 worktrees: the renderer kept a core busy and itself at 0.2 to 0.7
 * of a core while idle).
 */
import { parseHTML } from "linkedom";
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import type { ProjectOrigin } from "../../shared/project-origin";
import { RECHECK_MS, useProjectOrigins } from "../stores/project-origins";
import { I18nProvider } from "./i18n";
import { useProjectNames } from "./project-origin";

const { document, window } = parseHTML("<html><body></body></html>");
const globals = globalThis as Record<string, unknown>;
globals.document = document;
globals.window = window;
globals.IS_REACT_ACT_ENVIRONMENT = true;

const ORIGIN: ProjectOrigin = {
	project: "app",
	root: "/repo/app",
	worktree: { kind: "agent", branch: "momo/agent/x", slug: "x" },
};
const get = vi.fn<(cwds: readonly string[]) => Promise<Record<string, ProjectOrigin | null>>>();
let renders = 0;
let root: Root;

function Names({ cwds, version }: { cwds: readonly string[]; version: unknown }) {
	const nameOf = useProjectNames(cwds, version);
	renders++;
	return <span>{cwds.map(cwd => nameOf(cwd).name).join(",")}</span>;
}

async function show(cwds: readonly string[], version: unknown): Promise<void> {
	await act(async () => {
		root.render(
			<I18nProvider>
				<Names cwds={cwds} version={version} />
			</I18nProvider>,
		);
	});
}

beforeEach(() => {
	vi.useFakeTimers();
	Object.assign(window, { omp: { projectOrigins: { get } } });
	root = createRoot(document.createElement("div") as unknown as Element);
	renders = 0;
});

afterEach(async () => {
	await act(async () => root.unmount());
	useProjectOrigins.getState().reset();
	get.mockReset();
	vi.useRealTimers();
});

it("asks about known worktrees once a wait while the session list keeps changing, and re-renders for no equal answer", async () => {
	const worktrees = Array.from({ length: 70 }, (_, index) => `/wt/w${index}`);
	get.mockImplementation(async cwds => Object.fromEntries(cwds.map(cwd => [cwd, structuredClone(ORIGIN)])));
	await show(worktrees, []);
	await act(() => vi.advanceTimersByTimeAsync(0));
	expect(get).toHaveBeenCalledTimes(1);
	const answered = renders;
	// 40 `sessions:changed` 300 ms apart while agents work: each a new session list.
	for (let change = 0; change < 40; change++) {
		await show(worktrees, [change]);
		await act(() => vi.advanceTimersByTimeAsync(300));
	}
	expect(get).toHaveBeenCalledTimes(1);
	// The wait ends: one ask about all of them, whose equal answer renders nothing more than the changes did.
	await act(() => vi.advanceTimersByTimeAsync(RECHECK_MS));
	expect(get).toHaveBeenCalledTimes(2);
	expect(get.mock.calls[1]?.[0]).toEqual(worktrees);
	expect(renders).toBe(answered + 40);
});
