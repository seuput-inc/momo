/**
 * `notebook:request` (unit 5, F03): the Files panel's notebook view runs its cells in a Jupyter kernel the core owns
 * (`crates/core/src/notebook`). One kernel per open notebook view; the view starts it, sends one cell at a time,
 * long-polls its frames, interrupts it and stops it when it closes.
 */

/** The kernel's frames as the bridge writes them (Jupyter's iopub messages), each output and `done` with its run. */
export type NotebookFrame =
	| { type: "stream"; run: number; content: { name?: string; text?: string } }
	| { type: "display_data" | "execute_result" | "update_display_data"; run: number; content: NotebookDataContent }
	| { type: "clear_output"; run: number; content: { wait?: boolean } }
	| { type: "error"; run: number; content: { ename?: string; evalue?: string; traceback?: string[] } }
	| { type: "done"; run: number; status: string; execution_count: number | null };

export interface NotebookDataContent {
	data?: Record<string, unknown>;
	metadata?: Record<string, unknown>;
	transient?: { display_id?: string };
	execution_count?: number | null;
}

export type NotebookKernelState = "starting" | "ready" | "missing" | "failed" | "exited";

export type NotebookOperation =
	/** `path` is the notebook as the Files panel names it (in the tab's folder, or absolute). */
	| { action: "start"; path: string }
	| { action: "execute"; id: string; run: number; code: string }
	| { action: "interrupt"; id: string }
	| { action: "stop"; id: string }
	/** Frames from `after` on (the ones before it were seen), waiting up to `waitMs` (at most 1 s) for one. */
	| { action: "poll"; id: string; after: number; waitMs: number };

export type NotebookFailure =
	| "invalid"
	| "remote"
	| "no_workspace"
	| "no_python"
	| "limit"
	| "not_found"
	| "not_ready"
	| "too_large"
	| "failed";

export interface NotebookPoll {
	state: NotebookKernelState;
	/** The interpreter the kernel runs in. */
	python: string;
	/** Why it ended (its stderr's tail) once it is no longer starting or ready. */
	detail?: string | null;
	frames: NotebookFrame[];
	next: number;
	/** Frames were dropped (too many waited, or one was too large). */
	lost: boolean;
}

export type NotebookResult =
	| ({ ok: true } & Partial<NotebookPoll> & { id?: string })
	| { ok: false; code: NotebookFailure; error: string };

export interface NotebookApi {
	request(tabId: string, operation: NotebookOperation): Promise<NotebookResult>;
}
