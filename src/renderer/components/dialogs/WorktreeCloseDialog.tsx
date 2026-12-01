/**
 * Worktree-tab close prompt (plan/20): runs when a worktree-bound tab is
 * closed, BEFORE closeTab. Queries the tab's OWN sidecar via commandForTab
 * (background tabs stay untouched — no forced switch), then:
 * - clean → [Delete & close] / [Keep & close] / [Cancel]
 * - dirty → counts + [Force delete (discard changes)] / [Keep & close] / [Cancel]
 * - clean by status, but the core refuses the delete (ignored files no other copy holds, submodule checkouts that
 *   status can hide) → the dirty choices with the core's words
 * The remove RPC also rides the tab's sidecar; the tab closes right after,
 * so the sidecar's cwd-inside-removed-dir never matters.
 */

import { useEffect, useState } from "react";
import type { RpcGitStatus } from "../../../shared/rpc-types";
import { useT } from "../../lib/i18n";
import { useTabsStore } from "../../stores/tabs";
import { toastError } from "../../stores/toast";
import { useUiStore } from "../../stores/ui";
import { Button, Modal, Spinner } from "../common";

type QueryState = { phase: "loading" } | { phase: "ready"; status: RpcGitStatus | null } | { phase: "error" };

export function WorktreeCloseDialog() {
	const t = useT();
	const prompt = useUiStore(state => state.worktreeClosePrompt);
	const closePrompt = useUiStore(state => state.closeWorktreeClosePrompt);
	const tab = useTabsStore(state => state.tabs.find(entry => entry.id === prompt?.tabId));
	const closeTab = useTabsStore(state => state.closeTab);

	const [query, setQuery] = useState<QueryState>({ phase: "loading" });
	const [busy, setBusy] = useState(false);
	const [refusal, setRefusal] = useState<string | null>(null);

	useEffect(() => {
		if (!prompt) return;
		setQuery({ phase: "loading" });
		setBusy(false);
		setRefusal(null);
		if (tab?.status !== "ready") {
			setQuery({ phase: "error" });
			return;
		}
		let cancelled = false;
		window.omp.rpc
			.commandForTab(prompt.tabId, { type: "get_git_status" })
			.then(response => {
				if (cancelled) return;
				setQuery(response.success ? { phase: "ready", status: response.data as RpcGitStatus } : { phase: "error" });
			})
			.catch(() => {
				if (!cancelled) setQuery({ phase: "error" });
			});
		return () => {
			cancelled = true;
		};
	}, [prompt, tab]);

	if (!prompt || !tab?.worktree) return null;
	const worktree = tab.worktree;
	const sidecarReady = tab.status === "ready";
	const status = query.phase === "ready" ? query.status : null;
	const dirty =
		refusal !== null || (status !== null && (status.staged > 0 || status.unstaged > 0 || status.untracked > 0));

	const finish = () => {
		closePrompt();
		void closeTab(prompt.tabId);
	};

	const removeAndClose = async (force: boolean) => {
		if (!sidecarReady || busy) return;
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
			});
			if (!response.success) {
				if (!force && response.code === "worktree_dirty") {
					setRefusal(response.error);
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
						<Button variant="secondary" onClick={finish} disabled={busy}>
							{t("worktreeClose.keep")}
						</Button>
						{query.phase === "ready" && (
							<Button
								variant={dirty ? "danger" : "primary"}
								loading={busy}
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
					{query.phase === "error" ? (
						<p className="text-sc-md leading-relaxed text-(--sc-text-secondary)">
							{sidecarReady ? t("worktreeClose.statusUnknown") : t("worktreeClose.notConnected")}
						</p>
					) : refusal !== null ? (
						<div className="flex flex-col gap-2">
							<p className="text-sc-md leading-relaxed text-(--sc-warning)">{t("worktreeClose.atRiskBody")}</p>
							<p className="font-mono text-sc-sm break-words text-(--sc-text-muted) select-text">{refusal}</p>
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
