import path from "node:path";
import { describe, expect, it, vi } from "vitest";

const call = vi.fn(async (_method: string, _params: unknown) => ({ result: { id: "nb-000000000000000000000001" } }));
vi.mock("./core/process", () => ({
	core: () => ({ call }),
	CoreError: class CoreError extends Error {
		constructor(
			readonly code: string,
			message: string,
		) {
			super(message);
		}
	},
}));

const { createNotebookIpc, notebookPlace, validNotebookOperation } = await import("./notebook");

const ID = "nb-000000000000000000000001";

describe("notebook requests", () => {
	it("takes only the operations a view sends", () => {
		expect(validNotebookOperation({ action: "start", path: "a.ipynb" })).toBe(true);
		expect(validNotebookOperation({ action: "execute", id: ID, run: 1, code: "1+1" })).toBe(true);
		expect(validNotebookOperation({ action: "poll", id: ID, after: 0, waitMs: 1000 })).toBe(true);
		expect(validNotebookOperation({ action: "execute", id: "../x", run: 1, code: "" })).toBe(false);
		expect(validNotebookOperation({ action: "poll", id: ID, after: -1, waitMs: 0 })).toBe(false);
		expect(validNotebookOperation({ action: "shell", id: ID })).toBe(false);
		expect(validNotebookOperation({ action: "start", path: "" })).toBe(false);
	});

	it("keeps a relative notebook inside the tab's folder", () => {
		const root = path.resolve("/work/project");
		expect(notebookPlace(root, "nb/a.ipynb")).toEqual({ root, path: path.join(root, "nb/a.ipynb") });
		expect(notebookPlace(root, "../other/a.ipynb")).toBeNull();
		expect(notebookPlace(null, "a.ipynb")).toBeNull();
		// An absolute notebook outside the folder looks for its environment beside itself.
		const outside = path.resolve("/elsewhere/b.ipynb");
		expect(notebookPlace(root, outside)).toEqual({ root: path.dirname(outside), path: outside });
	});

	it("starts a kernel for the page and tab, runs nothing for a paired host's tab, and stops it with the tab", async () => {
		const pool: { onTabReleased: ((tabId: string, exited: Promise<void>) => void) | null } = { onTabReleased: null };
		const ipc = createNotebookIpc(pool as never);
		let destroyed: (() => void) | undefined;
		const sender = { id: 7, once: (_event: "destroyed", listener: () => void) => (destroyed = listener) };
		const root = path.resolve("/work/project");

		expect(
			await ipc.request(sender, "tab-1", { action: "start", path: "a.ipynb" }, { root, remote: true }),
		).toMatchObject({ ok: false, code: "remote" });
		expect(call).not.toHaveBeenCalled();

		const started = await ipc.request(sender, "tab-1", { action: "start", path: "a.ipynb" }, { root, remote: false });
		expect(started).toEqual({ ok: true, id: ID });
		expect(call).toHaveBeenLastCalledWith(
			"notebook.start",
			expect.objectContaining({ owner: "7:tab-1", root, path: path.join(root, "a.ipynb") }),
		);

		pool.onTabReleased?.("tab-1", Promise.resolve());
		expect(call).toHaveBeenLastCalledWith("notebook.stopOwner", { owner: "7:tab-1" });
		// Released once: the page's end later finds nothing more of it.
		call.mockClear();
		destroyed?.();
		expect(call).toHaveBeenCalledWith("notebook.stopOwner", { owner: "7:tab-1" });
	});
});
