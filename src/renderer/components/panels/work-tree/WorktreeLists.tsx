/**
 * Side panel › Work tree › Unused & Saved worktrees: linked worktrees no open session uses
 * (`get_orphan_worktrees`) and idle worktrees an earlier disk care saved (`get_saved_worktrees`).
 */

import { ArchiveRestore, GitBranch, History, RotateCw, Trash2 } from "lucide-react";
import { type ReactNode, useState } from "react";
import type { SavedWorktree, SavedWorktreeRestore } from "../../../../shared/disk-care";
import type { RpcCommand, RpcOrphanWorktree, RpcOrphanWorktrees } from "../../../../shared/rpc-types";
import { useFocusedScope } from "../../../lib/focused-scope";
import { cx, formatBytes, formatClock, formatTimeAgo } from "../../../lib/format";
import { useT } from "../../../lib/i18n";
import { useTabRpc } from "../../../lib/tab-rpc";
import { toast, toastError } from "../../../stores/toast";
import { Button, ConfirmDialog, IconButton, SettingInfo, SkeletonRows, Tooltip } from "../../common";
import { PANEL_ROW_SURFACE } from "../PanelChrome";
import { causeMessage, unwrapRpc, useCachedRpc } from "../panel-hooks";

const REMOVABLE: Readonly<Record<RpcOrphanWorktree["state"], boolean>> = {
	landed: true,
	untouched: true,
	unlanded: false,
	dirty: false,
};
const ORPHAN_SKELETON_WIDTHS = [62, 48, 70] as const;
const LIST_TIMEOUT_MS = 180_000;
const REMOVE_TIMEOUT_MS = 360_000;
const ROW_BASE = cx(PANEL_ROW_SURFACE, "omp-work-tree-row flex items-center gap-1.5 rounded-none pl-3");

export const pathTail = (path: string): string => path.split(/[\\/]/).filter(Boolean).at(-1) ?? path;

export const TooltipLines = ({ lines }: { lines: readonly string[] }) =>
	lines.map(line => (
		<span className="block" key={line}>
			{line}
		</span>
	));

function WorktreeAge({ at }: { at: number }) {
	return (
		<Tooltip content={formatClock(at)}>
			<span className="shrink-0 text-sc-xs text-(--sc-text-subtle) tabular-nums" tabIndex={0}>
				{formatTimeAgo(at, { older: "age" })}
			</span>
		</Tooltip>
	);
}

interface WorktreeSectionProps {
	id: string;
	dataAttr: string;
	title: string;
	count: number | null;
	info: string;
	actions?: ReactNode;
	error: string | null;
	children: ReactNode;
}

function WorktreeSection({ id, dataAttr, title, count, info, actions, error, children }: WorktreeSectionProps) {
	return (
		<section aria-labelledby={id} className="mt-3" {...{ [dataAttr]: true }}>
			<h3 className="flex items-center gap-1 px-3 pt-2 pb-1 text-sc-xs font-medium text-(--sc-text-muted)" id={id}>
				<span className="min-w-0 flex-1 truncate">{count !== null ? `${title} · ${count}` : title}</span>
				<SettingInfo text={info} />
				{actions}
			</h3>
			{error && (
				<p className="px-3 text-sc-xs text-(--sc-danger)" role="alert">
					{error}
				</p>
			)}
			{children}
		</section>
	);
}

function useWorktreeList<T>(prefix: string, ns: "orphans" | "saved", command: RpcCommand, timeoutMs?: number) {
	const t = useT();
	const tr = (k: string, p?: Record<string, string | number>) => t(`workTree.${ns}.${k}`, p);
	const rpc = useTabRpc();
	const scope = useFocusedScope();
	const [rev, setRev] = useState(0);
	const state = useCachedRpc<T>({
		enabled: Boolean(scope.cwd),
		device: scope.device,
		cacheKey: `${prefix}:${scope.cwd}`,
		keepOnSameKey: true,
		formatError: causeMessage,
		fetcher: () => unwrapRpc<T>(rpc.command(command, timeoutMs), tr("error")),
		deps: [rpc, rev],
	});
	return { ...state, t, tr, rpc, reload: () => setRev(n => n + 1) };
}

