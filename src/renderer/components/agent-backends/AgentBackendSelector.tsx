/**
 * AgentBackendSelector — compact composer/session pill + Popover switcher for selecting
 * or inspecting the active agent backend across all 3 runtime tiers.
 *
 * Shows live availability, fallback reasons when capability/install fallback occurred,
 * missing-capability hints, and full accessible keyboard navigation (`↑/↓/Home/End/Enter/Esc`).
 * Pure injectable props/callbacks — ready for 1-line wiring in Stage 3B.
 */

import { AlertTriangle, Check, ChevronDown, RefreshCw } from "lucide-react";
import { type KeyboardEvent, useCallback, useEffect, useId, useMemo, useRef, useState } from "react";
import {
	type BackendId,
	type BackendSummary,
	backendDisplayName,
	backendIdsEqual,
	backendKey,
	type CapabilityRequirements,
	DEFAULT_PREFERENCE_ORDER,
	groupBackendsByTier,
	hasAnyCapabilityRequirement,
	missingCapabilities,
	type ResolveBackendResponse,
	redactBackendSecrets,
} from "../../../shared/agent-backends";
import { cx } from "../../lib/format";
import { type Lang, useCurrentLang } from "../../lib/i18n";
import { isImeKeyEvent } from "../../lib/ime";
import { listboxTarget } from "../../lib/listbox-nav";
import {
	Badge,
	Button,
	Card,
	IconButton,
	KeyHints,
	OptionGroup,
	OptionRow,
	Popover,
	type PopoverPlacement,
	StatusDot,
	type StatusTone,
	Tooltip,
} from "../common";
import { BackendMark } from "./BackendMark";
import { capabilityLabel, installStatusTone } from "./BackendStatusBadges";
import { getAgentBackendsCopy } from "./copy";

export interface AgentBackendSelectorProps {
	backends: readonly BackendSummary[];
	/** Explicitly selected or resolved active backend for the current session. */
	activeBackend?: BackendId | null;
	/** Optional resolution report from `resolve_backend()` to surface fallback diagnostics. */
	resolution?: ResolveBackendResponse | null;
	/** Capabilities required by the current session/task; options missing any are disabled with a reason. */
	requiredCapabilities?: CapabilityRequirements;
	preferenceOrder?: readonly BackendId[];
	disabled?: boolean;
	loading?: boolean;
	placement?: PopoverPlacement;
	onSelect?: (backend: BackendId) => void | Promise<void>;
	onRefresh?: () => void | Promise<void>;
	/** Optional language override; defaults to the active UI language (`useCurrentLang`). */
	lang?: Lang;
	className?: string;
	/** Optional classes applied directly to the trigger button (e.g. composer toolbar fold classes). */
	triggerClassName?: string;
	/** Visual variant for the trigger button; defaults to `"secondary"`. */
	triggerVariant?: "secondary" | "ghost";
}

interface SelectableOption {
	summary: BackendSummary;
	key: string;
	missing: string[];
	selectable: boolean;
}

