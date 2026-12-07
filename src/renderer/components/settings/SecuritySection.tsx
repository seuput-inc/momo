import { CheckCircle2, CircleDashed, FileCode2, Play, ScanSearch, ShieldCheck, X, XCircle } from "lucide-react";
import { type ReactNode, useCallback, useEffect, useMemo, useRef, useState } from "react";
import type {
	RpcSecurityDashboardResult,
	RpcSecurityDispositionStatus,
	RpcSecurityFindingInfo,
	RpcSecurityScanResult,
	RpcSecurityTargetInput,
} from "../../../shared/rpc-types";
import { errorDetail } from "../../lib/error-detail";
import { cx, formatAgo } from "../../lib/format";
import { useT } from "../../lib/i18n";
import { useAgeLabels } from "../../lib/now-tick";
import { useTabRpc } from "../../lib/tab-rpc";
import { useSessionStore } from "../../stores/session";
import {
	Badge,
	type BadgeVariant,
	Banner,
	Button,
	Card,
	ConfirmDialog,
	EmptyState,
	ErrorDetail,
	IconButton,
	Input,
	ListRow,
	PathText,
	ProgressBar,
	SectionLabel,
	Select,
	Spinner,
	StatusDot,
	type StatusTone,
} from "../common";
import { SettingsRow, SettingsSection } from "./SettingsLayout";
import { RpcSkeleton, SettingsErrorBanner, useBusyAction } from "./shared";
import { useModelText } from "./use-model-text";

const ACTIVE_PHASES = new Set(["queued", "preparing", "reviewing", "publishing"]);
const SEVERITIES = ["critical", "high", "medium", "low", "informational"] as const;
type Severity = (typeof SEVERITIES)[number];
const SEVERITY_STYLE: Record<Severity, { badge: BadgeVariant; tone: StatusTone }> = {
	critical: { badge: "error", tone: "danger" },
	high: { badge: "error", tone: "danger" },
	medium: { badge: "warning", tone: "warning" },
	low: { badge: "success", tone: "success" },
	informational: { badge: "info", tone: "info" },
};
const TARGET_OPTIONS = [
	["working_tree", "security.target.workingTree"],
	["repository", "security.target.repository"],
	["ref_diff", "security.target.diff"],
] as const;
const DISPOSITION_OPTIONS = [
	["open", "security.disposition.open"],
	["fixed", "security.disposition.fixed"],
	["false_positive", "security.disposition.falsePositive"],
	["accepted_risk", "security.disposition.acceptedRisk"],
	["wont_fix", "security.disposition.wontFix"],
] as const;

const RECENT_SCANS = 5;
const formatWhen = (value: string | number | null | undefined) => formatAgo(value) || "—";
const targetLabel = (target: { kind: string }) =>
	target.kind === "working_tree" ? "workingTree" : target.kind === "ref_diff" ? "diff" : "repository";
const findingPath = (finding: RpcSecurityFindingInfo) =>
	!finding.path ? "—" : finding.line ? `${finding.path}:${finding.line}` : finding.path;

function severityCounts(findings: RpcSecurityFindingInfo[]): Record<Severity, number> {
	const counts = { critical: 0, high: 0, medium: 0, low: 0, informational: 0 };
	for (const finding of findings) counts[finding.severity]++;
	return counts;
}

