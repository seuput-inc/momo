/**
 * The Changes panel's source-control row: branch picker, Pull/Sync/Push/Publish, overflow menu
 * (fetch, stash, pop, undo-last-commit), and the stopped operation banner (merge/rebase/cherry-pick/revert).
 */
import {
	Archive,
	ArchiveRestore,
	ArrowDown,
	ArrowDownUp,
	ArrowUp,
	CloudUpload,
	MoreHorizontal,
	RefreshCcw,
	Sparkles,
	Undo2,
} from "lucide-react";
import { type ReactNode, useState } from "react";
import { isConflictStatus } from "../../../../shared/git-status";
import type { RpcGitChanges, RpcGitHead, RpcGitRemoteResult } from "../../../../shared/rpc-types";
import { handToTab } from "../../../lib/composer-handoff";
import { resolveConflictsPrompt } from "../../../lib/fix-prompts";
import { useT } from "../../../lib/i18n";
import type { TabRpc } from "../../../lib/tab-rpc";
import { useRuntimeTabId } from "../../../stores/session-runtime-context";
import { toastError } from "../../../stores/toast";
import { Button, CopyButton, InlineNotice, MenuButton, Modal } from "../../common";
import { unwrapRpc } from "../panel-hooks";
import { useConfirmDialog } from "../panel-primitives";
import { BranchPicker } from "./BranchPicker";
import type { NameRequest } from "./NameDialog";
import type { ScmRunner } from "./use-scm-action";

const PULL_POLICIES = [
	{ rebase: false, command: "git pull --no-rebase" },
	{ rebase: true, command: "git pull --rebase" },
] as const;

