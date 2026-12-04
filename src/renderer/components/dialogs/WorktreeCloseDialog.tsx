/**
 * Worktree-tab close prompt (plan/20): runs when a worktree-bound tab is
 * closed, BEFORE closeTab. Queries the tab's OWN sidecar via commandForTab
 * (background tabs stay untouched — no forced switch), then:
 * - clean → [Delete & close] / [Keep & close] / [Cancel]
 * - dirty → counts + [Force delete (discard changes)] / [Keep & close] / [Cancel]
 * - clean by status, but the core refuses the delete (ignored files no other copy holds, submodule checkouts that
 *   status can hide) → the dirty choices with the core's words
 * When it opens it also pins who the checkout is and the work a forced close would remove (`worktree_removal_preview`)
 * and lists those files; Force delete approves exactly that. A file saved, changed or staged after it opened keeps the
 * worktree (`approval_changed`): the dialog reads again and lists it.
 * The remove RPC also rides the tab's sidecar; the tab closes right after,
 * so the sidecar's cwd-inside-removed-dir never matters.
 * A close a menu guarded (`rejectIfBusy`, a family row's Close session) keeps its rule here: once the tab runs, Keep
 * and Delete wait (the checkout is not removed under a running turn) — as soon as either the tab's own signal or the
 * summary of the computer that runs it says it runs — and the close asks main to refuse a busy tab. The removal
 * still rides the tab's sidecar before that close, so this is no host-side lock: a turn starting within a round trip
 * of the click can still meet it (deferred).
 */

import { useEffect, useState } from "react";
import type { RemovalIdentity, RemovalWork } from "../../../shared/ipc-types";
import type { RpcGitStatus } from "../../../shared/rpc-types";
import { useT } from "../../lib/i18n";
import { sessionRun } from "../../lib/session-run";
import { tabSignalPresentation } from "../../lib/tab-signal";
import { LOCAL_SUMMARIES, useHostedSessionsStore } from "../../stores/hosted-sessions";
import { useTabsStore } from "../../stores/tabs";
import { toastError } from "../../stores/toast";
import { useUiStore } from "../../stores/ui";
import { Button, Modal, Spinner } from "../common";

type QueryState = { phase: "loading" } | { phase: "ready"; status: RpcGitStatus | null } | { phase: "error" };
/** What a forced close would remove, read when the dialog opened: Force delete approves exactly this. */
type Pinned = { identity: RemovalIdentity; work: RemovalWork };
/** Files listed by name, at most; the rest as a count. */
const LISTED = 12;

