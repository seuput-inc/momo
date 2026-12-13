/**
 * The composer's ONE Run chip: a single trigger and a single popover for everything that tunes how the session
 * runs — Mode (Goal, Autopilot), Tool approval, Delegation, Orchestration (the role pools), then Fast mode,
 * Advanced and Model roles. It replaces the four triggers (Mode, Run settings, Delegation, Workflow) the toolbar used
 * to carry (#253 folded the Workflow button in).
 * Thinking is not here: the model picker holds it, beside the model it belongs to (the owner's call, 3 Dec 2026).
 *
 * The chip says the state without opening: its text is the active modes ("Goal"), else the Run settings
 * title; trailing glyphs show the tool-approval shield and fast/slow. Delegation draws nothing on it (the
 * popover holds it and the accessible name spells it); it paints accent while a mode is on (`data-active`, plain
 * CSS in components.css: never a class tied against the Button's own variant classes); its accessible name spells the
 * whole state. `useUiStore.openModes(tab)`
 * (palette, goal dock, Settings › Features) opens the popover on that mode in the focused pane; closing clears it.
 * Granting full access closes the popover first and then confirms in a Dialog.
 */

import { ChevronDown, SlidersHorizontal, Turtle, Zap } from "lucide-react";
import { useEffect, useRef, useState } from "react";
import { idleChunk } from "../../../lib/chunk-load";
import { useT } from "../../../lib/i18n";
import { useRuntimeTabId } from "../../../stores/session-runtime-context";
import { useSettingsStore } from "../../../stores/settings";
import { useTabsStore } from "../../../stores/tabs";
import { useUiStore } from "../../../stores/ui";
import { Button, Popover, Skeleton, Tooltip } from "../../common";
import { APPROVAL_ICONS, ApprovalModeField, FullAccessConfirmDialog } from "./ApprovalControl";
import { type ComposerModeId, MODE_ICONS, ModesSection, useComposerModes } from "./ComposerModes";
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
	const activeTabId = useTabsStore(s => s.activeTabId);
	// openModes() is app-wide; only the focused pane's composer answers it.
	const requested = useUiStore(s => s.modesOpen) && (tabId === null || tabId === activeTabId);
	const requestedTab = useUiStore(s => s.modesTab);
	const closeModes = useUiStore(s => s.closeModes);
	const approvalMode = useSettingsStore(s => s.approvalMode);

	const modes = useComposerModes();
	const speed = useSpeedState();
	const triggerRef = useRef<HTMLButtonElement>(null);
	const [open, setOpen] = useState(false);
	const [tab, setTab] = useState<ComposerModeId | null>(null);
	// Opened from the chip, the section shows the tab's first mode and keeps following it until the person picks a
	// tab: on a run's new tab the Autopilot state can arrive after the sheet opened (until then the tab shows no mode,
	// or the run's underlying Goal), and a section left on Goal had none of the run's controls (open the screen, End).
	const [followsModes, setFollowsModes] = useState(false);
	const [confirmFullAccess, setConfirmFullAccess] = useState(false);
	const delegation = useDelegation(open);

	useEffect(() => {
		if (!requested) return;
		setTab(requestedTab);
		setOpen(true);
	}, [requested, requestedTab]);

	const close = () => {
		setOpen(false);
		setFollowsModes(false);
		if (useUiStore.getState().modesOpen) closeModes();
	};

	const first = modes.shown[0];
	useEffect(() => {
		if (open && followsModes && first) setTab(first);
	}, [open, followsModes, first]);
	const body = useRef<HTMLDivElement>(null);
	// The popover starts on the Mode section's tab stop (the selected tab), not on its first control.
	useEffect(() => {
		if (!open) return;
		body.current?.querySelector<HTMLElement>('[data-composer-modes-section] [role="tab"][tabindex="0"]')?.focus();
	}, [open]);
	const title = t("input.runSettings.title");
	const ApprovalGlyph = APPROVAL_ICONS[approvalMode];
	const delegationName = delegation.mode === null ? null : t(`input.delegation.mode.${delegation.mode}`);
	const full = [
		modes.fullName,
		speed.ultrafast ? t("input.ultrafast.on") : speed.fast ? t("input.fast.on") : null,
		speed.slow ? t("input.slow.on") : null,
		t("input.approval.title", { mode: t(`input.approval.${approvalMode}`) }),
		delegationName === null ? null : `${t("input.delegation.title")}: ${delegationName}`,
	]
		.filter(Boolean)
		.join(", ");

	return (
		<>
			<Tooltip
				content={full}
				describe={false}
				// Open, the popover says it all; the tooltip otherwise sat over the popover's last rows.
				hidden={open}
			>
				<Button
					aria-busy={delegation.pending || undefined}
					aria-expanded={open}
					aria-haspopup="dialog"
					aria-label={`${title}: ${full}`}
					className="omp-composer-chip omp-composer-fold-2"
					data-active={modes.shown.length > 0 ? "" : undefined}
					data-approval={approvalMode}
					data-mode={first}
					data-run-settings-trigger
					icon={first ? MODE_ICONS[first] : <SlidersHorizontal aria-hidden />}
					onClick={() => {
						if (open) {
							close();
							return;
						}
						setTab(first ?? null);
						setFollowsModes(true);
						setOpen(true);
					}}
					ref={triggerRef}
					size="sm"
					trailingIcon={<ChevronDown aria-hidden className="omp-composer-chevron text-(--sc-text-subtle)" />}
					variant="ghost"
				>
					<span className="omp-composer-control-label max-w-64 truncate">{modes.summary ?? title}</span>
					{modes.shown.length > 1 && <span className="omp-composer-count">{modes.shown.length}</span>}
					<span className="omp-composer-glyphs">
						<ApprovalGlyph aria-hidden data-approval={approvalMode} />
						{speed.fast && (
							<Zap
								aria-hidden
								className="text-(--sc-accent)"
								data-speed={speed.ultrafast ? "ultrafast" : "fast"}
								fill={speed.ultrafast ? "currentColor" : "none"}
							/>
						)}
						{speed.slow && <Turtle aria-hidden data-speed="slow" />}
					</span>
				</Button>
			</Tooltip>
			<Popover
				anchorRef={triggerRef}
				ariaLabel={title}
				// No title row: the dialog is named by `ariaLabel`, the chip that opened it already says "Run settings", and the
				// Mode section's own label is the first line. On a phone the drag handle is the sheet's whole head, so the
				// surface's top padding under it drops to 2 px (#259: the header took a row and a half of the sheet).
				className="max-h-[min(40rem,var(--sc-popover-room,calc(100dvh-6rem)))] w-[min(24rem,calc(100vw-1rem))] max-w-[min(24rem,calc(100vw-1rem))]! overflow-y-auto in-[.omp-action-sheet]:pt-0.5"
				onClose={close}
				open={open}
				placement="top-start"
			>
				<div className="flex flex-col gap-3 break-keep" ref={body}>
					<ModesSection
						active={modes.active}
						onClose={close}
						onTabChange={next => {
							setFollowsModes(false);
							setTab(next);
						}}
						tab={tab}
					/>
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