export function SecuritySection() {
	const tabRpc = useTabRpc();
	const t = useT();
	const sidecarReady = useSessionStore(state => state.status) === "ready";
	const modelText = useModelText();
	const [dashboard, setDashboard] = useState<RpcSecurityDashboardResult>();
	const scanTimes = useAgeLabels(
		dashboard?.scans.slice(0, RECENT_SCANS).map(scan => scan.completedAt ?? scan.createdAt) ?? [],
		formatWhen,
	);
	const [selectedScan, setSelectedScan] = useState<RpcSecurityScanResult>();
	const [selectedFindingId, setSelectedFindingId] = useState<string>();
	const [target, setTarget] = useState<RpcSecurityTargetInput>({ kind: "working_tree" });
	const [baseRevision, setBaseRevision] = useState("main");
	const [headRevision, setHeadRevision] = useState("HEAD");
	const [loading, setLoading] = useState(true);
	const [error, setError] = useState<string>();
	const [disposition, setDisposition] = useState<RpcSecurityDispositionStatus>("open");
	const [rationale, setRationale] = useState("");
	const [pendingScan, setPendingScan] = useState(false);
	const action = useBusyAction<"scan" | "disposition" | "validate" | "cancel">();
	const generation = useRef(0);
	const loadInFlightRef = useRef<Promise<void> | undefined>(undefined);
	// biome-ignore lint/correctness/useExhaustiveDependencies: Changing the task client invalidates the previous task's responses.
	useEffect(() => {
		setDashboard(undefined);
		setSelectedScan(undefined);
		setSelectedFindingId(undefined);
		setError(undefined);
		loadInFlightRef.current = undefined;
		return () => {
			generation.current++;
		};
	}, [tabRpc]);

	const load = useCallback(
		(silent = false): Promise<void> => {
			if (!sidecarReady) {
				setDashboard(undefined);
				setError(t("common.notConnected"));
				setLoading(false);
				return Promise.resolve();
			}
			const version = generation.current;
			if (loadInFlightRef.current) return loadInFlightRef.current;
			if (!silent) setLoading(true);
			const request = (async () => {
				try {
					const response = await tabRpc.getSecurityDashboard();
					if (version !== generation.current) return;
					if (!response.success) return setError(response.error);
					const next = response.data as RpcSecurityDashboardResult;
					setDashboard(next);
					setSelectedScan(current =>
						current?.scan.id === next.latest?.scan.id ? next.latest : (current ?? next.latest),
					);
					setError(undefined);
				} catch (cause) {
					if (version === generation.current) setError(errorDetail(cause));
				} finally {
					if (version === generation.current) setLoading(false);
				}
			})();
			loadInFlightRef.current = request;
			void request.finally(() => {
				if (loadInFlightRef.current === request) loadInFlightRef.current = undefined;
			});
			return request;
		},
		[sidecarReady, t, tabRpc.getSecurityDashboard],
	);
	const refresh = useCallback(async () => {
		if (loadInFlightRef.current) await loadInFlightRef.current;
		await load(true);
	}, [load]);

	useEffect(() => {
		void load();
	}, [load]);

	const activeOperation = dashboard?.operations.find(operation => ACTIVE_PHASES.has(operation.phase));
	const activeOperationId = activeOperation?.operationId;
	useEffect(() => {
		if (!activeOperationId) return;
		let disposed = false;
		let timer: number | undefined;
		const poll = async () => {
			await load(true);
			if (!disposed) timer = window.setTimeout(() => void poll(), 2_000);
		};
		timer = window.setTimeout(() => void poll(), 2_000);
		return () => {
			disposed = true;
			if (timer !== undefined) window.clearTimeout(timer);
		};
	}, [activeOperationId, load]);

	const findings = selectedScan?.findings ?? [];
	const emptyState = !dashboard
		? "unavailable"
		: activeOperation
			? "running"
			: !selectedScan
				? "unscanned"
				: selectedScan.scan.status === "completed"
					? "clear"
					: selectedScan.scan.status === "failed"
						? "failed"
						: "incomplete";
	const counts = useMemo(() => severityCounts(findings), [findings]);
	const selectedFinding = findings.find(finding => finding.id === selectedFindingId);
	const running = action.busy === "scan";
	const scanDisabledReason = !sidecarReady
		? t("common.notConnected")
		: running || activeOperation
			? t("security.scanDisabled.running")
			: !dashboard?.repositoryRoot
				? t("security.scanDisabled.repository")
				: !dashboard.modelReady
					? t("security.scanDisabled.model")
					: undefined;
	const notConnectedTitle = !sidecarReady ? t("common.notConnected") : undefined;
	useEffect(() => {
		if (!selectedFinding) return;
		setDisposition(selectedFinding.disposition);
		setRationale("");
	}, [selectedFinding]);

	const runAction = (
		key: "scan" | "disposition" | "validate" | "cancel",
		fn: () => Promise<void>,
		clearError = true,
	) =>
		action.run(key, async () => {
			if (clearError) setError(undefined);
			try {
				await fn();
			} catch (cause) {
				setError(errorDetail(cause));
			}
		});

	const runScan = async () => {
		if (!sidecarReady) return;
		setPendingScan(false);
		await runAction("scan", async () => {
			if (!dashboard?.enabled) {
				const enabled = await tabRpc.setSetting("security.enabled", true);
				if (!enabled.success) return setError(enabled.error);
			}
			const scanTarget: RpcSecurityTargetInput =
				target.kind === "ref_diff" ? { kind: "ref_diff", baseRevision, headRevision } : target;
			const response = await tabRpc.securityStart(scanTarget);
			if (!response.success) setError(response.error);
			await refresh();
		});
	};

	const requestScan = () => {
		if (!sidecarReady) return;
		if (dashboard?.enabled) void runScan();
		else setPendingScan(true);
	};

	const pickScan = async (scanId: string) => {
		if (!sidecarReady) return;
		const response = await tabRpc.getSecurityScan(scanId);
		if (!response.success) return setError(response.error);
		setSelectedScan(response.data as RpcSecurityScanResult);
		setSelectedFindingId(undefined);
	};

	const saveDisposition = () => {
		if (!sidecarReady || !selectedFinding) return;
		void runAction(
			"disposition",
			async () => {
				const response = await tabRpc.securitySetDisposition(
					selectedFinding.scanId,
					selectedFinding.id,
					disposition,
					rationale,
				);
				if (!response.success) return setError(response.error);
				const updated = response.data as RpcSecurityFindingInfo;
				setSelectedScan(current =>
					current
						? { ...current, findings: current.findings.map(item => (item.id === updated.id ? updated : item)) }
						: current,
				);
				setRationale("");
			},
			false,
		);
	};

	const validateFinding = () => {
		if (!sidecarReady || !selectedFinding) return;
		void runAction("validate", async () => {
			const response = await tabRpc.securityValidate(selectedFinding.scanId, selectedFinding.id);
			if (!response.success) return setError(response.error);
			await refresh();
		});
	};

	const cancelOperation = () => {
		if (!sidecarReady || !activeOperationId) return;
		void runAction(
			"cancel",
			async () => {
				const response = await tabRpc.securityCancel(activeOperationId);
				if (!response.success) setError(response.error);
				await refresh();
			},
			false,
		);
	};

	const missingBadges = dashboard
		? [
				!dashboard.enabled && "security.ready.disabled",
				!dashboard.modelReady && "security.ready.noModel",
				!dashboard.repositoryRoot && "security.ready.noRepository",
			].filter((key): key is string => Boolean(key))
		: [];

	let body: ReactNode;
	if (loading && !dashboard) {
		body = <RpcSkeleton />;
	} else if (!dashboard) {
		body = (
			<div className="py-3">
				<SettingsErrorBanner
					error={error}
					live
					onRetry={() => void load()}
					retryDisabled={!sidecarReady}
					retryDisabledReason={notConnectedTitle}
					title={t("security.empty.unavailable")}
				/>
			</div>
		);
	} else {
		body = (
			<div className="flex flex-col gap-3 py-3">
				{missingBadges.length > 0 && (
					<div className="flex flex-wrap items-center gap-2">
						{missingBadges.map(key => (
							<Badge dot key={key} variant="warning">
								{t(key)}
							</Badge>
						))}
					</div>
				)}

				<SettingsRow
					control={
						<span className="inline-flex items-center justify-end gap-2" data-security-scan-row>
							<Select
								aria-label={t("security.scan.scope")}
								controlSize="sm"
								onChange={event => {
									const kind = event.target.value;
									setTarget(
										kind === "ref_diff"
											? { kind: "ref_diff", baseRevision, headRevision }
											: { kind: kind === "repository" ? "repository" : "working_tree" },
									);
								}}
								options={TARGET_OPTIONS.map(([value, key]) => ({ value, label: t(key) }))}
								value={target.kind}
							/>
							<Button
								disabled={
									!sidecarReady || !dashboard.repositoryRoot || !dashboard.modelReady || !!activeOperation
								}
								disabledReason={scanDisabledReason}
								icon={<Play />}
								loading={running}
								onClick={requestScan}
								size="sm"
								variant="primary"
							>
								{t("security.scan.run")}
							</Button>
						</span>
					}
					description={
						dashboard.repositoryRoot ? (
							<span className="flex min-w-0 items-center gap-2">
								<PathText className="flex-1" path={dashboard.repositoryRoot} />
								{dashboard.revision && <span className="shrink-0 font-mono">{dashboard.revision}</span>}
							</span>
						) : undefined
					}
					label={t("security.scan.label")}
					status={
						[
							scanDisabledReason,
							dashboard.modelReady && dashboard.modelLabel ? modelText(dashboard.modelLabel) : null,
							scanTimes[0] ? t("security.lastScan", { time: scanTimes[0] }) : null,
						]
							.filter(Boolean)
							.join(" · ") || undefined
					}
				>
					{target.kind === "ref_diff" ? (
						<div className="security-revision-grid grid gap-2">
							<Input
								label={t("security.target.base")}
								mono
								onChange={e => setBaseRevision(e.target.value)}
								value={baseRevision}
							/>
							<Input
								label={t("security.target.head")}
								mono
								onChange={e => setHeadRevision(e.target.value)}
								value={headRevision}
							/>
						</div>
					) : undefined}
				</SettingsRow>

				{error && (
					<Banner live title={t("security.actionFailed")} variant="danger">
						<ErrorDetail error={error} />
					</Banner>
				)}

				{findings.length === 0 && emptyState === "unscanned" && dashboard.scans.length === 0 && !activeOperation ? (
					<p className="text-sc-sm text-(--sc-text-muted)" data-security-idle role="status">
						{t("security.empty.unscanned")}
					</p>
				) : (
					<Card className="security-master-detail overflow-hidden" padding="none">
						<section aria-label={t("security.currentRisk")} className="security-findings-pane min-w-0">
							<div className="border-b border-(--sc-line) px-3 py-3">
								<div className="flex items-center justify-between gap-3">
									<h3 className="text-sc-md font-semibold text-(--sc-text)">{t("security.currentRisk")}</h3>
									{selectedScan && (
										<span className="text-sc-xs text-(--sc-text-muted)">{selectedScan.scan.producer}</span>
									)}
								</div>
								{findings.length > 0 && (
									<>
										<div aria-hidden className="mt-2" data-risk-gauge>
											<ProgressBar
												segments={SEVERITIES.map(severity => ({
													label: t(`security.severity.${severity}`),
													tone: SEVERITY_STYLE[severity].tone,
													value: counts[severity],
												}))}
											/>
										</div>
										<div className="mt-2 flex flex-wrap gap-1.5">
											{SEVERITIES.filter(severity => counts[severity] > 0).map(severity => (
												<Badge key={severity} variant={SEVERITY_STYLE[severity].badge}>
													{t(`security.severity.${severity}`)} {counts[severity]}
												</Badge>
											))}
										</div>
									</>
								)}
							</div>
							{findings.length === 0 && emptyState === "unscanned" ? (
								<p className="px-3 py-2.5 text-sc-sm text-(--sc-text-muted)" role="status">
									{t("security.empty.unscanned")}
								</p>
							) : findings.length === 0 ? (
								<div role="status">
									<EmptyState
										icon={
											emptyState === "clear" ? (
												<ShieldCheck className="text-(--sc-success)" />
											) : emptyState === "running" ? (
												<Spinner />
											) : (
												<ScanSearch />
											)
										}
										size="sm"
										title={t(
											emptyState === "clear" ? "security.empty.title" : `security.empty.${emptyState}`,
										)}
									/>
								</div>
							) : (
								<div className="max-h-80 overflow-y-auto p-1.5">
									{SEVERITIES.map(severity => {
										const group = findings.filter(item => item.severity === severity);
										if (group.length === 0) return null;
										return (
											<div className="mb-3" key={severity}>
												<SectionLabel as="div" className="mb-1 px-2.5" count={group.length}>
													{t(`security.severity.${severity}`)}
												</SectionLabel>
												{group.map(finding => (
													<ListRow
														description={<span className="font-mono">{findingPath(finding)}</span>}
														key={finding.id}
														leading={<StatusDot decorative tone={SEVERITY_STYLE[severity].tone} />}
														meta={[finding.confidence, finding.validation, finding.disposition].join(
															" · ",
														)}
														onClick={() => setSelectedFindingId(finding.id)}
														selected={selectedFindingId === finding.id}
														title={finding.title}
														titleText={finding.title}
													/>
												))}
											</div>
										);
									})}
								</div>
							)}
						</section>

						<aside className="security-insights-pane min-w-0 p-3">
							{findings.length > 0 && (
								<>
									<h3 className="text-sc-sm font-semibold text-(--sc-text)">{t("security.why")}</h3>
									<p className="mt-1.5 text-sc-sm text-(--sc-text-muted)">
										{selectedFinding?.summary ?? t("security.whyDefault")}
									</p>
									<h3 className="mt-5 text-sc-sm font-semibold text-(--sc-text)">
										{t("security.suggestion")}
									</h3>
									<p className="mt-1.5 text-sc-sm text-(--sc-text-muted)">
										{selectedFinding?.remediation ?? t("security.suggestionDefault")}
									</p>
								</>
							)}
							<div className={cx(findings.length > 0 && "mt-5 border-t border-(--sc-line) pt-3")}>
								<h3 className="mb-2 text-sc-sm font-semibold text-(--sc-text)">{t("security.recentScans")}</h3>
								{dashboard.scans.slice(0, RECENT_SCANS).map((scan, index) => (
									<ListRow
										disabled={!sidecarReady}
										key={scan.id}
										leading={
											scan.status === "completed" ? (
												<CheckCircle2 className="text-(--sc-success)" />
											) : scan.status === "failed" ? (
												<XCircle className="text-(--sc-danger)" />
											) : (
												<CircleDashed className="text-(--sc-warning)" />
											)
										}
										meta={`${scan.findingCount} · ${scanTimes[index] ?? ""}`}
										onClick={() => void pickScan(scan.id)}
										title={t(`security.target.${targetLabel(scan.target)}`)}
									/>
								))}
								{dashboard.scans.length === 0 && (
									<p className="py-2 text-sc-sm text-(--sc-text-muted)">{t("security.noScans")}</p>
								)}
							</div>
							{activeOperation && (
								<Banner
									actions={
										<Button
											disabled={!sidecarReady}
											disabledReason={notConnectedTitle}
											onClick={cancelOperation}
											size="sm"
											variant="ghost"
										>
											{t("security.cancel")}
										</Button>
									}
									className="mt-4"
									live
									variant="warning"
								>
									<Spinner inheritColor label={t(`security.phase.${activeOperation.phase}`)} size="sm" />
								</Banner>
							)}
						</aside>
					</Card>
				)}

				{selectedFinding && (
					<Card
						aria-label={selectedFinding.title}
						as="section"
						className="security-finding-detail relative grid gap-4"
						radius="lg"
					>
						<IconButton
							className="absolute top-2 right-2"
							icon={<X />}
							label={t("common.close")}
							onClick={() => setSelectedFindingId(undefined)}
							size="sm"
						/>
						<div className="min-w-0">
							<div className="mb-2 flex items-center gap-2 pr-8">
								<FileCode2 aria-hidden className="size-(--sc-icon-sm) shrink-0 text-(--sc-text-muted)" />
								<h3 className="truncate text-sc-sm font-semibold text-(--sc-text)">{selectedFinding.title}</h3>
								<Badge variant={SEVERITY_STYLE[selectedFinding.severity].badge}>
									{t(`security.severity.${selectedFinding.severity}`)}
								</Badge>
							</div>
							<div className="mb-1 font-mono text-sc-xs text-(--sc-text-muted)">
								{findingPath(selectedFinding)}
							</div>
							<pre className="max-h-32 overflow-auto rounded-(--sc-radius-md) bg-(--sc-surface-sidebar) p-2 font-mono text-sc-xs whitespace-pre-wrap text-(--sc-text-secondary)">
								{selectedFinding.evidence[0]?.excerpt ??
									selectedFinding.evidence[0]?.explanation ??
									selectedFinding.summary}
							</pre>
						</div>
						<div className="flex flex-col gap-2 pr-8">
							<Select
								label={t("security.disposition")}
								onChange={event => setDisposition(event.target.value as RpcSecurityDispositionStatus)}
								options={DISPOSITION_OPTIONS.map(([value, key]) => ({ value, label: t(key) }))}
								value={disposition}
							/>
							{disposition !== "open" && (
								<Input
									label={t("security.rationale")}
									onChange={e => setRationale(e.target.value)}
									value={rationale}
								/>
							)}
							<div className="flex justify-end gap-2">
								<Button
									disabled={!sidecarReady}
									disabledReason={notConnectedTitle}
									loading={action.busy === "validate"}
									onClick={validateFinding}
									size="sm"
									variant="ghost"
								>
									{t("security.validate")}
								</Button>
								<Button
									disabled={!sidecarReady || (disposition !== "open" && rationale.trim() === "")}
									disabledReason={notConnectedTitle}
									loading={action.busy === "disposition"}
									onClick={saveDisposition}
									size="sm"
								>
									{t("security.saveDisposition")}
								</Button>
							</div>
						</div>
					</Card>
				)}
			</div>
		);
	}

	return (
		<SettingsSection title={t("security.title")}>
			{body}
			<ConfirmDialog
				busy={running}
				confirmLabel={t("security.enableScanAction")}
				consequence={t("security.enableScanBody")}
				onCancel={() => setPendingScan(false)}
				onConfirm={() => void runScan()}
				open={pendingScan}
				title={t("security.enableScanTitle")}
			/>
		</SettingsSection>
	);
}
