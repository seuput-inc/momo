/** Prompts for omp's per-session worktree start/exit lifecycle and failure notices. */

import { useEffect, useState } from "react";
import type { IpcWorktreeNotice, IpcWorktreePrompt } from "../../../shared/ipc-types";
import { useT } from "../../lib/i18n";
import { toast } from "../../stores/toast";
import { webRuntime } from "../../web/runtime";
import { ConfirmDialog, Modal } from "../common";
import { DialogFooterActions, useBusyAction } from "./picker-shell";

function noticeMessage(
	notice: IpcWorktreeNotice,
	t: (key: string, params?: Record<string, string | number>) => string,
) {
	switch (notice.kind) {
		case "create-failed":
			return t("worktreeLifecycle.createFailed", { message: notice.message });
		case "kept-changed":
			return t("worktreeLifecycle.keptChanged", { path: notice.path });
		case "kept-running":
			return t("worktreeLifecycle.keptRunning", { path: notice.path });
		case "remove-failed":
			return t("worktreeLifecycle.removeFailed", { path: notice.path, message: notice.message });
	}
}

export function WorktreeLifecycleDialog({ initialPrompts }: { initialPrompts?: IpcWorktreePrompt[] } = {}) {
	const t = useT();
	const [prompts, setPrompts] = useState<IpcWorktreePrompt[]>(() => initialPrompts ?? []);
	const { busy, run } = useBusyAction();

	useEffect(() => {
		if (initialPrompts) setPrompts(initialPrompts);
	}, [initialPrompts]);

	useEffect(() => {
		if (initialPrompts !== undefined) return;
		const api = window.omp.worktreeLifecycle;
		let live = true;
		const offPrompts = api.onPrompts(setPrompts);
		const read = () => void api.prompts().then(open => live && setPrompts(open));
		read();
		const offResynced = webRuntime()?.onResynced(read);
		const offNotice = api.onNotice(notice =>
			toast({ variant: notice.kind.startsWith("kept-") ? "warning" : "error", message: noticeMessage(notice, t) }),
		);
		return () => {
			live = false;
			offPrompts();
			offNotice();
			offResynced?.();
		};
	}, [initialPrompts, t]);

	const prompt = prompts[0];
	if (!prompt) return null;
	const answer = (accept: boolean) =>
		void run(t("extDialog.answerFailed"), async () => {
			await window.omp.worktreeLifecycle.answer(prompt.id, accept);
		});

	if (prompt.kind === "start") {
		return (
			<Modal
				footer={
					<DialogFooterActions
						cancelLabel={t("worktreeLifecycle.skip")}
						cancelProps={{ disabled: busy }}
						cancelVariant="secondary"
						onCancel={() => answer(false)}
						submitLabel={t("worktreeLifecycle.create")}
						submitProps={{ loading: busy, onClick: () => answer(true) }}
					/>
				}
				onClose={() => answer(false)}
				open
				size="sm"
				title={t("worktreeLifecycle.startTitle")}
			>
				<p className="text-sc-md leading-relaxed text-(--sc-text-secondary)">{t("worktreeLifecycle.startBody")}</p>
				<p className="mt-2 font-mono text-sc-sm break-all text-(--sc-text-muted)" title={prompt.cwd}>
					{prompt.cwd}
				</p>
			</Modal>
		);
	}

	const risks = [
		prompt.dirty && t("worktreeLifecycle.riskDirty"),
		prompt.moved && t("worktreeLifecycle.riskMoved"),
		prompt.offBranch && t("worktreeLifecycle.riskOffBranch", { branch: prompt.branch }),
	].filter(Boolean);

	return (
		<ConfirmDialog
			busy={busy}
			cancelLabel={t("worktreeLifecycle.keep")}
			confirmLabel={t("worktreeLifecycle.remove")}
			consequence={t("worktreeLifecycle.ignoredNote")}
			onCancel={() => answer(false)}
			onConfirm={() => answer(true)}
			open
			title={t("worktreeLifecycle.exitTitle")}
		>
			<span className="block font-mono text-sc-sm break-all text-(--sc-text-muted)">
				{prompt.branch} — {prompt.path}
			</span>
			<span className="mt-2 block">{risks.length > 0 ? risks.join(" ") : t("worktreeLifecycle.exitBody")}</span>
		</ConfirmDialog>
	);
}