const worktreeName = (wt: RpcOrphanWorktree): string => wt.branch ?? pathTail(wt.path);

export function OrphanWorktrees() {
	const {
		data,
		loading: reading,
		error,
		t,
		tr,
		rpc,
		reload,
	} = useWorktreeList<RpcOrphanWorktrees>(
		"orphan-worktrees",
		"orphans",
		{ type: "get_orphan_worktrees" },
		LIST_TIMEOUT_MS,
	);
	const [pending, setPending] = useState<readonly RpcOrphanWorktree[] | null>(null);
	const [removing, setRemoving] = useState(false);
	const worktrees = data?.worktrees ?? [];
	const removable = worktrees.filter(wt => REMOVABLE[wt.state]);

	const remove = async (targets: readonly RpcOrphanWorktree[]) => {
		setRemoving(true);
		let removed = 0;
		try {
			for (const wt of targets) {
				const res = await rpc.command({ type: "remove_orphan_worktree", path: wt.path }, REMOVE_TIMEOUT_MS);
				if (res.success) removed++;
				else toastError({ title: tr("removeFailed", { name: worktreeName(wt) }), error: res.error ?? "" });
			}
			if (removed > 0) toast({ message: tr("removed", { count: removed }) });
		} finally {
			setRemoving(false);
			setPending(null);
			reload();
		}
	};

	const stateText = (wt: RpcOrphanWorktree) => {
		if (wt.state === "landed") return tr(wt.squashed ? "state.squashed" : "state.landed");
		if (wt.state === "untouched") return tr("state.untouched");
		return tr(wt.state === "dirty" ? "state.dirty" : "state.unlanded", {
			count: wt.state === "dirty" ? wt.dirtyFiles : wt.commitsAhead,
		});
	};

	return (
		<WorktreeSection
			actions={
				<>
					{removable.length > 1 && (
						<IconButton
							data-orphan-remove-all={removable.length}
							disabled={removing}
							icon={<Trash2 />}
							label={tr("removeAll", { count: removable.length })}
							onClick={() => setPending(removable)}
							size="sm"
						/>
					)}
					<IconButton
						disabled={reading}
						icon={<RotateCw />}
						label={t("common.refresh")}
						onClick={reload}
						size="sm"
					/>
				</>
			}
			count={data ? worktrees.length : null}
			dataAttr="data-orphan-worktrees"
			error={error}
			id="work-tree-orphans"
			info={tr("info")}
			title={tr("title")}
		>
			{data === null && !error ? (
				<SkeletonRows className="px-1" label={tr("loading")} widths={ORPHAN_SKELETON_WIDTHS} />
			) : worktrees.length === 0 && !error ? (
				<p className="px-3 py-1 text-sc-xs text-(--sc-text-subtle)">{tr("none")}</p>
			) : (
				<ul>
					{worktrees.map(wt => {
						const name = worktreeName(wt);
						const ok = REMOVABLE[wt.state];
						return (
							<li
								className={cx(ROW_BASE, "h-(--sc-control-sm) py-0")}
								data-orphan-worktree={wt.path}
								data-squashed={wt.squashed ? true : undefined}
								data-state={wt.state}
								key={wt.path}
							>
								<GitBranch aria-hidden className="size-(--sc-icon-sm) shrink-0 text-(--sc-text-muted)" />
								<Tooltip content={wt.path}>
									<span className="min-w-0 flex-1 truncate font-mono text-sc-xs" tabIndex={0}>
										{name}
									</span>
								</Tooltip>
								<span className={cx("shrink-0 text-sc-xs", ok ? "text-(--sc-success)" : "text-(--sc-warning)")}>
									{stateText(wt)}
								</span>
								<WorktreeAge at={wt.modifiedAt} />
								{ok ? (
									<IconButton
										data-orphan-remove={wt.path}
										disabled={removing}
										icon={<Trash2 />}
										label={tr("remove", { name })}
										onClick={() => setPending([wt])}
										size="sm"
									/>
								) : (
									<span aria-hidden className="size-(--sc-control-sm) shrink-0" />
								)}
							</li>
						);
					})}
				</ul>
			)}
			<ConfirmDialog
				busy={removing}
				confirmLabel={tr("removeConfirm")}
				consequence={tr("confirmSafe")}
				onCancel={() => setPending(null)}
				onConfirm={() => pending && void remove(pending)}
				open={pending !== null}
				title={tr("confirmTitle")}
			>
				{pending?.length === 1
					? tr("confirmOne", { name: worktreeName(pending[0] as RpcOrphanWorktree) })
					: tr("confirmMany", { count: pending?.length ?? 0 })}
			</ConfirmDialog>
		</WorktreeSection>
	);
}

