/**
 * The Resources popover's Storage tab (after Orca's workspace storage panel, stablyai/orca
 * `components/status-bar/workspace-storage/{overview,table}/*` at d75eb51c, MIT; re-implemented): what each
 * workspace takes on disk, by project, each opening to its largest top-level entries; a treemap of the workspaces;
 * and what the agents' own history takes. The last measurement paints at once; Measure starts a new one in the core
 * (the page polls while it runs). Read only: removing a workspace is Wave 2's, behind its protections.
 */
import { HardDrive, RefreshCw } from "lucide-react";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import type { SpaceState, SpaceWorktree } from "../../../shared/ipc-types";
import { basename, formatAgo, formatBytes } from "../../lib/format";
import { useT } from "../../lib/i18n";
import { Button, EmptyState, InlineNotice } from "../common";
import { CleanupSection } from "./CleanupSection";
import { ResourceRow } from "./ResourceRow";
import { buildTreemap } from "./space-treemap";

/** How often the page asks again while a measurement runs. */
export const SPACE_POLL_MS = 2_000;
const TREEMAP_ASPECT = 0.28;
/** A ramp of the accent over the surface: data shares, not states, legible in both themes. */
const FILLS = [62, 50, 40, 32, 25, 19].map(
	share => `color-mix(in srgb, var(--sc-accent) ${share}%, var(--sc-surface-elevated))`,
);

type Translate = ReturnType<typeof useT>;

function worktreeName(worktree: SpaceWorktree): string {
	return worktree.name || basename(worktree.path) || worktree.path;
}

function worktreeDetail(t: Translate, worktree: SpaceWorktree): string {
	if (worktree.status !== "ok") return t(`resources.storage.status.${worktree.status}`);
	const parts: string[] = [];
	if (worktree.main) parts.push(t("resources.storage.main"));
	else if (worktree.branch) parts.push(worktree.branch);
	if (worktree.skippedEntryCount > 0)
		parts.push(t("resources.storage.skipped", { count: worktree.skippedEntryCount }));
	return parts.join(" · ");
}

