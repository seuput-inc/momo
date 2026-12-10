/** Main's clients of the core's sibling-file writer and its cancellable disk-full and rename retries. A write that
 * waits for space is listed and told by the core (`crates/base/src/disk/full.rs`). */
import { hub, sharedInstance } from "./core/hub";
import { CoreError, core } from "./core/process";
import { openAgain } from "./core/reopen";

export interface AtomicWriteOptions {
	mode?: number;
	dirMode?: number;
}

const writer = sharedInstance("atomic");

export function writeFileAtomicSync(file: string, data: string, options: AtomicWriteOptions = {}): void {
	hub().callOnce(writer, "write", { ...options, file: file.toWellFormed(), text: data.toWellFormed() });
}

export async function writeFileAtomic(
	file: string,
	data: string | Uint8Array,
	options: AtomicWriteOptions = {},
): Promise<void> {
	await core().call(
		"disk.writeAtomic",
		{ ...options, file },
		{
			bin: typeof data === "string" ? Buffer.from(data) : data,
			timeoutMs: Infinity,
		},
	);
}

export async function sweepStaleTemps(dir: string, now = Date.now()): Promise<number> {
	// Startup cleanup is best effort, including when the core has just exited.
	return core()
		.call<number>("disk.sweepStaleTemps", { dir, now })
		.then(
			reply => reply.result,
			() => 0,
		);
}

/** The first attempt finishes before returning. While waiting, its hub instance owns the bytes and staged file. */
export function writeFileAtomicDeferred(
	file: string,
	data: string,
	options: AtomicWriteOptions = {},
	onFailure?: (error: unknown) => void,
): () => void {
	let id: number | undefined;
	let request: (AtomicWriteOptions & { file: string; text: string }) | undefined = {
		...options,
		file: file.toWellFormed(),
		text: data.toWellFormed(),
	};
	const close = (): void => {
		if (id !== undefined) hub().close(id);
		id = undefined;
	};
	const finish = (error?: unknown): void => {
		if (!request) return;
		request = undefined;
		close();
		if (error !== undefined) onFailure?.(error);
	};

	function submit(reopening = false): void {
		if (!request) return;
		id = hub().nextId();
		let pending = false;
		try {
			hub().open(
				id,
				"atomic",
				{},
				{
					ask: () => {
						throw new Error("Atomic file writes ask no questions");
					},
					item: item => {
						// A full disk is the core's to list and tell (crates/base/src/disk/full.rs).
						if (item.k === "saved") finish();
						else if (item.k === "failure") finish(new CoreError(String(item.code), String(item.message)));
					},
					lost: error => {
						id = undefined;
						if (core().shuttingDown) finish(error);
						// Only a confirmed pending write is owed again after the owner dies.
						else if (pending)
							queueMicrotask(() => {
								void openAgain(
									async () => submit(true),
									() => request !== undefined,
								);
							});
					},
				},
			);
			pending = hub().call<boolean>(id, "defer", request);
			if (!pending) finish();
		} catch (error) {
			close();
			if (
				reopening &&
				!core().shuttingDown &&
				error instanceof CoreError &&
				(error.code === "hub_lost" || error.code === "core_unavailable")
			)
				throw error;
			finish(error);
		}
	}
	submit();
	return () => {
		try {
			if (id !== undefined) hub().call(id, "cancel");
		} catch (error) {
			finish(error);
		} finally {
			finish();
		}
	};
}

/** Each snapshot replaces this saver’s outstanding write. */
export class AtomicSaver {
	readonly #file: string | null;
	readonly #options: AtomicWriteOptions;
	readonly #onFailure?: (error: unknown) => void;
	#cancel?: () => void;

	constructor(file: string | null, options: AtomicWriteOptions = {}, onFailure?: (error: unknown) => void) {
		this.#file = file;
		this.#options = options;
		this.#onFailure = onFailure;
	}

	save(data: string): void {
		if (this.#file === null) return;
		this.#cancel?.();
		this.#cancel = writeFileAtomicDeferred(this.#file, data, this.#options, this.#onFailure);
	}
}
