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
import type { CleanupBlocker, CleanupCandidate, CleanupScan, SpaceWorktree } from "../../../shared/ipc-types";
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

/** The work a forced delete loses, in words. */
function workList(t: Translate, candidate: CleanupCandidate, risky: readonly CleanupBlocker[]): string {
	return risky
		.map(blocker => {
			if (blocker === "dirty-files" && candidate.dirtyFileCount > 0)
				return `${t("resources.blocker.dirty-files")} (${candidate.dirtyFileCount})`;
			if (blocker === "unpushed-commits" && candidate.unpushedCount)
				return `${t("resources.blocker.unpushed-commits")} (${candidate.unpushedCount})`;
			if (blocker === "ignored-files" && candidate.atRiskFiles.length > 0)
				return t("resources.cleanup.force.ignoredFiles", { files: candidate.atRiskFiles.join(", ") });
			return t(`resources.blocker.${blocker}`);
		})
		.join("; ");
}

const hardOf = (candidate: CleanupCandidate) => candidate.blockers.filter(b => BLOCKS_MANUAL_REMOVAL.has(b));
const riskyOf = (candidate: CleanupCandidate) => candidate.blockers.filter(b => NEEDS_FORCE_APPROVAL.has(b));

export function CleanupSection({ sizes }: { sizes: readonly SpaceWorktree[] }) {
	const t = useT();
	const [scan, setScan] = useState<CleanupScan | null>(null);
	const [state, setState] = useState<"idle" | "checking" | "failed">("idle");
	const [confirm, setConfirm] = useState<{ candidate: CleanupCandidate; step: "first" | "force" } | null>(null);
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
	const remove = async (candidate: CleanupCandidate, approved: CleanupBlocker[]) => {
		setBusy(true);
		const result = await window.omp.sessions
			.act({ kind: "remove", path: candidate.path, approved, ...windowFacts() })
			.catch((error: unknown) => ({ kind: "failed" as const, message: String(error) }));
		setBusy(false);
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
	const risky = target ? riskyOf(target) : [];
	const first = confirm?.step === "first";
	return (
		<section className="flex flex-col gap-1 border-t border-(--sc-border-subtle) pt-1" data-resources-cleanup>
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
				<p className="px-1 text-sc-xs text-(--sc-text-muted)">{t("resources.cleanup.none")}</p>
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
				message={
					target ? (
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
							<span data-resources-force-confirm>
								{t("resources.cleanup.force.message", { list: workList(t, target, risky) })}
							</span>
						)
					) : null
				}
				onCancel={busy ? null : () => setConfirm(null)}
				onConfirm={
					target
						? () => {
								if (first && risky.length > 0) setConfirm({ candidate: target, step: "force" });
								else void remove(target, first ? [] : risky);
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
				warning={
					target && first && !target.processesKnown ? t("resources.cleanup.confirm.processesUnknown") : undefined
				}
			/>
		</section>
	);
}