export function WorktreeCloseDialog() {
	const t = useT();
	const prompt = useUiStore(state => state.worktreeClosePrompt);
	const closePrompt = useUiStore(state => state.closeWorktreeClosePrompt);
	const tab = useTabsStore(state => state.tabs.find(entry => entry.id === prompt?.tabId));
	const closeTab = useTabsStore(state => state.closeTab);
	// The summary of the computer that runs the session can say it runs before this tab's own signal does.
	const hostRuns = useHostedSessionsStore(state => {
		const sessionPath = tab?.sessionPath;
		if (!sessionPath) return false;
		const summary = state.summaries[tab.device ?? LOCAL_SUMMARIES]?.sessions.find(
			entry => entry.sessionPath === sessionPath,
		);
		return sessionRun(summary).signal?.active === true;
	});

	const [query, setQuery] = useState<QueryState>({ phase: "loading" });
	const [busy, setBusy] = useState(false);
	const [refusal, setRefusal] = useState<string | null>(null);
	const [pinned, setPinned] = useState<Pinned | null>(null);
	const [previewError, setPreviewError] = useState<string | null>(null);
	// Bumped to read the status and the pinned work again (the work changed since the dialog listed it).
	const [reads, setReads] = useState(0);

	useEffect(() => {
		if (!prompt) return;
		setQuery({ phase: "loading" });
		setBusy(false);
		setRefusal(null);
	}, [prompt]);

	// A read again keeps what is shown; only Force delete waits for the new pin.
	// biome-ignore lint/correctness/useExhaustiveDependencies: reads is the reload trigger.
	useEffect(() => {
		if (!prompt) return;
		setPinned(null);
		setPreviewError(null);
		const bound = tab?.worktree;
		if (tab?.status !== "ready" || !bound) {
			setQuery({ phase: "error" });
			return;
		}
		let cancelled = false;
		const command = window.omp.rpc.commandForTab;
		Promise.all([
			command(prompt.tabId, { type: "get_git_status" }),
			command(prompt.tabId, { type: "worktree_removal_preview", path: bound.path, branch: bound.branch }),
		])
			.then(([status, preview]) => {
				if (cancelled) return;
				if (preview.success) setPinned(preview.data as Pinned);
				else setPreviewError(preview.error ?? null);
				setQuery(status.success ? { phase: "ready", status: status.data as RpcGitStatus } : { phase: "error" });
			})
			.catch(() => {
				if (!cancelled) setQuery({ phase: "error" });
			});
		return () => {
			cancelled = true;
		};
	}, [prompt, tab, reads]);

	if (!prompt || !tab?.worktree) return null;
	const worktree = tab.worktree;
	const sidecarReady = tab.status === "ready";
	const status = query.phase === "ready" ? query.status : null;
	const listed = pinned?.work.dirty.map(mark => mark.path) ?? [];
	const dirty =
		refusal !== null ||
		listed.length > 0 ||
		(pinned?.work.commits.length ?? 0) > 0 ||
		(status !== null && (status.staged > 0 || status.unstaged > 0 || status.untracked > 0));
	const words = refusal ?? (dirty && !pinned ? previewError : null);
	const guarded = prompt.rejectIfBusy === true;
	const running = guarded && ((tab.status !== "asleep" && tabSignalPresentation(tab).active) || hostRuns);

	const finish = () => {
		if (running) return;
		closePrompt();
		void closeTab(prompt.tabId, undefined, guarded ? { rejectIfBusy: true } : undefined);
	};

	const removeAndClose = async (force: boolean) => {
		if (!sidecarReady || busy || running) return;
		setBusy(true);
		try {
			// The tab's own checkout, never `tab.cwd`: that follows session switches
			// and could name a different directory by now.
			const response = await window.omp.rpc.commandForTab(prompt.tabId, {
				type: "worktree_remove",
				path: worktree.path,
				// The tab's branch: a checkout switched to another one since is kept.
				branch: worktree.branch,
				force,
				// Exactly the work this dialog listed, nothing saved after it opened.
				...(force && pinned ? { approvedIdentity: pinned.identity, approvedWork: pinned.work } : {}),
			});
			if (!response.success) {
				if ((!force && response.code === "worktree_dirty") || response.code === "approval_changed") {
					setRefusal(response.error);
					setReads(count => count + 1);
					return;
				}
				toastError({ title: t("worktreeClose.removeFailed"), error: response });
				return;
			}
			finish();
		} catch (error) {
			toastError({ title: t("worktreeClose.removeFailed"), error });
		} finally {
			setBusy(false);
		}
	};

	return (
		<Modal
			open
			onClose={closePrompt}
			title={t("worktreeClose.title", { name: worktree.name })}
			size="sm"
			footer={
				query.phase !== "loading" ? (
					<>
						<Button variant="ghost" onClick={closePrompt} disabled={busy}>
							{t("common.cancel")}
						</Button>
						<Button variant="secondary" onClick={finish} disabled={busy || running}>
							{t("worktreeClose.keep")}
						</Button>
						{query.phase === "ready" && (
							<Button
								variant={dirty ? "danger" : "primary"}
								loading={busy}
								disabled={(dirty && !pinned) || running}
								onClick={() => void removeAndClose(dirty)}
							>
								{dirty ? t("worktreeClose.forceDelete") : t("worktreeClose.delete")}
							</Button>
						)}
					</>
				) : undefined
			}
		>
			{query.phase === "loading" ? (
				<div className="flex items-center justify-center gap-2 py-6 text-sc-sm text-(--sc-text-muted)">
					<Spinner size="sm" />
					<span>{t("worktreeClose.checking")}</span>
				</div>
			) : (
				<div className="flex flex-col gap-4">
					{running && (
						<p className="text-sc-md leading-relaxed text-(--sc-warning)" data-worktree-close-running="">
							{t("sidebar.menu.taskRunning")}
						</p>
					)}
					{query.phase === "error" ? (
						<p className="text-sc-md leading-relaxed text-(--sc-text-secondary)">
							{sidecarReady ? t("worktreeClose.statusUnknown") : t("worktreeClose.notConnected")}
						</p>
					) : words !== null ? (
						<div className="flex flex-col gap-2">
							<p className="text-sc-md leading-relaxed text-(--sc-warning)">{t("worktreeClose.atRiskBody")}</p>
							<p className="font-mono text-sc-sm break-words text-(--sc-text-muted) select-text">{words}</p>
						</div>
					) : dirty && status ? (
						<p className="text-sc-md leading-relaxed text-(--sc-warning)">
							{t("worktreeClose.dirtyBody", {
								staged: String(status.staged),
								unstaged: String(status.unstaged),
								untracked: String(status.untracked),
							})}
						</p>
					) : (
						<p className="text-sc-md leading-relaxed text-(--sc-text-secondary)">
							{t("worktreeClose.cleanBody")}
						</p>
					)}
					{/* The files Force delete removes: exactly what was read when the dialog opened. */}
					{dirty && listed.length > 0 && (
						<ul className="flex flex-col font-mono text-sc-sm break-all text-(--sc-text-muted) select-text">
							{listed.slice(0, LISTED).map(file => (
								<li key={file}>{file}</li>
							))}
							{listed.length > LISTED && <li>+{listed.length - LISTED}</li>}
						</ul>
					)}
					{/* The folder this dialog may delete is read in full, not cut to a tooltip. */}
					<p className="flex min-w-0 flex-wrap items-baseline gap-x-1.5 text-sc-sm">
						<span className="shrink-0 font-mono text-(--sc-text-muted)">{worktree.branch}</span>
						<span className="min-w-0 font-mono break-all text-(--sc-text-muted) select-text">
							{worktree.path}
						</span>
					</p>
				</div>
			)}
		</Modal>
	);
}
