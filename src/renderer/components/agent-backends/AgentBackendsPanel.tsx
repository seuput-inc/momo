/**
 * AgentBackendsPanel — Settings surface for the 3-backend multi-agent runtime.
 *
 * Displays Provider CLI, OMP (Optional Adapter), and Direct LLM API tiers with live availability,
 * version, discovery source, auth readiness, capability pills, capability filtering, re-detect,
 * per-backend health checks, and default backend selection.
 *
 * Pure injectable props/callbacks — ready for 1-line wiring to core RPC in Stage 3B.
 */

import { Activity, AlertTriangle, Check, Cpu, RefreshCw, Sparkles } from "lucide-react";
import { useId, useMemo, useState } from "react";
import {
	type BackendId,
	type BackendSummary,
	backendIdsEqual,
	backendKey,
	backendMeta,
	type CapabilityRequirements,
	DEFAULT_PREFERENCE_ORDER,
	filterBackendsByCapabilities,
	groupBackendsByTier,
	type HealthCheckResponse,
	hasAnyCapabilityRequirement,
	redactBackendSecrets,
} from "../../../shared/agent-backends";
import { cx, formatClock } from "../../lib/format";
import { type Lang, useCurrentLang } from "../../lib/i18n";
import { Badge, Button, Card, Chip, EmptyState, PathText, SectionLabel, Tooltip } from "../common";
import { BackendMark } from "./BackendMark";
import {
	authReadinessVariant,
	CapabilityPills,
	type DisplayedCapabilityKey,
	healthStatusVariant,
	installStatusVariant,
	PANEL_FILTER_CAPABILITIES,
} from "./BackendStatusBadges";
import { type AgentBackendsCopy, getAgentBackendsCopy } from "./copy";

export interface AgentBackendsPanelProps {
	backends: readonly BackendSummary[];
	defaultBackend?: BackendId | null;
	preferenceOrder?: readonly BackendId[];
	/** Latest per-backend health check responses keyed by `backendKey(id)` (canonical name). */
	healthByBackend?: Readonly<Record<string, HealthCheckResponse>>;
	/** Canonical backend key currently running a health check, if any. */
	checkingBackendKey?: string | null;
	/** True while `detect_backends` is scanning the host. */
	detecting?: boolean;
	/** Epoch ms of the last scan (`DetectBackendsResponse.scannedAtMs`). */
	scannedAtMs?: number | null;
	/** Optional surface-level error message (redacted defensively before display). */
	error?: string | null;
	onDetect?: () => void | Promise<void>;
	onHealthCheck?: (backend: BackendId) => void | Promise<void>;
	onSelectDefault?: (backend: BackendId) => void | Promise<void>;
	/** Optional language override; defaults to the active UI language (`useCurrentLang`). */
	lang?: Lang;
	className?: string;
}

function toggleRequirement(prev: CapabilityRequirements, key: DisplayedCapabilityKey): CapabilityRequirements {
	switch (key) {
		case "streaming_text":
			return { ...prev, streamingText: !prev.streamingText };
		case "structured_tool_calls":
			return { ...prev, structuredToolCalls: !prev.structuredToolCalls };
		case "resume":
			return { ...prev, resume: !prev.resume };
		case "idle_hibernation":
			return { ...prev, idleHibernation: !prev.idleHibernation };
		case "mcp_bridge":
			return { ...prev, mcpBridge: !prev.mcpBridge };
		case "no_external_cli":
			return { ...prev, noExternalCli: !prev.noExternalCli };
	}
}

function isRequirementActive(req: CapabilityRequirements, key: DisplayedCapabilityKey): boolean {
	switch (key) {
		case "streaming_text":
			return Boolean(req.streamingText);
		case "structured_tool_calls":
			return Boolean(req.structuredToolCalls);
		case "resume":
			return Boolean(req.resume);
		case "idle_hibernation":
			return Boolean(req.idleHibernation);
		case "mcp_bridge":
			return Boolean(req.mcpBridge);
		case "no_external_cli":
			return Boolean(req.noExternalCli);
	}
}

interface BackendRowProps {
	summary: BackendSummary;
	isDefault: boolean;
	health?: HealthCheckResponse;
	checking: boolean;
	copy: AgentBackendsCopy;
	onHealthCheck?: (backend: BackendId) => void | Promise<void>;
	onSelectDefault?: (backend: BackendId) => void | Promise<void>;
}

