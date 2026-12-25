/**
 * The Storage tab's Clean up (after Orca's workspace cleanup list and its delete review, stablyai/orca
 * `components/status-bar/workspace-storage/{manager,decisions}/*` and `components/workspace-cleanup/*` at d75eb51c,
 * MIT; re-implemented): the person asks which linked workspaces could go; each row says why it qualifies and every
 * protection on it, by name. Deleting is real (nothing is saved, it cannot be brought back), so it goes as Orca lets a
 * person delete: never past what guards something running or open (`BLOCKS_MANUAL_REMOVAL`), and past work that
 * exists nowhere else (`NEEDS_FORCE_APPROVAL`: uncommitted, unpushed, ignored files) only after a second confirm that
 * names that work. Nothing here runs by itself.
 */

import { EyeOff, Trash2 } from "lucide-react";
import { useState } from "react";
import { BLOCKS_MANUAL_REMOVAL, NEEDS_FORCE_APPROVAL } from "../../../shared/cleanup-blocker-sets";
import type {
	CleanupBlocker,
	CleanupCandidate,
	CleanupScan,
	RemovalIdentity,
	RemovalWork,
	SpaceWorktree,
} from "../../../shared/ipc-types";
import { errorDetail } from "../../lib/error-detail";
import { basename, formatBytes } from "../../lib/format";
import { useT } from "../../lib/i18n";
import { toast } from "../../stores/toast";
import { Button, ConfirmDialog, IconButton, InlineNotice } from "../common";
import { useConfirming } from "./confirming";
import { ResourceRow } from "./ResourceRow";
import { windowFacts } from "./window-facts";

type Translate = ReturnType<typeof useT>;

export function blockerList(t: Translate, candidate: { blockers: readonly CleanupBlocker[] }): string {
	return candidate.blockers.map(blocker => t(`resources.blocker.${blocker}`)).join(", ");
}

/** One kind of work a forced delete loses, and every name or commit of it the approval covers. */
interface WorkLine {
	line: string;
	items?: string[];
}

/**
 * The work a forced delete loses, read by the core right now (`disk.removalWork`): every changed and every ignored
 * file and every commit nothing else holds, each listed in full (re-review B7: what Delete anyway approves is all there
 * to read), and whether the branch keeps the commits.
 */
function workLines(
	t: Translate,
	work: RemovalWork,
	needs: readonly CleanupBlocker[],
	branch: string | undefined,
	branchKept: boolean,
): WorkLine[] {
	const lines: WorkLine[] = [];
	if (work.dirty.length > 0)
		lines.push({
			line: t("resources.cleanup.force.dirty", { count: work.dirty.length }),
			items: work.dirty.map(mark => mark.path),
		});
	if (work.ignored.length > 0)
		lines.push({
			line: t("resources.cleanup.force.ignored", { count: work.ignored.length }),
			items: work.ignored.map(mark => mark.path),
		});
	if (work.commits.length > 0)
		lines.push({
			line:
				branchKept && branch
					? t("resources.cleanup.force.commitsKept", { count: work.commits.length, branch })
					: t("resources.cleanup.force.commitsLost", { count: work.commits.length }),
			items: work.commits.map(commit => commit.slice(0, 12)),
		});
	for (const blocker of needs)
		if (blocker !== "dirty-files" && blocker !== "ignored-files" && blocker !== "unpushed-commits")
			lines.push({ line: t(`resources.blocker.${blocker}`) });
	return lines;
}

/** Approval of the second confirm: exactly the work the core read and who the workspace was then. */
interface Approval {
	work: RemovalWork;
	needs: CleanupBlocker[];
	branchKept: boolean;
	identity?: RemovalIdentity;
}

const hardOf = (candidate: CleanupCandidate) => candidate.blockers.filter(b => BLOCKS_MANUAL_REMOVAL.has(b));
const riskyOf = (candidate: CleanupCandidate) => candidate.blockers.filter(b => NEEDS_FORCE_APPROVAL.has(b));

