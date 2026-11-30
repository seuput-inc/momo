/**
 * The Storage tab's Clean up (after Orca's workspace cleanup list and its removal confirm, stablyai/orca
 * `components/status-bar/workspace-storage/{manager,decisions}/*` at d75eb51c, MIT; re-implemented): the person asks
 * which linked workspaces could go; each row says why it qualifies and every protection that keeps it, by name. A
 * row nothing keeps offers Remove…, whose confirm names the folder and its size and what is kept (the branch and a
 * saved copy the Work tree view restores). Nothing here runs by itself, and nothing goes without that confirm.
 */
import { EyeOff, Trash2 } from "lucide-react";
import { useState } from "react";
import type { CleanupCandidate, CleanupScan, SpaceWorktree } from "../../../shared/ipc-types";
import { basename, formatBytes } from "../../lib/format";
import { useT } from "../../lib/i18n";
import { toast } from "../../stores/toast";
import { useUiStore } from "../../stores/ui";
import { Button, ConfirmDialog, IconButton, InlineNotice } from "../common";
import { useConfirming } from "./confirming";
import { ResourceRow } from "./ResourceRow";
import { windowFacts } from "./window-facts";

type Translate = ReturnType<typeof useT>;

export function blockerList(t: Translate, candidate: Pick<CleanupCandidate, "blockers">): string {
	return candidate.blockers.map(blocker => t(`resources.blocker.${blocker}`)).join(", ");
}

export function CleanupSection({ sizes }: { sizes: readonly SpaceWorktree[] }) {
	const t = useT();
	const [scan, setScan] = useState<CleanupScan | null>(null);
	const [state, setState] = useState<"idle" | "checking" | "failed">("idle");
	const [confirm, setConfirm] = useState<CleanupCandidate | null>(null);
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
	const remove = async (candidate: CleanupCandidate) => {
		setBusy(true);
		const result = await window.omp.sessions
			.act({ kind: "remove", path: candidate.path, ...windowFacts() })
			.catch((error: unknown) => ({ kind: "failed" as const, message: String(error) }));
		setBusy(false);
		setConfirm(null);
		if (result.kind === "removed")
			toast({
				variant: "success",
				message: t("resources.cleanup.removed", { name: nameOf(candidate) }),
				action: {
					label: t("resources.cleanup.openWorkTree"),
					run: () => useUiStore.getState().openViewSheet("work"),
				},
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
	const size = confirm ? sizeOf(confirm.path) : undefined;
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
						const reasons = candidate.reasons.map(reason => t(`resources.cleanup.reason.${reason}`)).join(", ");
						return (
							<ResourceRow
								actions={
									<>
										{candidate.removable && (
											<Button
												data-resources-remove={candidate.path}
												icon={<Trash2 />}
												onClick={() => setConfirm(candidate)}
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
									"data-removable": candidate.removable,
								}}
								bytes={sizeOf(candidate.path)}
								detailBelow
								detail={
									candidate.removable ? (
										reasons
									) : (
										<span className="text-(--sc-attention-on-soft)" data-resources-kept-by>
											{t("resources.cleanup.keptBy", { list: blockerList(t, candidate) })}
										</span>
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
				confirmLabel={t("resources.cleanup.confirm.action")}
				message={
					confirm ? (
						<span className="flex flex-col gap-1" data-resources-remove-confirm>
							<span>
								{t("resources.cleanup.confirm.message", {
									path: confirm.path,
									size: size === undefined ? "?" : formatBytes(size),
								})}
							</span>
							<span>
								{confirm.branch
									? t("resources.cleanup.confirm.kept", { branch: confirm.branch })
									: t("resources.cleanup.confirm.keptDetached")}
							</span>
						</span>
					) : null
				}
				onCancel={busy ? null : () => setConfirm(null)}
				onConfirm={confirm ? () => void remove(confirm) : undefined}
				open={confirm !== null}
				title={confirm ? t("resources.cleanup.confirm.title", { name: nameOf(confirm) }) : ""}
				warning={confirm && !confirm.processesKnown ? t("resources.cleanup.confirm.processesUnknown") : undefined}
			/>
		</section>
	);
}