function BackendRow({ summary, isDefault, health, checking, copy, onHealthCheck, onSelectDefault }: BackendRowProps) {
	const key = backendKey(summary.backend);
	const meta = backendMeta(summary.backend);
	const effectivePath = health?.executablePath ?? summary.executablePath;
	const rawVersion = health?.version ?? summary.version;
	const safeVersion = rawVersion ? redactBackendSecrets(rawVersion) : undefined;
	const rawDetail = health?.detail ?? summary.detail;
	const safeDetail = rawDetail ? redactBackendSecrets(rawDetail) : undefined;
	const authReadiness = health?.authReadiness ?? summary.authReadiness;
	const installStatus = health?.installStatus ?? summary.status;
	const isAvailable = health ? health.healthy : summary.available;
	const statusBadgeVariant = health ? healthStatusVariant(health.status) : installStatusVariant(installStatus);
	const statusBadgeLabel = health ? copy.healthStatus[health.status] : copy.installStatus[installStatus];
	const checkedClock = health ? formatClock(health.checkedAtMs) : "";

	return (
		<li
			className="flex flex-col gap-2 px-3 py-2.5 sm:flex-row sm:items-start sm:justify-between"
			data-backend-key={key}
			data-backend-row=""
		>
			<div className="flex min-w-0 flex-1 items-start gap-2.5">
				<span className="mt-0.5 shrink-0">
					<BackendMark backend={summary.backend} />
				</span>
				<div className="flex min-w-0 flex-1 flex-col gap-1">
					<div className="flex flex-wrap items-center gap-1.5">
						<span className="text-sc-md font-medium text-(--sc-text)">{summary.displayName}</span>
						{meta.optional && (
							<Badge size="xs" variant="muted">
								{copy.optionalTag}
							</Badge>
						)}
						{isDefault && (
							<Badge data-backend-default-badge="" size="xs" variant="accent">
								<Check aria-hidden />
								{copy.defaultTag}
							</Badge>
						)}
						<Badge
							data-backend-status={health?.status ?? installStatus}
							dot
							size="xs"
							variant={statusBadgeVariant}
						>
							{statusBadgeLabel}
						</Badge>
						<Badge data-backend-auth={authReadiness} size="xs" variant={authReadinessVariant(authReadiness)}>
							{copy.authReadiness[authReadiness]}
						</Badge>
						{safeVersion && (
							<span className="font-mono text-sc-xs text-(--sc-text-muted)" data-backend-version="">
								v{safeVersion.replace(/^v/i, "")}
							</span>
						)}
						{summary.source && (
							<span className="text-sc-xs text-(--sc-text-muted)" data-backend-source={summary.source}>
								{copy.discoverySource[summary.source]}
							</span>
						)}
					</div>

					{(effectivePath || safeDetail || checkedClock) && (
						<div className="flex flex-wrap items-center gap-x-3 gap-y-0.5 text-sc-xs text-(--sc-text-muted)">
							{effectivePath && <PathText className="max-w-full" path={effectivePath} />}
							{safeDetail && (
								<span className="min-w-0 break-words" data-backend-detail="">
									{safeDetail}
								</span>
							)}
							{checkedClock && (
								<span className="shrink-0 tabular-nums" data-backend-checked-at="">
									{copy.checkedAt(checkedClock)}
								</span>
							)}
						</div>
					)}

					<CapabilityPills capabilities={summary.capabilities} copy={copy} />
				</div>
			</div>

			<div className="flex shrink-0 flex-wrap items-center gap-1.5 sm:pt-0.5">
				{onHealthCheck && (
					<Button
						data-backend-health-btn={key}
						icon={<Activity aria-hidden />}
						loading={checking}
						onClick={() => void onHealthCheck(summary.backend)}
						size="sm"
						variant="ghost"
					>
						{checking ? copy.checkingHealth : copy.checkHealth}
					</Button>
				)}
				{onSelectDefault && (
					<Button
						aria-pressed={isDefault}
						data-backend-select-default={key}
						disabled={isDefault || !isAvailable}
						disabledReason={!isAvailable && !isDefault ? copy.unavailableReason : undefined}
						icon={isDefault ? <Check aria-hidden /> : undefined}
						onClick={() => void onSelectDefault(summary.backend)}
						size="sm"
						variant={isDefault ? "secondary" : "secondary"}
					>
						{isDefault ? copy.activeDefault : copy.setDefault}
					</Button>
				)}
			</div>
		</li>
	);
}