export function CleanupSection({ sizes }: { sizes: readonly SpaceWorktree[] }) {
	const t = useT();
	const [scan, setScan] = useState<CleanupScan | null>(null);
	const [state, setState] = useState<"idle" | "checking" | "failed">("idle");
	const [confirm, setConfirm] = useState<{
		candidate: CleanupCandidate;
		step: "first" | "force";
		/** The second confirm: exactly what the core read, which Delete anyway approves and nothing else. */
		approval?: Approval;
	} | null>(null);
	const [busy, setBusy] = useState(false);
	useConfirming(confirm !== null);
	const check = async () => {
		setState("checking");
		const next = await window.omp.sessions.use({ cleanup: true, ...windowFacts() }).catch(() => null);
		setScan(next);
		setState(next ? "idle" : "failed");
	};
	const sizeOf = (path: string) => sizes.find(row => row.path === path)?.sizeBytes;
	const nameOf = (candidate: CleanupCandidate) => basename(candidate.path) || candidate.path;
	const remove = async (candidate: CleanupCandidate, approval?: Approval) => {
		setBusy(true);
		const result = await window.omp.sessions
			.act({
				kind: "remove",
				path: candidate.path,
				...(approval
					? {
							approved: approval.needs,
							approvedWork: approval.work,
							...(approval.identity ? { approvedIdentity: approval.identity } : {}),
						}
					: {}),
				...windowFacts(),
			})
			.catch((error: unknown) => ({ kind: "failed" as const, message: errorDetail(error) }));
		setBusy(false);
		// Work that exists nowhere else: the second confirm lists exactly what the core read now.
		if (result.kind === "kept" && result.work) {
			setConfirm({
				candidate,
				step: "force",
				approval: {
					work: result.work,
					needs: result.needsApproval ?? [],
					branchKept: result.branchKept ?? true,
					...(result.identity ? { identity: result.identity } : {}),
				},
			});
			return;
		}
		setConfirm(null);
		if (result.kind === "removed")
			toast({
				variant: "success",
				message: t(result.branchDeleted ? "resources.cleanup.removedMerged" : "resources.cleanup.removed", {
					name: nameOf(candidate),
				}),
			});
		else if (result.kind === "kept")
			toast({
				variant: "warning",
				message: t("resources.cleanup.keptNow", {
					name: nameOf(candidate),
					list: result.blockers.length > 0 ? blockerList(t, result) : (result.reason ?? ""),
				}),
			});
		else if (result.kind === "failed")
			toast({ variant: "warning", message: t("resources.action.failed", { message: result.message }) });
		await check();
	};
	const dismiss = async (candidate: CleanupCandidate, dismissed: boolean) => {
		await window.omp.sessions.act({ kind: "dismiss", path: candidate.path, dismissed });
		await check();
	};
	const linked = (scan?.candidates ?? []).filter(candidate => !candidate.main && candidate.repo);
	const target = confirm?.candidate;
	const size = target ? sizeOf(target.path) : undefined;
	const first = confirm?.step === "first";
	const approval = confirm?.approval;
	return (
		<section className="flex flex-col gap-1 border-t border-(--sc-line) pt-1" data-resources-cleanup>
			<div className="flex items-center gap-2 px-1">
				<span className="min-w-0 flex-1 truncate text-sc-xs font-medium text-(--sc-text-secondary)">
					{t("resources.cleanup.title")}
				</span>
				<Button
					data-resources-cleanup-check
					disabled={state === "checking"}
					onClick={() => void check()}
					size="sm"
					variant="ghost"
				>
					{state === "checking" ? t("resources.cleanup.checking") : t("resources.cleanup.check")}
				</Button>
			</div>
			{state === "failed" && <InlineNotice title={t("resources.cleanup.failed")} tone="warning" />}
			{scan && linked.length === 0 && (
				<p className="px-1 text-sc-md text-(--sc-text-muted)">{t("resources.cleanup.none")}</p>
			)}
			{linked.length > 0 && (
				<ul className="flex flex-col">
					{linked.map(candidate => {
						const dismissed = candidate.blockers.includes("dismissed");
						const hard = hardOf(candidate);
						const work = riskyOf(candidate);
						const reasons = candidate.reasons.map(reason => t(`resources.cleanup.reason.${reason}`)).join(", ");
						return (
							<ResourceRow
								actions={
									<>
										{hard.length === 0 && (
											<Button
												data-resources-remove={candidate.path}
												icon={<Trash2 />}
												onClick={() => setConfirm({ candidate, step: "first" })}
												size="sm"
												variant="secondary"
											>
												{t("resources.cleanup.remove")}
											</Button>
										)}
										<IconButton
											icon={<EyeOff />}
											label={t(dismissed ? "resources.cleanup.unignore" : "resources.cleanup.ignore")}
											onClick={() => void dismiss(candidate, !dismissed)}
											size="sm"
										/>
									</>
								}
								attrs={{
									"data-resources-candidate": candidate.path,
									"data-removable": hard.length === 0,
								}}
								bytes={sizeOf(candidate.path)}
								detailBelow
								detail={
									hard.length > 0 ? (
										<span className="text-(--sc-attention-on-soft)" data-resources-kept-by>
											{t("resources.cleanup.keptBy", { list: blockerList(t, { blockers: hard }) })}
										</span>
									) : work.length > 0 ? (
										<span className="text-(--sc-attention-on-soft)" data-resources-needs-review>
											{t("resources.cleanup.needsReview", { list: blockerList(t, { blockers: work }) })}
										</span>
									) : (
										reasons
									)
								}
								key={candidate.path}
								name={basename(candidate.path) || candidate.path}
								title={candidate.path}
							/>
						);
					})}
				</ul>
			)}
			<ConfirmDialog
				busy={busy}
				confirmLabel={t(first ? "resources.cleanup.confirm.action" : "resources.cleanup.force.action")}
				consequence={
					target && first && !target.processesKnown ? t("resources.cleanup.confirm.processesUnknown") : undefined
				}
				onCancel={busy ? null : () => setConfirm(null)}
				onConfirm={
					target
						? () => {
								// The first Delete asks the core; work that exists nowhere else comes back as the second
								// confirm, whose Delete anyway approves exactly that.
								void remove(target, first ? undefined : approval);
							}
						: undefined
				}
				open={confirm !== null}
				title={
					target
						? t(first ? "resources.cleanup.confirm.title" : "resources.cleanup.force.title", {
								name: nameOf(target),
							})
						: ""
				}
			>
				{target ? (
					first ? (
						<span className="flex flex-col gap-1" data-resources-remove-confirm>
							<span>
								{t("resources.cleanup.confirm.message", {
									path: target.path,
									size: size === undefined ? "?" : formatBytes(size),
								})}
							</span>
							<span>
								{!target.branch
									? t("resources.cleanup.confirm.keptDetached")
									: target.reasons.includes("merged")
										? t("resources.cleanup.confirm.keptMerged", { branch: target.branch })
										: t("resources.cleanup.confirm.kept", { branch: target.branch })}
							</span>
						</span>
					) : (
						<span className="flex flex-col gap-1" data-resources-force-confirm>
							<span>{t("resources.cleanup.force.intro")}</span>
							{approval && (
								<ul className="flex list-disc flex-col gap-0.5 pl-4">
									{workLines(t, approval.work, approval.needs, target.branch, approval.branchKept).map(
										({ line, items }) => (
											<li className="break-words" key={line}>
												{line}
												{items && (
													<ul className="mt-0.5 max-h-28 overflow-y-auto font-mono text-sc-xs break-all text-(--sc-text-muted) select-text">
														{items.map(item => (
															<li data-resources-approved-item key={item}>
																{item}
															</li>
														))}
													</ul>
												)}
											</li>
										),
									)}
								</ul>
							)}
							<span>{t("resources.cleanup.force.outro")}</span>
						</span>
					)
				) : null}
			</ConfirmDialog>
		</section>
	);
}
