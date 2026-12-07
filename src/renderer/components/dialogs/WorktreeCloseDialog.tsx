/**
 * Worktree-tab close prompt: checks git status and removal preview on the tab's
 * sidecar before closing, offering Delete/Force delete, Keep, or Cancel.
 */

import { useEffect, useState } from "react";
import type { RemovalIdentity, RemovalWork } from "../../../shared/ipc-types";
import type { RpcGitStatus } from "../../../shared/rpc-types";
import { useT } from "../../lib/i18n";
import { sessionRun } from "../../lib/session-run";
import { tabSignalPresentation } from "../../lib/tab-signal";
import { tabSummary, useHostedSessionsStore } from "../../stores/hosted-sessions";
import { useTabsStore } from "../../stores/tabs";
import { toastError } from "../../stores/toast";
import { useUiStore } from "../../stores/ui";
import { Button, Modal, Spinner } from "../common";
import { useBusyAction } from "./picker-shell";

type QueryState = { phase: "loading" } | { phase: "ready"; status: RpcGitStatus | null } | { phase: "error" };
type Pinned = { identity: RemovalIdentity; work: RemovalWork };
const LISTED = 12;

export function WorktreeCloseDialog() {
	const t = useT();
	const prompt = useUiStore(s => s.worktreeClosePrompt);
	const closePrompt = useUiStore(s => s.closeWorktreeClosePrompt);
	const tab = useTabsStore(s => s.tabs.find(entry => entry.id === prompt?.tabId));
	const closeTab = useTabsStore(s => s.closeTab);
	const hostRuns = useHostedSessionsStore(
		s => tab !== undefined && sessionRun(tabSummary(s, tab)).signal?.active === true,
	);

	const [query, setQuery] = useState<QueryState>({ phase: "loading" });
	const { busy, setBusy, run } = useBusyAction();
	const [refusal, setRefusal] = useState<string | null>(null);
	const [pinned, setPinned] = useState<Pinned | null>(null);
	const [previewError, setPreviewError] = useState<string | null>(null);
	const [reads, setReads] = useState(0);

	// biome-ignore lint/correctness/useExhaustiveDependencies: reset modal state on new prompt.
	useEffect(() => {
		if (!prompt) return;
		setQuery({ phase: "loading" });
		setBusy(false);
		setRefusal(null);
	}, [prompt]);

	// biome-ignore lint/correctness/useExhaustiveDependencies: reads is the reload trigger.
	useEffect(() => {
		if (!prompt) return;
		setPinned(null);
		setPreviewError(null);
		const bound = tab?.worktree;
		if (tab?.status !== "ready" || !bound) return setQuery({ phase: "error" });
		let cancelled = false;
		const cmd = window.omp.rpc.commandForTab;
		Promise.all([
			cmd(prompt.tabId, { type: "get_git_status" }),
			cmd(prompt.tabId, { type: "worktree_removal_preview", path: bound.path, branch: bound.branch }),
		])
			.then(([status, preview]) => {
				if (cancelled) return;
				if (preview.success) setPinned(preview.data as Pinned);
				else setPreviewError(preview.error ?? null);
				setQuery(status.success ? { phase: "ready", status: status.data as RpcGitStatus } : { phase: "error" });
			})
			.catch(() => !cancelled && setQuery({ phase: "error" }));
		return () => {
			cancelled = true;
		};
	}, [prompt, tab, reads]);

	if (!prompt || !tab?.worktree) return null;
	const { worktree } = tab;
	const sidecarReady = tab.status === "ready";
	const status = query.phase === "ready" ? query.status : null;
	const listed = pinned?.work.dirty.map(m => m.path) ?? [];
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

	const removeAndClose = (force: boolean) =>
		sidecarReady &&
		!running &&
		run(t("worktreeClose.removeFailed"), async () => {
			const res = await window.omp.rpc.commandForTab(prompt.tabId, {
				type: "worktree_remove",
				path: worktree.path,
				branch: worktree.branch,
				force,
				...(force && pinned ? { approvedIdentity: pinned.identity, approvedWork: pinned.work } : {}),
			});
			if (!res.success) {
				if ((!force && res.code === "worktree_dirty") || res.code === "approval_changed") {
					setRefusal(res.error);
					setReads(c => c + 1);
					return;
				}
				toastError({ title: t("worktreeClose.removeFailed"), error: res });
				return;
			}
			finish();
		});

	return (
		<Modal
			footer={
				query.phase !== "loading" ? (
					<>
						<Button disabled={busy} onClick={closePrompt} variant="ghost">
							{t("common.cancel")}
						</Button>
						<Button disabled={busy || running} onClick={finish} variant="secondary">
							{t("worktreeClose.keep")}
						</Button>
						{query.phase === "ready" && (
							<Button
								disabled={(dirty && !pinned) || running}
								loading={busy}
								onClick={() => void removeAndClose(dirty)}
								variant={dirty ? "danger" : "primary"}
							>
								{dirty ? t("worktreeClose.forceDelete") : t("worktreeClose.delete")}
							</Button>
						)}
					</>
				) : undefined
			}
			onClose={closePrompt}
			open
			size="sm"
			title={t("worktreeClose.title", { name: worktree.name })}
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
					{dirty && listed.length > 0 && (
						<ul className="flex flex-col font-mono text-sc-sm break-all text-(--sc-text-muted) select-text">
							{listed.slice(0, LISTED).map(file => (
								<li key={file}>{file}</li>
							))}
							{listed.length > LISTED && <li>+{listed.length - LISTED}</li>}
						</ul>
					)}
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