export function AgentBackendsPanel({
	backends,
	defaultBackend = null,
	preferenceOrder = DEFAULT_PREFERENCE_ORDER,
	healthByBackend,
	checkingBackendKey = null,
	detecting = false,
	scannedAtMs = null,
	error = null,
	onDetect,
	onHealthCheck,
	onSelectDefault,
	lang: langOverride,
	className,
}: AgentBackendsPanelProps) {
	const currentLang = useCurrentLang();
	const copy = getAgentBackendsCopy(langOverride ?? currentLang);
	const panelHeadingId = useId();
	const [required, setRequired] = useState<CapabilityRequirements>({});

	const hasFilters = hasAnyCapabilityRequirement(required);
	const filteredBackends = useMemo(() => filterBackendsByCapabilities(backends, required), [backends, required]);
	const tiers = useMemo(
		() => groupBackendsByTier(filteredBackends, preferenceOrder),
		[filteredBackends, preferenceOrder],
	);
	const availableCount = useMemo(
		() =>
			backends.filter(entry => {
				const health = healthByBackend?.[backendKey(entry.backend)];
				return health ? health.healthy : entry.available;
			}).length,
		[backends, healthByBackend],
	);
	const scannedClock = scannedAtMs ? formatClock(scannedAtMs) : "";
	const safeError = error ? redactBackendSecrets(error) : null;

	return (
		<section
			aria-labelledby={panelHeadingId}
			className={cx("flex min-w-0 flex-col gap-4", className)}
			data-agent-backends-panel=""
		>
			<div className="flex flex-wrap items-start justify-between gap-3">
				<div className="min-w-0 flex-1">
					<div className="flex flex-wrap items-center gap-2">
						<SectionLabel as="h3" id={panelHeadingId} size="title">
							{copy.panelTitle}
						</SectionLabel>
						<Badge data-available-summary="" variant={availableCount > 0 ? "success" : "warning"}>
							{copy.availableSummary(availableCount, backends.length)}
						</Badge>
						{scannedClock && (
							<span className="text-sc-xs tabular-nums text-(--sc-text-muted)" data-scanned-at="">
								{copy.scannedAt(scannedClock)}
							</span>
						)}
					</div>
					<p className="mt-1 text-sc-sm break-keep text-(--sc-text-muted)">{copy.panelDescription}</p>
				</div>

				{onDetect && (
					<Button
						data-detect-backends-btn=""
						icon={<RefreshCw aria-hidden />}
						loading={detecting}
						onClick={() => void onDetect()}
						size="sm"
						variant="secondary"
					>
						{detecting ? copy.detecting : copy.refreshDetect}
					</Button>
				)}
			</div>

			{safeError && (
				<Card
					aria-live="assertive"
					className="flex items-start gap-2.5 border-(--sc-danger)"
					data-backends-error=""
					padding="sm"
					role="alert"
					surface="2"
				>
					<AlertTriangle aria-hidden className="mt-0.5 size-(--sc-icon-sm) shrink-0 text-(--sc-danger)" />
					<p className="min-w-0 flex-1 text-sc-sm break-words text-(--sc-text)">{safeError}</p>
				</Card>
			)}

			{backends.length > 0 && (
				<div
					aria-label={copy.filterLabel}
					className="flex flex-wrap items-center gap-1.5 [--hit-gap-x:6px] [--hit-gap-y:6px]"
					data-capability-filters=""
					role="group"
				>
					<span className="mr-1 text-sc-xs font-medium text-(--sc-text-muted)">{copy.filterLabel}</span>
					{PANEL_FILTER_CAPABILITIES.map(cap => (
						<Chip
							data-filter-capability={cap}
							key={cap}
							onPressedChange={() => setRequired(prev => toggleRequirement(prev, cap))}
							pressed={isRequirementActive(required, cap)}
							tooltip={copy.capabilities[cap].full}
						>
							{copy.capabilities[cap].short}
						</Chip>
					))}
					{hasFilters && (
						<Button data-clear-filters="" onClick={() => setRequired({})} size="sm" variant="ghost">
							{copy.clearFilters}
						</Button>
					)}
				</div>
			)}

			{backends.length === 0 ? (
				<Card padding="none">
					<EmptyState
						actions={
							onDetect ? (
								<Button
									icon={<RefreshCw aria-hidden />}
									onClick={() => void onDetect()}
									size="sm"
									variant="primary"
								>
									{copy.refreshDetect}
								</Button>
							) : undefined
						}
						description={copy.noBackendsDescription}
						icon={<Cpu aria-hidden />}
						size="sm"
						title={copy.noBackendsTitle}
					/>
				</Card>
			) : filteredBackends.length === 0 ? (
				<Card padding="none">
					<EmptyState
						actions={
							<Button onClick={() => setRequired({})} size="sm" variant="secondary">
								{copy.clearFilters}
							</Button>
						}
						description={copy.noMatchingDescription}
						icon={<Sparkles aria-hidden />}
						size="sm"
						title={copy.noMatchingTitle}
					/>
				</Card>
			) : (
				<div className="flex flex-col gap-4">
					{tiers.map(tier => {
						if (tier.backends.length === 0) return null;
						const tierCopy = copy.tiers[tier.kind];
						return (
							<div className="flex flex-col gap-1.5" data-backend-tier={tier.kind} key={tier.kind}>
								<div className="flex flex-wrap items-baseline justify-between gap-2">
									<SectionLabel as="h4" count={tier.backends.length} size="label">
										{tierCopy.title}
									</SectionLabel>
									<Tooltip content={tierCopy.subtitle}>
										<span className="min-w-0 truncate text-sc-xs break-keep text-(--sc-text-muted)">
											{tierCopy.subtitle}
										</span>
									</Tooltip>
								</div>
								<Card as="ul" className="divide-y divide-(--sc-divider)" padding="none" radius="lg">
									{tier.backends.map(summary => {
										const key = backendKey(summary.backend);
										return (
											<BackendRow
												checking={checkingBackendKey === key}
												copy={copy}
												health={healthByBackend?.[key]}
												isDefault={backendIdsEqual(defaultBackend, summary.backend)}
												key={key}
												onHealthCheck={onHealthCheck}
												onSelectDefault={onSelectDefault}
												summary={summary}
											/>
										);
									})}
								</Card>
							</div>
						);
					})}
				</div>
			)}
		</section>
	);
}
