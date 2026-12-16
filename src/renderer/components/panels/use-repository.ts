/**
 * The session checkout as the work surface reads it: uncommitted changes and base range,
 * re-read whenever the checkout's fingerprint moves while the window is visible.
 * Kept free of panel UI imports because `WorkRail` loads it on the first screen.
 */
import { useEffect, useRef, useState } from "react";
import type { RpcGitChanges, RpcGitCompare, RpcGitFingerprint } from "../../../shared/rpc-types";
import type { TabRpc } from "../../lib/tab-rpc";

export const REPOSITORY_WATCH_MS = 3000;

export async function readFingerprint(rpc: TabRpc, root: string | null): Promise<string | null> {
	try {
		const response = await rpc.getGitFingerprint(root ?? undefined);
		const data = response.success ? (response.data as RpcGitFingerprint | undefined) : undefined;
		return typeof data?.fingerprint === "string" ? data.fingerprint : null;
	} catch {
		return null;
	}
}

/** Poll reads in flight, per tab connection and root. */
const polls = new WeakMap<TabRpc, Map<string, Promise<string | null>>>();

/**
 * `readFingerprint` for a poll: the hooks of one tab that tick together (work rail, work summary, Changes list)
 * share one request. An explicit read stays `readFingerprint`, so a read right after a change starts after it.
 */
export function pollFingerprint(rpc: TabRpc, root: string | null): Promise<string | null> {
	const reads = polls.get(rpc) ?? new Map<string, Promise<string | null>>();
	polls.set(rpc, reads);
	const key = root ?? "";
	const running = reads.get(key);
	if (running) return running;
	const read = readFingerprint(rpc, root).finally(() => reads.delete(key));
	reads.set(key, read);
	return read;
}

/**
 * Polls `getGitFingerprint` while the window is visible: clears its timer while `document.hidden`
 * and checks immediately when visibility returns.
 */
export function useFingerprintWatch(
	rpc: TabRpc,
	getRoot: () => string | null,
	onFingerprint: (fingerprint: string | null) => void | Promise<void>,
	options?: { immediate?: boolean; onReset?: () => void },
): void {
	const refs = useRef({ getRoot, onFingerprint, onReset: options?.onReset });
	refs.current = { getRoot, onFingerprint, onReset: options?.onReset };
	const immediate = options?.immediate ?? false;
	useEffect(() => {
		let active = true;
		let reading = false;
		let timer: number | undefined;
		refs.current.onReset?.();
		const check = async () => {
			if (document.hidden || reading) return;
			reading = true;
			try {
				const fp = await pollFingerprint(rpc, refs.current.getRoot());
				if (active) await refs.current.onFingerprint(fp);
			} finally {
				reading = false;
			}
		};
		const sync = () => {
			if (document.hidden) {
				window.clearInterval(timer);
				timer = undefined;
				return;
			}
			timer ??= window.setInterval(() => void check(), REPOSITORY_WATCH_MS);
			void check();
		};
		if (!document.hidden) {
			if (immediate) void check();
			timer = window.setInterval(() => void check(), REPOSITORY_WATCH_MS);
		}
		document.addEventListener("visibilitychange", sync);
		return () => {
			active = false;
			window.clearInterval(timer);
			document.removeEventListener("visibilitychange", sync);
		};
	}, [rpc, immediate]);
}

export interface Repository {
	changes: RpcGitChanges | null;
	compare: RpcGitCompare | null;
}

export function useRepository(rpc: TabRpc): Repository {
	const [repository, setRepository] = useState<Repository>({ changes: null, compare: null });
	const state = useRef<{ fingerprint: string | null; root: string | null; seq: number }>({
		fingerprint: null,
		root: null,
		seq: 0,
	});
	useFingerprintWatch(
		rpc,
		() => state.current.root,
		async next => {
			if (next !== null && next === state.current.fingerprint) return;
			const seq = state.current.seq;
			const changes = await Promise.resolve()
				.then(() => rpc.getGitChanges())
				.catch(() => null);
			const changesData = changes?.success ? (changes.data as RpcGitChanges) : null;
			const compare = changesData?.isRepo
				? await Promise.resolve()
						.then(() => rpc.command({ type: "get_git_compare" }))
						.catch(() => null)
				: null;
			if (seq !== state.current.seq) return;
			state.current.fingerprint = next;
			state.current.root = changesData?.root ?? null;
			setRepository({
				changes: changesData,
				compare: compare?.success ? ((compare.data as RpcGitCompare | null) ?? null) : null,
			});
		},
		{
			immediate: true,
			onReset: () => {
				state.current = { fingerprint: null, root: null, seq: state.current.seq + 1 };
				setRepository({ changes: null, compare: null });
			},
		},
	);
	return repository;
}

export function repositoryDiff({ changes, compare }: Repository) {
	const files = compare?.files ?? changes?.files ?? [];
	return {
		files: files.length,
		added: files.reduce((sum, file) => sum + (file.added ?? 0), 0),
		removed: files.reduce((sum, file) => sum + (file.removed ?? 0), 0),
		capped: (compare ?? changes)?.truncated === true,
	};
}
