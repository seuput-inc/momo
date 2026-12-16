/** Run settings use the current approval shield as the toolbar button at every width. */

import { useEffect, useRef, useState } from "react";
import { idleChunk } from "../../../lib/chunk-load";
import { useT } from "../../../lib/i18n";
import { useRuntimeTabId } from "../../../stores/session-runtime-context";
import { useSettingsStore } from "../../../stores/settings";
import { useTabsStore } from "../../../stores/tabs";
import { useUiStore } from "../../../stores/ui";
import { IconButton, Popover, Skeleton, Tooltip } from "../../common";
import { APPROVAL_ICONS, ApprovalModeField, FullAccessConfirmDialog } from "./ApprovalControl";
import { DelegationField, useDelegation } from "./DelegationField";
import { useSpeedState } from "./ThinkingControl";

// Warm the code off the first screen. The mounted sections still own their live reads.
const RunSettings = idleChunk(
	() => import("./RunSettings").then(m => m.default),
	() => <Skeleton className="h-14" />,
).Component;
const OrchestrationSection = idleChunk(
	() => import("./ComposerOrchestrationSection").then(m => m.default),
	() => <Skeleton className="h-24" />,
).Component;
// A session with no advisor activity has no row to reserve space for.
const RunAdvisorRow = idleChunk(
	() => import("./AdvisorUsageRow").then(m => m.RunAdvisorRow),
	() => null,
).Component;

export function RunChip() {
	const t = useT();
	const tabId = useRuntimeTabId();
	const focused = useTabsStore(s => tabId === null || tabId === s.activeTabId);
	const open = useUiStore(s => s.runSettingsOpen) && focused;
	const show = useUiStore(s => s.openRunSettings);
	const close = useUiStore(s => s.closeRunSettings);
	const approvalMode = useSettingsStore(s => s.approvalMode);
	const speed = useSpeedState();
	const triggerRef = useRef<HTMLButtonElement>(null);
	const body = useRef<HTMLDivElement>(null);
	const [confirmFullAccess, setConfirmFullAccess] = useState(false);
	const delegation = useDelegation(open);

	// Only the selected segment is a tab stop. Opening must never pick a different permission.
	useEffect(() => {
		if (open) body.current?.querySelector<HTMLElement>('[data-approval-option][aria-checked="true"]')?.focus();
	}, [open]);

	const title = t("input.runSettings.title");
	const ApprovalGlyph = APPROVAL_ICONS[approvalMode];
	const delegationName = delegation.mode === null ? null : t(`input.delegation.mode.${delegation.mode}`);
	const full = [
		t("input.approval.title", { mode: t(`input.approval.${approvalMode}`) }),
		speed.ultrafast ? t("input.ultrafast.on") : speed.fast ? t("input.fast.on") : null,
		speed.slow ? t("input.slow.on") : null,
		delegationName === null ? null : `${t("input.delegation.title")}: ${delegationName}`,
	]
		.filter(Boolean)
		.join(", ");

	const label = `${title} · ${full}`;

	return (
		<>
			<Tooltip content={label} describe={false} hidden={open}>
				<IconButton
					aria-busy={delegation.pending || undefined}
					aria-expanded={open}
					aria-haspopup="dialog"
					data-approval={approvalMode}
					data-run-settings-trigger
					icon={<ApprovalGlyph aria-hidden />}
					label={label}
					onClick={open ? close : show}
					ref={triggerRef}
					size="sm"
					tooltip={false}
				/>
			</Tooltip>
			<Popover
				anchorRef={triggerRef}
				ariaLabel={title}
				className="[--sc-floating-mix:100%] max-h-[min(40rem,var(--sc-popover-room,calc(100dvh-6rem)))] w-[min(24rem,calc(100vw-1rem))] max-w-[min(24rem,calc(100vw-1rem))]! overflow-y-auto in-[.omp-action-sheet]:pt-0.5"
				onClose={close}
				open={open}
				placement="top-start"
			>
				<div className="flex flex-col gap-3 break-keep" ref={body}>
					<ApprovalModeField
						onRequestFullAccess={() => {
							close();
							setConfirmFullAccess(true);
						}}
					/>
					{delegation.mode !== null && (
						<DelegationField mode={delegation.mode} onPick={next => void delegation.pick(next)} />
					)}
					<RunAdvisorRow open={open} />
					<OrchestrationSection onClose={close} />
					<RunSettings onClose={close} />
				</div>
			</Popover>
			<FullAccessConfirmDialog onClose={() => setConfirmFullAccess(false)} open={confirmFullAccess} />
		</>
	);
}