export function StoragePane({ initial, scanOnOpen = false }: { initial?: SpaceState; scanOnOpen?: boolean }) {
	const t = useT();
	const [state, setState] = useState<SpaceState | null>(initial ?? null);
	const [open, setOpen] = useState<ReadonlySet<string>>(new Set());
	const asked = useRef(false);
	const read = useCallback((scan: boolean) => {
		window.omp.sessions.use({ space: true, scan }).then(setState, () => {});
	}, []);
	useEffect(() => {
		if (asked.current) return;
		asked.current = true;
		// The first open measures when nothing was ever measured; later opens paint the kept answer.
		window.omp.sessions.use({ space: true }).then(
			next => {
				setState(next);
				if ((scanOnOpen || !next.snapshot) && !next.scanning) read(true);
			},
			() => {},
		);
	}, [read, scanOnOpen]);
	useEffect(() => {
		if (!state?.scanning) return;
		const timer = window.setInterval(() => read(false), SPACE_POLL_MS);
		return () => window.clearInterval(timer);
	}, [state?.scanning, read]);
	const toggle = (key: string) =>
		setOpen(current => {
			const next = new Set(current);
			if (next.has(key)) next.delete(key);
			else next.add(key);
			return next;
		});
	const analysis = state?.snapshot?.analysis;
	const rects = useMemo(
		() =>
			buildTreemap(
				(analysis?.worktrees ?? []).map(worktree => ({
					id: worktree.path,
					label: worktreeName(worktree),
					sizeBytes: worktree.sizeBytes,
				})),
				TREEMAP_ASPECT,
			),
		[analysis],
	);

	if (!state) return <EmptyState size="sm" title={t("resources.storage.scanning")} />;
	const history = state.snapshot?.history;
	const largest = Math.max(1, ...(analysis?.worktrees ?? []).map(worktree => worktree.sizeBytes));
	return (
		<div className="flex min-h-0 flex-col gap-2" data-resources-storage>
			<div className="flex items-center gap-2 px-1">
				<span className="min-w-0 flex-1 truncate text-sc-sm text-(--sc-text-secondary)">
					{state.scanning
						? t("resources.storage.scanning")
						: analysis
							? t("resources.storage.scannedAt", { ago: formatAgo(analysis.scannedAt) })
							: t("resources.storage.never")}
				</span>
				<Button
					data-resources-scan
					disabled={state.scanning}
					icon={<RefreshCw />}
					onClick={() => read(true)}
					size="sm"
					variant="ghost"
				>
					{analysis ? t("resources.storage.rescan") : t("resources.storage.scan")}
				</Button>
			</div>
			{state.error && <InlineNotice title={t("resources.storage.failed", { error: state.error })} tone="warning" />}
			{analysis && (
				<dl className="grid grid-cols-3 gap-2 px-1">
					{[
						["total", formatBytes(analysis.totalBytes), t("resources.storage.total")],
						["reclaimable", formatBytes(analysis.reclaimableBytes), t("resources.storage.reclaimable")],
						[
							"count",
							`${analysis.scannedWorktreeCount}/${analysis.worktreeCount}`,
							t("resources.storage.worktreeCount"),
						],
					].map(([id, value, label]) => (
						<div className="min-w-0" data-resources-metric={id} key={id}>
							<dt className="truncate text-sc-xs text-(--sc-text-muted)">{label}</dt>
							<dd className="text-sc-sm font-medium tabular-nums text-(--sc-text)">{value}</dd>
						</div>
					))}
				</dl>
			)}
			{rects.length > 0 && (
				<svg
					aria-hidden
					className="h-20 w-full shrink-0 rounded-(--sc-radius-sm)"
					data-resources-treemap
					preserveAspectRatio="none"
					viewBox={`0 0 100 ${100 * TREEMAP_ASPECT}`}
				>
					{rects.map(rect => (
						<rect
							fill={FILLS[rect.index % FILLS.length]}
							height={rect.height}
							key={rect.id}
							stroke="var(--sc-surface-sidebar)"
							strokeWidth={0.4}
							vectorEffect="non-scaling-stroke"
							width={rect.width}
							x={rect.x}
							y={rect.y}
						>
							<title>{`${rect.label} · ${formatBytes(rect.sizeBytes)}`}</title>
						</rect>
					))}
				</svg>
			)}
			{analysis && (
				<ul className="flex flex-col">
					{analysis.repos.map(repo => {
						const worktrees = analysis.worktrees.filter(
							worktree => (worktree.repo ?? worktree.path) === repo.repo,
						);
						const repoKey = `r:${repo.repo}`;
						return (
							<ResourceRow
								attrs={{ "data-resources-repo": repo.repo }}
								bytes={repo.totalBytes}
								detail={t("resources.storage.worktrees", {
									scanned: repo.scannedWorktreeCount,
									total: repo.worktreeCount,
								})}
								key={repoKey}
								name={repo.name}
								onToggle={() => toggle(repoKey)}
								open={!open.has(repoKey)}
							>
								{worktrees.map(worktree => {
									const key = `w:${worktree.path}`;
									return (
										<ResourceRow
											attrs={{ "data-resources-worktree": worktree.path, "data-status": worktree.status }}
											bytes={worktree.status === "ok" ? worktree.sizeBytes : undefined}
											depth={1}
											detail={worktreeDetail(t, worktree)}
											key={key}
											name={worktreeName(worktree)}
											onToggle={worktree.topLevelItems.length > 0 ? () => toggle(key) : undefined}
											open={open.has(key)}
											share={worktree.status === "ok" ? worktree.sizeBytes / largest : undefined}
										>
											{worktree.topLevelItems.map(item => (
												<ResourceRow
													bytes={item.sizeBytes}
													depth={2}
													key={item.path || item.name}
													mono={item.kind !== "other" || item.path !== ""}
													name={
														item.kind === "other" && item.path === ""
															? t("resources.storage.other", {
																	count: worktree.omittedTopLevelItemCount,
																})
															: item.name
													}
												/>
											))}
										</ResourceRow>
									);
								})}
							</ResourceRow>
						);
					})}
				</ul>
			)}
			{analysis && <CleanupSection sizes={analysis.worktrees} />}
			{history && (
				<ul className="flex flex-col border-t border-(--sc-line) pt-1">
					<ResourceRow
						bytes={history.totalBytes}
						name={
							<span className="inline-flex items-center gap-1">
								<HardDrive aria-hidden className="size-(--sc-icon-sm)" />
								{t("resources.storage.history")}
							</span>
						}
						onToggle={() => toggle("history")}
						open={open.has("history")}
					>
						{history.rows.map(row => (
							<ResourceRow
								attrs={{ "data-resources-history": row.source }}
								bytes={row.status === "ok" ? row.bytes : undefined}
								depth={1}
								detail={row.status === "ok" ? undefined : t("resources.storage.history.missing")}
								key={row.source}
								name={t(`resources.storage.history.${row.source}`)}
							/>
						))}
					</ResourceRow>
				</ul>
			)}
		</div>
	);
}