export function SourceControlBar({
	rpc,
	head,
	conflicts,
	runner,
	requestName,
	onReview,
}: {
	rpc: TabRpc;
	head: RpcGitHead;
	conflicts: number;
	runner: ScmRunner;
	requestName: (request: NameRequest) => void;
	onReview?: () => void;
}) {
	const t = useT();
	const tabId = useRuntimeTabId();
	const { busy, run } = runner;
	const { confirm, dialog: confirmDialog } = useConfirmDialog();
	const [diverged, setDiverged] = useState(false);

	const remote = (action: "pull" | "sync" | "push" | "fetch", extra?: { rebase?: boolean }, success?: string) =>
		void run<RpcGitRemoteResult>(
			action,
			{ type: "git_remote", action, ...extra },
			{ failure: t(`scm.remote.${action}Failed`), success },
		);
	const operation = (action: "continue" | "skip" | "abort") =>
		void run(action, { type: "git_operation", action }, { failure: t(`scm.operation.${action}Failed`) });

	const blocked = busy !== null || head.operation !== null;
	const remoteReason = !head.hasRemote ? t("scm.remote.none") : !head.branch ? t("scm.remote.detached") : undefined;
	const remoteDisabled = blocked || remoteReason !== undefined;
	const opLabel = head.operation ? t(`scm.operation.${head.operation}`) : "";

	const resolveWithAgent = async (target: string) => {
		try {
			const changes = await unwrapRpc<RpcGitChanges>(rpc.getGitChanges(), t("rpc.failed"));
			const files = changes.files.filter(file => isConflictStatus(file.status)).map(file => file.path);
			handToTab(target, {
				text: resolveConflictsPrompt({ operation: head.operation, files, cwd: changes.root ?? "" }),
				mode: "prepend",
			});
		} catch (error) {
			toastError({ title: t("fixWithAgent.failed"), error });
		}
	};

	const remoteBtn = (
		key: string,
		icon: ReactNode,
		labelKey: string,
		title: string,
		onClick: () => void,
		extra?: { count?: number; disabled?: boolean },
	) => (
		<Button
			disabled={remoteDisabled || extra?.disabled}
			icon={icon}
			loading={busy === key}
			onClick={onClick}
			size="sm"
			title={remoteReason ?? title}
			variant="ghost"
		>
			{t(labelKey)}
			{extra?.count ? <span className="tabular-nums text-(--sc-text-muted)">{extra.count}</span> : null}
		</Button>
	);

	return (
		<>
			<div className="flex flex-wrap items-center gap-1 border-b border-(--sc-line) px-2 py-1.5" data-scm-bar>
				<BranchPicker branch={head.branch} disabled={blocked} requestName={requestName} rpc={rpc} runner={runner} />
				<div data-scm-actions className="ml-auto flex shrink-0 items-center gap-0.5">
					{remoteBtn(
						"pull",
						<ArrowDown />,
						"scm.remote.pull",
						head.upstream ? t("scm.remote.pullTitle", { upstream: head.upstream }) : t("scm.remote.noUpstream"),
						() => (head.ahead > 0 && head.behind > 0 ? setDiverged(true) : remote("pull")),
						{ count: head.behind, disabled: !head.upstream },
					)}
					{head.upstream ? (
						<>
							{remoteBtn(
								"sync",
								<ArrowDownUp />,
								"scm.remote.sync",
								t("scm.remote.syncTitle", { upstream: head.upstream }),
								() => remote("sync"),
							)}
							{remoteBtn(
								"push",
								<ArrowUp />,
								"scm.remote.push",
								t("scm.remote.pushTitle", { upstream: head.upstream }),
								() => remote("push"),
								{ count: head.ahead },
							)}
						</>
					) : (
						remoteBtn("push", <CloudUpload />, "scm.remote.publish", t("scm.remote.publishTitle"), () =>
							remote("push", undefined, t("scm.remote.published", { branch: head.branch ?? "" })),
						)
					)}
					<MenuButton
						align="end"
						disabled={busy !== null}
						icon={<MoreHorizontal />}
						items={[
							{
								id: "fetch",
								label: t("scm.remote.fetch"),
								icon: RefreshCcw,
								disabled: !head.hasRemote || head.operation !== null,
								disabledReason: head.hasRemote ? undefined : t("scm.remote.none"),
								onSelect: () => remote("fetch"),
							},
							{
								id: "stash",
								label: t("scm.stash.push"),
								icon: Archive,
								disabled: head.operation !== null,
								onSelect: () =>
									requestName({
										title: t("scm.stash.push"),
										label: t("scm.stash.messageLabel"),
										submitLabel: t("scm.stash.submit"),
										optional: true,
										onSubmit: message =>
											void run(
												"stash",
												{ type: "git_stash", action: "push", message: message || undefined },
												{ failure: t("scm.stash.failed"), success: t("scm.stash.done") },
											),
									}),
							},
							{
								id: "pop",
								label: t("scm.stash.pop"),
								icon: ArchiveRestore,
								hint: head.stashes > 0 ? String(head.stashes) : undefined,
								disabled: head.stashes === 0 || head.operation !== null,
								onSelect: () =>
									void run("pop", { type: "git_stash", action: "pop" }, { failure: t("scm.stash.popFailed") }),
							},
							{
								id: "undo",
								label: t("scm.undoCommit"),
								icon: Undo2,
								disabled: head.operation !== null,
								separatorBefore: true,
								onSelect: () =>
									confirm({
										title: t("scm.undoCommitTitle"),
										body: t("scm.undoCommitBody"),
										consequence: head.upstream && head.ahead === 0 ? t("scm.undoCommitPushed") : undefined,
										confirmLabel: t("scm.undoCommit"),
										onConfirm: () =>
											void run("undo", { type: "git_undo_commit" }, { failure: t("scm.undoCommitFailed") }),
									}),
							},
						]}
						label={t("scm.more")}
						size="sm"
					/>
				</div>
			</div>
			{head.operation && (
				<InlineNotice
					action={
						<div className="flex gap-1">
							{conflicts > 0 && onReview && (
								<Button disabled={busy !== null} onClick={onReview} size="sm" variant="secondary">
									{t("scm.conflicts.review")}
								</Button>
							)}
							{conflicts > 0 && tabId && (
								<Button
									disabled={busy !== null}
									icon={<Sparkles />}
									onClick={() => void resolveWithAgent(tabId)}
									size="sm"
									variant="secondary"
								>
									{t("fixWithAgent.resolveConflicts")}
								</Button>
							)}
							<Button
								disabled={busy !== null || conflicts > 0}
								loading={busy === "continue"}
								onClick={() => operation("continue")}
								size="sm"
								variant="secondary"
							>
								{t("scm.operation.continue")}
							</Button>
							{head.operation !== "merge" && (
								<Button
									disabled={busy !== null}
									loading={busy === "skip"}
									onClick={() => operation("skip")}
									size="sm"
									variant="ghost"
								>
									{t("scm.operation.skip")}
								</Button>
							)}
							<Button
								disabled={busy !== null}
								onClick={() =>
									confirm({
										title: t("scm.operation.abortTitle", { operation: opLabel }),
										body: t("scm.operation.abortBody", { operation: opLabel }),
										confirmLabel: t("scm.operation.abort"),
										onConfirm: () => operation("abort"),
									})
								}
								size="sm"
								variant="ghost"
							>
								{t("scm.operation.abort")}
							</Button>
						</div>
					}
					className="px-3"
					detail={conflicts > 0 ? t("scm.operation.conflicts", { count: conflicts }) : t("scm.operation.resolved")}
					live
					title={t("scm.operation.inProgress", { operation: opLabel })}
					tone={conflicts > 0 ? "warning" : "info"}
				/>
			)}
			{confirmDialog}
			<Modal
				footer={
					<>
						<Button onClick={() => setDiverged(false)} variant="ghost">
							{t("common.cancel")}
						</Button>
						{PULL_POLICIES.map(policy => (
							<Button
								key={policy.command}
								onClick={() => {
									setDiverged(false);
									remote("pull", { rebase: policy.rebase });
								}}
								variant={policy.rebase ? "primary" : "secondary"}
							>
								{t(policy.rebase ? "scm.remote.pullRebase" : "scm.remote.pullMerge")}
							</Button>
						))}
					</>
				}
				onClose={() => setDiverged(false)}
				open={diverged}
				size="sm"
				title={t("scm.remote.divergedTitle")}
			>
				<div className="flex flex-col gap-3" data-pull-policy>
					<p className="text-sc-md leading-relaxed text-(--sc-text-secondary)">
						{t("scm.remote.divergedBody", {
							upstream: head.upstream ?? "",
							ahead: head.ahead,
							behind: head.behind,
						})}
					</p>
					{PULL_POLICIES.map(policy => (
						<div className="flex items-center gap-2" key={policy.command}>
							<code className="min-w-0 flex-1 truncate font-mono text-sc-sm">{policy.command}</code>
							<CopyButton label={t("scm.remote.copyCommand")} text={policy.command} />
						</div>
					))}
				</div>
			</Modal>
		</>
	);
}
