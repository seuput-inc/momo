/**
 * The session checkout as the work surface reads it (#47/#48): its uncommitted changes and its range against the base,
 * read again whenever the checkout's fingerprint moves, polled while the window shows. The side panel's Work view
 * (`WorkSummaryPanel`) and the composer's work rail (`WorkRail`, while the panel is closed) share it; the Changes
 * view (`RepositoryChanges`) shares the fingerprint read and its period. A module of its own so the rail, which is on
 * the first screen, never pulls the panel's views in with it.
 */
import { useEffect, useRef, useState } from "react";
import type { RpcGitChanges, RpcGitCompare, RpcGitFingerprint } from "../../../shared/rpc-types";
import type { TabRpc } from "../../lib/tab-rpc";

/** How often the open list asks git again while the window is visible. */
export const REPOSITORY_WATCH_MS = 3000;

/**
 * The checkout's fingerprint, or null when git could not answer (a failed poll never forces a reload). `root`
 * is the worktree root this tab's last full read reported, so main skips asking git for it on every poll.
 */
export async function readFingerprint(rpc: TabRpc, root: string | null): Promise<string | null> {
	try {
		const response = await rpc.getGitFingerprint(root ?? undefined);
		const data = response.success ? (response.data as RpcGitFingerprint | undefined) : undefined;
		return typeof data?.fingerprint === "string" ? data.fingerprint : null;
	} catch {
		return null;
	}
}

export interface Repository {
	changes: RpcGitChanges | null;
	compare: RpcGitCompare | null;
}

/** The checkout's uncommitted changes and its range against the base, read again whenever its fingerprint moves. */
export function useRepository(rpc: TabRpc): Repository {
	const [repository, setRepository] = useState<Repository>({ changes: null, compare: null });
	const fingerprint = useRef<string | null>(null);
	const root = useRef<string | null>(null);
	useEffect(() => {
		let active = true;
		let reading = false;
		fingerprint.current = null;
		root.current = null;
		setRepository({ changes: null, compare: null });
		const read = async () => {
			if (reading || document.hidden) return;
			reading = true;
			try {
				const next = await readFingerprint(rpc, root.current);
				if (!active || (next !== null && next === fingerprint.current)) return;
				// A read that fails (or a client without it) leaves that half empty, never a rejection; a folder that is no
				// repository has no range to ask for.
				const changes = await Promise.resolve()
					.then(() => rpc.getGitChanges())
					.catch(() => null);
				const isRepo = changes?.success === true && (changes.data as RpcGitChanges | undefined)?.isRepo === true;
				const compare = isRepo
					? await Promise.resolve()
							.then(() => rpc.command({ type: "get_git_compare" }))
							.catch(() => null)
					: null;
				if (!active) return;
				fingerprint.current = next;
				const changesData = changes?.success ? (changes.data as RpcGitChanges) : null;
				root.current = changesData?.root ?? null;
				setRepository({
					changes: changesData,
					compare: compare?.success ? ((compare.data as RpcGitCompare | null) ?? null) : null,
				});
			} finally {
				reading = false;
			}
		};
		void read();
		const timer = window.setInterval(() => void read(), REPOSITORY_WATCH_MS);
		const onVisible = () => void read();
		document.addEventListener("visibilitychange", onVisible);
		return () => {
			active = false;
			window.clearInterval(timer);
			document.removeEventListener("visibilitychange", onVisible);
		};
	}, [rpc]);
	return repository;
}

/** The files a checkout changed (against its base, else uncommitted) and their added and removed lines. */
export function repositoryDiff(repository: Repository): {
	files: number;
	added: number;
	removed: number;
	capped: boolean;
} {
	const { changes, compare } = repository;
	const files = compare?.files ?? changes?.files ?? [];
	return {
		files: files.length,
		added: files.reduce((sum, file) => sum + (file.added ?? 0), 0),
		removed: files.reduce((sum, file) => sum + (file.removed ?? 0), 0),
		capped: (compare ?? changes)?.truncated === true,
	};
}