export function SavedWorktrees() {
	const { data, error, tr, rpc, reload } = useWorktreeList<{ worktrees: SavedWorktree[] }>(
		"saved-worktrees",
		"saved",
		{ type: "get_saved_worktrees" },
	);
	const [restoring, setRestoring] = useState<string | null>(null);

	const restore = async (wt: SavedWorktree, name: string) => {
		setRestoring(wt.id);
		try {
			const res = await rpc.command({ type: "restore_saved_worktree", savedId: wt.id });
			if (res.success) {
				const result = res.data as SavedWorktreeRestore;
				toast({ message: tr(result.branch === null ? "restoredDetached" : "restored", { path: result.path }) });
			} else toastError({ title: tr("restoreFailed", { name }), error: res.error ?? "" });
		} finally {
			setRestoring(null);
			reload();
		}
	};

	const worktrees = data?.worktrees ?? [];
	if (worktrees.length === 0 && !error) return null;

	return (
		<WorktreeSection
			count={data ? worktrees.length : null}
			dataAttr="data-saved-worktrees"
			error={error}
			id="work-tree-saved"
			info={tr("info")}
			title={tr("title")}
		>
			<ul>
				{worktrees.map(wt => {
					const name = pathTail(wt.path);
					const details = [
						wt.path,
						wt.savedBranch ? tr("tip.savedBranch", { branch: wt.savedBranch }) : "",
						wt.archivedFiles > 0
							? tr("tip.archive", { count: wt.archivedFiles, size: formatBytes(wt.archivedBytes) })
							: tr("tip.noArchive"),
					].filter(Boolean);
					return (
						<li
							className={cx(ROW_BASE, "@container min-h-(--sc-control-sm) py-0!")}
							data-saved-worktree={wt.id}
							key={wt.id}
						>
							<History aria-hidden className="size-(--sc-icon-sm) shrink-0 text-(--sc-text-muted)" />
							<Tooltip content={<TooltipLines lines={details} />}>
								<span
									className="flex min-w-0 flex-1 flex-col @min-[32rem]:flex-row @min-[32rem]:items-center @min-[32rem]:gap-1.5"
									tabIndex={0}
								>
									<span className="min-w-0 truncate font-mono text-sc-xs @min-[32rem]:shrink-0">{name}</span>
									<span className="min-w-0 truncate font-mono text-sc-xs text-(--sc-text-muted) @min-[32rem]:flex-1">
										{wt.branch ?? wt.savedBranch ?? ""}
									</span>
								</span>
							</Tooltip>
							<WorktreeAge at={wt.removedAt} />
							<Button
								aria-label={tr("restoreLabel", { name })}
								data-saved-restore={wt.id}
								disabled={restoring !== null}
								icon={<ArchiveRestore />}
								loading={restoring === wt.id}
								onClick={() => void restore(wt, name)}
								size="sm"
								variant="ghost"
							>
								{tr("restore")}
							</Button>
						</li>
					);
				})}
			</ul>
		</WorktreeSection>
	);
}
