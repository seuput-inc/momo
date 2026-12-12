import { rmSync } from "node:fs";
import { setTimeout as sleep } from "node:timers/promises";

/** Transient filesystem error codes raised while an exiting child process is still releasing or mutating a folder. */
const RETRYABLE_RM_CODES = new Set(["EBUSY", "EPERM", "ENOTEMPTY", "EACCES", "EMFILE", "ENFILE"]);

export interface RemoveWhenFreeOptions {
	timeoutMs?: number;
	initialDelayMs?: number;
	maxDelayMs?: number;
	rm?: (folder: string) => void;
	sleep?: (ms: number) => Promise<void>;
	now?: () => number;
}

/**
 * Removes a test's `folder`, waiting out transient filesystem lock and concurrent-cleanup errors (`EBUSY`, `EPERM`,
 * `ENOTEMPTY`, `EACCES`, `EMFILE`, `ENFILE`):
 * - On Windows, a process gone from the process table can hold its working folder and open files a moment longer,
 *   refused as `EBUSY` (v0.89.0's release run, 161 ms into the test) or `EPERM` (Windows 11, 3 Nov 2026: refused at
 *   104 ms, removed at 318 ms).
 * - On Linux/POSIX, a dying daemon or child process unlinking/checkpointing files (such as SQLite WAL/SHM or socket
 *   teardown) concurrently with `rmSync` fails `rmdir` with `ENOTEMPTY` (release.yml #47751565285).
 *
 * `rmSync`'s own `maxRetries` did not cover these reliably, so this retries with bounded exponential backoff
 * (50 ms → 100 ms → 200 ms → 400 ms, capped at `maxDelayMs`) up to `timeoutMs` (default 10 s). Call it only once
 * the processes that used the folder have been asked to stop or have exited: it waits out teardown, not a live holder.
 */
export async function removeWhenFree(folder: string, options: RemoveWhenFreeOptions = {}): Promise<void> {
	const timeoutMs = options.timeoutMs ?? 10_000;
	const initialDelayMs = options.initialDelayMs ?? 50;
	const maxDelayMs = options.maxDelayMs ?? 400;
	const rm = options.rm ?? (target => rmSync(target, { recursive: true, force: true }));
	const wait = options.sleep ?? (ms => sleep(ms));
	const now = options.now ?? (() => Date.now());

	const deadline = now() + timeoutMs;
	let delay = Math.max(1, initialDelayMs);
	for (;;) {
		try {
			rm(folder);
			return;
		} catch (error) {
			const code = (error as NodeJS.ErrnoException).code;
			const remaining = deadline - now();
			if (!code || !RETRYABLE_RM_CODES.has(code) || remaining <= 0) throw error;
			await wait(Math.min(delay, remaining));
			delay = Math.min(delay * 2, maxDelayMs);
		}
	}
}
