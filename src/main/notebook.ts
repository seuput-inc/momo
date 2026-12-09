/**
 * `notebook:request` (unit 5, F03), forwarded here by the core's fs port: the notebook is resolved for the calling
 * tab and its kernel kept to the page and tab that started it (`<sender>:<tabId>`), then the core runs it
 * (`notebook.*`, `crates/base/src/notebook`). A kernel goes with its view (the view stops it), with its page (the page's
 * `destroyed`) and with its tab (`onTabReleased`). A paired host's tab runs no kernel here.
 */
import path from "node:path";
import type { NotebookFailure, NotebookOperation, NotebookResult } from "../shared/notebook-types";
import { CoreError, core } from "./core/process";
import type { SidecarPool } from "./sidecar-pool";
import type { IpcSender } from "./web/ipc-registry";
import { resolveWithin } from "./workspace-fs";

/** A cell's code at most (the core holds the same bound). */
const CODE_MAX_BYTES = 4 * 1024 * 1024;
const POLL_MAX_WAIT_MS = 1000;

const CORE_FAILURES: Record<string, NotebookFailure> = {
	notebook_no_python: "no_python",
	notebook_limit: "limit",
	notebook_not_found: "not_found",
	notebook_not_ready: "not_ready",
	notebook_code_too_large: "too_large",
};

function failure(code: NotebookFailure, error: string): NotebookResult {
	return { ok: false, code, error };
}

const isId = (value: unknown): value is string => typeof value === "string" && /^nb-[0-9a-f]{24}$/.test(value);
const isCount = (value: unknown): value is number =>
	typeof value === "number" && Number.isSafeInteger(value) && value >= 0;

export function validNotebookOperation(value: unknown): value is NotebookOperation {
	if (typeof value !== "object" || value === null) return false;
	const op = value as Record<string, unknown>;
	switch (op.action) {
		case "start":
			return typeof op.path === "string" && op.path.length > 0 && op.path.length < 4096;
		case "execute":
			return (
				isId(op.id) &&
				isCount(op.run) &&
				typeof op.code === "string" &&
				Buffer.byteLength(op.code) <= CODE_MAX_BYTES
			);
		case "interrupt":
		case "stop":
			return isId(op.id);
		case "poll":
			return isId(op.id) && isCount(op.after) && isCount(op.waitMs);
		default:
			return false;
	}
}

/**
 * The notebook `rel` names for a tab whose folder is `root`, and the folder a virtual environment is looked for in:
 * the tab's folder for a notebook inside it, the notebook's own for one outside (an absolute path the person opened).
 * No tab of this computer (`root` null: no such tab, a paired host's, a page with no window) runs no kernel.
 */
export function notebookPlace(root: string | null, rel: string): { root: string; path: string } | null {
	if (!root) return null;
	if (path.isAbsolute(rel)) {
		const abs = path.normalize(rel);
		return resolveWithin(root, abs) ? { root, path: abs } : { root: path.dirname(abs), path: abs };
	}
	const abs = resolveWithin(root, rel.replace(/\\/g, "/"));
	return abs ? { root, path: abs } : null;
}

async function ask(method: string, params: Record<string, unknown>): Promise<NotebookResult> {
	try {
		const answer = await core().call<Record<string, unknown>>(method, params);
		return { ok: true, ...answer.result } as NotebookResult;
	} catch (error) {
		const message = error instanceof Error ? error.message : String(error);
		const code = error instanceof CoreError ? CORE_FAILURES[error.code] : undefined;
		return failure(code ?? "failed", message);
	}
}

export interface NotebookIpc {
	request(
		sender: IpcSender,
		tabId: unknown,
		operation: unknown,
		place: { root: string | null; remote: boolean },
	): Promise<NotebookResult>;
}

export function createNotebookIpc(pool: Pick<SidecarPool, "onTabReleased">): NotebookIpc {
	const owners = new Set<string>();
	/** Pages whose end is watched: one listener each, however often their tabs start kernels. */
	const pages = new Set<IpcSender["id"]>();
	const stopOwner = (owner: string) => {
		owners.delete(owner);
		void core()
			.call("notebook.stopOwner", { owner })
			.catch(() => {});
	};
	const released = pool.onTabReleased;
	pool.onTabReleased = (tabId, exited) => {
		for (const owner of [...owners]) if (owner.endsWith(`:${tabId}`)) stopOwner(owner);
		released?.(tabId, exited);
	};
	return {
		async request(sender, tabId, operation, place) {
			if (typeof tabId !== "string" || !tabId || !validNotebookOperation(operation))
				return failure("invalid", "Invalid notebook request");
			if (place.remote) return failure("remote", "Notebooks run only on this computer");
			const owner = `${sender.id}:${tabId}`;
			switch (operation.action) {
				case "start": {
					const where = notebookPlace(place.root, operation.path);
					if (!where) return failure("no_workspace", "The notebook is not in this tab's folder");
					owners.add(owner);
					if (!pages.has(sender.id)) {
						pages.add(sender.id);
						sender.once("destroyed", () => {
							pages.delete(sender.id);
							for (const each of [...owners]) if (each.startsWith(`${sender.id}:`)) stopOwner(each);
						});
					}
					// The core looks for Python on its spawn PATH (the login shell's, the registry's on Windows).
					return ask("notebook.start", { owner, root: where.root, path: where.path });
				}
				case "execute":
					return ask("notebook.execute", { owner, id: operation.id, run: operation.run, code: operation.code });
				case "interrupt":
					return ask("notebook.interrupt", { owner, id: operation.id });
				case "stop":
					return ask("notebook.stop", { owner, id: operation.id });
				case "poll":
					return ask("notebook.poll", {
						owner,
						id: operation.id,
						after: operation.after,
						waitMs: Math.min(operation.waitMs, POLL_MAX_WAIT_MS),
					});
			}
		},
	};
}