export function AgentBackendSelector({
	backends,
	activeBackend = null,
	resolution = null,
	requiredCapabilities,
	preferenceOrder = DEFAULT_PREFERENCE_ORDER,
	disabled = false,
	loading = false,
	placement = "top-start",
	onSelect,
	onRefresh,
	lang: langOverride,
	className,
	triggerClassName,
	triggerVariant = "secondary",
}: AgentBackendSelectorProps) {
	const currentLang = useCurrentLang();
	const copy = getAgentBackendsCopy(langOverride ?? currentLang);
	const triggerRef = useRef<HTMLButtonElement>(null);
	const listboxRef = useRef<HTMLDivElement>(null);
	const listboxId = useId();
	const [open, setOpen] = useState(false);

	const effectiveActive = activeBackend ?? resolution?.backend ?? null;
	const activeSummary = useMemo(
		() => (effectiveActive ? backends.find(b => backendIdsEqual(b.backend, effectiveActive)) : undefined),
		[backends, effectiveActive],
	);

	const tiers = useMemo(() => groupBackendsByTier(backends, preferenceOrder), [backends, preferenceOrder]);

	const flatOptions = useMemo<SelectableOption[]>(() => {
		const out: SelectableOption[] = [];
		for (const tier of tiers) {
			for (const summary of tier.backends) {
				const missing = requiredCapabilities ? missingCapabilities(summary.capabilities, requiredCapabilities) : [];
				const selectable = summary.available && missing.length === 0;
				out.push({ summary, key: backendKey(summary.backend), missing, selectable });
			}
		}
		return out;
	}, [tiers, requiredCapabilities]);

	const optionIndexByKey = useMemo(() => {
		const map = new Map<string, number>();
		flatOptions.forEach((opt, index) => {
			map.set(opt.key, index);
		});
		return map;
	}, [flatOptions]);

	const initialActiveIndex = useMemo(() => {
		if (effectiveActive) {
			const exact = flatOptions.findIndex(opt => backendIdsEqual(opt.summary.backend, effectiveActive));
			if (exact >= 0) return exact;
		}
		const firstSelectable = flatOptions.findIndex(opt => opt.selectable);
		return Math.max(firstSelectable, 0);
	}, [flatOptions, effectiveActive]);

	const [activeIndex, setActiveIndex] = useState(initialActiveIndex);

	useEffect(() => {
		if (!open) return;
		setActiveIndex(initialActiveIndex);
	}, [open, initialActiveIndex]);

	const close = useCallback(() => setOpen(false), []);

	const commitOption = useCallback(
		(option: SelectableOption | undefined) => {
			if (!option?.selectable) return;
			setOpen(false);
			void onSelect?.(option.summary.backend);
		},
		[onSelect],
	);

	const handleListboxKeyDown = useCallback(
		(event: KeyboardEvent<HTMLDivElement>) => {
			if (isImeKeyEvent(event)) return;
			const target = listboxTarget(event.key, activeIndex, flatOptions.length, { wrap: true });
			if (target !== null) {
				event.preventDefault();
				setActiveIndex(target);
				return;
			}
			if (event.key === "Enter" || event.key === " ") {
				event.preventDefault();
				commitOption(flatOptions[activeIndex]);
			}
		},
		[activeIndex, flatOptions, commitOption],
	);

	const activeOption = flatOptions[activeIndex];
	const activeOptionId = activeOption ? `${listboxId}-opt-${activeOption.key}` : undefined;
	const triggerLabel = effectiveActive ? backendDisplayName(effectiveActive) : copy.selector.autoBackend;
	const triggerTone: StatusTone = resolution?.fallbackUsed
		? "warning"
		: activeSummary
			? installStatusTone(activeSummary.status)
			: "neutral";
	const triggerStatusLabel = activeSummary ? copy.installStatus[activeSummary.status] : null;
	const triggerTooltip = [
		`${copy.selector.popoverTitle}: ${triggerLabel}`,
		resolution?.fallbackUsed ? copy.selector.fallbackBadge : triggerStatusLabel,
	]
		.filter(Boolean)
		.join(" · ");
	const triggerAriaLabel = resolution?.fallbackUsed
		? `${copy.selector.ariaLabel}: ${triggerLabel} (${copy.selector.fallbackBadge})`
		: `${copy.selector.ariaLabel}: ${triggerLabel}`;

	const safeFallbackReason = resolution?.fallbackReason ? redactBackendSecrets(resolution.fallbackReason) : null;
	const requiredLabels = useMemo(() => {
		if (!requiredCapabilities || !hasAnyCapabilityRequirement(requiredCapabilities)) return [];
		const list: string[] = [];
		if (requiredCapabilities.streamingText) list.push(copy.capabilities.streaming_text.short);
		if (requiredCapabilities.streamingThinking) list.push(copy.capabilities.streaming_thinking.short);
		if (requiredCapabilities.structuredToolCalls) list.push(copy.capabilities.structured_tool_calls.short);
		if (requiredCapabilities.toolApprovals) list.push(copy.capabilities.tool_approvals.short);
		if (requiredCapabilities.midTurnSteer) list.push(copy.capabilities.mid_turn_steer.short);
		if (requiredCapabilities.interrupt) list.push(copy.capabilities.interrupt.short);
		if (requiredCapabilities.resume) list.push(copy.capabilities.resume.short);
		if (requiredCapabilities.idleHibernation) list.push(copy.capabilities.idle_hibernation.short);
		if (requiredCapabilities.mcpBridge) list.push(copy.capabilities.mcp_bridge.short);
		if (requiredCapabilities.noExternalCli) list.push(copy.capabilities.no_external_cli.short);
		return list;
	}, [requiredCapabilities, copy]);

	return (
		<div className={cx("inline-flex min-w-0 items-center", className)} data-agent-backend-selector="">
			<Tooltip content={triggerTooltip} describe={false} hidden={open}>
				<Button
					aria-controls={open ? listboxId : undefined}
					aria-expanded={open}
					aria-haspopup="listbox"
					aria-label={triggerAriaLabel}
					className={cx("max-w-64 gap-1.5 px-2", triggerClassName)}
					data-backend-selector-trigger=""
					disabled={disabled}
					onClick={() => setOpen(prev => !prev)}
					ref={triggerRef}
					size="sm"
					trailingIcon={
						<ChevronDown
							aria-hidden
							className="omp-composer-chevron size-(--sc-icon-sm) text-(--sc-text-muted)"
						/>
					}
					variant={triggerVariant}
				>
					{effectiveActive ? (
						<span className="omp-backend-mark">
							<BackendMark backend={effectiveActive} className="size-4" />
							<StatusDot className="omp-backend-mark-dot" decorative tone={triggerTone} />
						</span>
					) : (
						<StatusDot decorative tone={triggerTone} />
					)}
					<span className="omp-composer-backend-label min-w-0 truncate">{triggerLabel}</span>
					{resolution?.fallbackUsed && (
						<Badge
							className="omp-composer-backend-badge"
							data-selector-fallback-pill=""
							size="xs"
							variant="warning"
						>
							{copy.selector.fallbackBadge}
						</Badge>
					)}
				</Button>
			</Tooltip>

			<Popover
				anchorRef={triggerRef}
				ariaLabel={copy.selector.popoverTitle}
				className="w-80 p-0"
				onClose={close}
				open={open}
				placement={placement}
			>
				<div className="flex flex-col">
					<div className="flex items-center justify-between gap-2 border-b border-(--sc-divider) px-3 py-2">
						<span className="text-sc-sm font-semibold text-(--sc-text)">{copy.selector.popoverTitle}</span>
						{onRefresh && (
							<IconButton
								data-selector-refresh=""
								icon={<RefreshCw aria-hidden />}
								label={copy.selector.refreshLabel}
								loading={loading}
								onClick={() => void onRefresh()}
								size="sm"
							/>
						)}
					</div>

					{resolution?.fallbackUsed && (
						<Card
							className="mx-2.5 mt-2 flex items-start gap-2 border-(--sc-warning)"
							data-selector-fallback-banner=""
							padding="sm"
							role="status"
							surface="2"
						>
							<AlertTriangle aria-hidden className="mt-0.5 size-(--sc-icon-sm) shrink-0 text-(--sc-warning)" />
							<div className="flex min-w-0 flex-1 flex-col gap-0.5 text-sc-xs">
								<span className="font-medium text-(--sc-text)">{copy.selector.fallbackTitle}</span>
								{safeFallbackReason && (
									<span className="break-words text-(--sc-text-secondary)" data-selector-fallback-reason="">
										{safeFallbackReason}
									</span>
								)}
								{resolution.skipped && resolution.skipped.length > 0 && (
									<span className="text-(--sc-text-muted)" data-selector-skipped="">
										{copy.selector.skippedPrefix}{" "}
										{resolution.skipped.map(s => backendDisplayName(s.backend)).join(", ")}
									</span>
								)}
							</div>
						</Card>
					)}

					{requiredLabels.length > 0 && (
						<div
							className="flex flex-wrap items-center gap-1 border-b border-(--sc-divider) px-3 py-1.5 text-sc-xs text-(--sc-text-muted)"
							data-selector-required-caps=""
						>
							<span>{copy.selector.requiresPrefix}</span>
							{requiredLabels.map(label => (
								<Badge key={label} size="xs" variant="info">
									{label}
								</Badge>
							))}
						</div>
					)}

					<div
						aria-activedescendant={activeOptionId}
						aria-label={copy.selector.popoverTitle}
						className="max-h-72 overflow-y-auto p-1.5 outline-none"
						data-selector-listbox=""
						id={listboxId}
						onKeyDown={handleListboxKeyDown}
						ref={listboxRef}
						role="listbox"
						tabIndex={0}
					>
						{flatOptions.length === 0 ? (
							<div className="px-3 py-4 text-center text-sc-sm text-(--sc-text-muted)">
								{copy.selector.noOptions}
							</div>
						) : (
							tiers.map(tier => {
								if (tier.backends.length === 0) return null;
								return (
									<OptionGroup
										count={tier.backends.length}
										data-selector-tier={tier.kind}
										key={tier.kind}
										label={copy.tiers[tier.kind].title}
									>
										{tier.backends.map(summary => {
											const key = backendKey(summary.backend);
											const index = optionIndexByKey.get(key) ?? -1;
											const option = index >= 0 ? flatOptions[index] : undefined;
											const isSelected = backendIdsEqual(effectiveActive, summary.backend);
											const isActive = index === activeIndex;
											const isDisabled = !option?.selectable;
											const missingList = option?.missing ?? [];
											const safeVersion = summary.version
												? redactBackendSecrets(summary.version)
												: undefined;
											const statusHint =
												missingList.length > 0
													? `${copy.selector.missingCapsPrefix} ${missingList.map(m => capabilityLabel(m, copy)).join(", ")}`
													: !summary.available
														? copy.installStatus[summary.status]
														: copy.authReadiness[summary.authReadiness];

											return (
												<OptionRow
													active={isActive}
													aria-disabled={isDisabled || undefined}
													data-selector-option={key}
													disabled={isDisabled}
													id={`${listboxId}-opt-${key}`}
													key={key}
													onClick={() => commitOption(option)}
													onPointerMove={() => {
														if (index >= 0 && index !== activeIndex) setActiveIndex(index);
													}}
													pointerMoves
													selected={isSelected}
													size="md"
												>
													<BackendMark backend={summary.backend} />
													<span className="flex min-w-0 flex-1 flex-col">
														<span className="flex items-center gap-1.5">
															<span className="truncate text-sc-sm font-medium text-(--sc-text)">
																{summary.displayName}
															</span>
															{safeVersion && (
																<span className="shrink-0 font-mono text-sc-2xs text-(--sc-text-muted)">
																	v{safeVersion.replace(/^v/i, "")}
																</span>
															)}
														</span>
														<span className="truncate text-sc-xs text-(--sc-text-muted)">
															{statusHint}
														</span>
													</span>
													<StatusDot decorative tone={installStatusTone(summary.status)} />
													{isSelected && (
														<Check
															aria-label={copy.selector.selectedLabel}
															className="size-(--sc-icon-sm) shrink-0 text-(--sc-accent)"
														/>
													)}
												</OptionRow>
											);
										})}
									</OptionGroup>
								);
							})
						)}
					</div>

					<KeyHints
						hints={[
							{ keys: ["↑", "↓"], label: copy.selector.hintMove },
							{ keys: ["↵"], label: copy.selector.hintSelect },
							{ keys: ["⎋"], label: copy.selector.hintClose },
						]}
					/>
				</div>
			</Popover>
		</div>
	);
}
