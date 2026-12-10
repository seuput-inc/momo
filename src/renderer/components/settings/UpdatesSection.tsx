import { Download, FolderOpen, RefreshCw, RotateCcw, Stethoscope } from "lucide-react";
import { useCallback, useEffect, useRef, useState } from "react";
import type {
	HostDesktopState,
	HostUpdateAction,
	UpdateAccess,
	UpdateAuthInfo,
	UpdateStatus,
} from "../../../shared/ipc-types";
import { KEYCHAIN_WOULD_ASK } from "../../../shared/keychain";
import type { OmpUpdateState } from "../../../shared/omp-update";
import type { RpcDoctorCheck, RpcOmpUpdateResult, RpcPluginDoctorResult } from "../../../shared/rpc-types";
import { isNewer } from "../../../shared/version";
import { type InlineFailure, inlineFailure } from "../../lib/error-detail";
import { cx } from "../../lib/format";
import { useLang, useT } from "../../lib/i18n";
import { useTabRpc } from "../../lib/tab-rpc";
import { useSecondsUntil } from "../../lib/use-seconds-until";
import { useInstalledReleaseSummary } from "../../lib/whats-new";
import { useOmpUpdateStore } from "../../stores/omp-update";
import { type FocusedHost, useFocusedHost, useHostView } from "../../stores/remote";
import { useSessionStore } from "../../stores/session";
import { toast, toastError } from "../../stores/toast";
import { runUpdaterAction, useUpdaterStore } from "../../stores/updater";
import { webRuntime } from "../../web/runtime";
import {
	Badge,
	Banner,
	type BannerVariant,
	BrandMark,
	Button,
	ErrorDetail,
	IconButton,
	Input,
	ProgressBar,
	Spinner,
} from "../common";
import { SettingsGroup } from "../common/SettingsGroup";
import { DeviceChip } from "../remote/DeviceChip";
import { HostScoped } from "../remote/HostScope";
import { AppAutoUpdateRow } from "./AppAutoUpdateRow";
import { AutoCleanupSection } from "./AutoCleanupSection";
import { CliToolsSection } from "./CliToolsSection";
import { DiagnosticsRow } from "./DiagnosticsRow";
import { DiskCareRow } from "./DiskCareRow";
import { LocalBuildRow } from "./LocalBuildRow";
import { OmpHeldNote, OmpTestedNote, OmpUpdateFailureNotice, OmpUpdateRows, ompTestedKind } from "./OmpUpdateRows";
import { ProductStar } from "./ProductStar";
import { RemoveFromComputerRow } from "./RemoveFromComputerRow";
import { SettingsAdvanced, SettingsRow } from "./SettingsLayout";
import { useAsyncAction, useAsyncRead, useBusyAction } from "./shared";

export type UpdateOverviewState = "checking" | "healthy" | "attention" | "error";

const OVERVIEW_BANNER: Record<Exclude<UpdateOverviewState, "healthy">, { variant: BannerVariant; titleKey: string }> = {
	checking: { variant: "info", titleKey: "updates.systemChecking" },
	attention: { variant: "warning", titleKey: "updates.systemAttention" },
	error: { variant: "danger", titleKey: "updates.systemError" },
};

const ACCESS_MESSAGE: Record<UpdateAccess, string> = {
	ok: "updates.auth.ok",
	missing: "updates.auth.missing",
	invalid: "updates.auth.invalid",
	denied: "updates.auth.denied",
	network: "updates.auth.network",
};

function HostVersionLine(p: {
	current: string | null | undefined;
	latest: string | null | undefined;
	after?: React.ReactNode;
	dataAttr: Record<string, string | boolean>;
}) {
	const t = useT();
	return (
		<p
			{...p.dataAttr}
			className="mt-0.5 flex flex-wrap items-center gap-x-1.5 text-sc-xs tabular-nums text-(--sc-text-muted)"
		>
			<span>
				{t("updates.current")}{" "}
				<span className="font-mono text-(--sc-text)">{p.current ? `v${p.current}` : "—"}</span>
			</span>
			<span aria-hidden>·</span>
			<span>
				{t("updates.latest")} <span className="font-mono text-(--sc-text)">{p.latest ? `v${p.latest}` : "—"}</span>
			</span>
			{p.after}
		</p>
	);
}

function UpdateStatusBadge({ status, detailed = false }: { status: UpdateStatus; detailed?: boolean }) {
	const t = useT();
	if (status.state === "not-available") {
		return status.unsupportedSystem ? (
			<Badge variant="warning">{t("updates.needsMacos", { macos: status.unsupportedSystem.minimumMacOS })}</Badge>
		) : (
			<Badge variant="success">{t("updates.upToDate")}</Badge>
		);
	}
	if (status.state === "auth-required") return <Badge variant="warning">{t("updates.authRequired")}</Badge>;
	if (status.state === "error") return <Badge variant="error">{t("updates.checkFailed")}</Badge>;
	if (!detailed) return null;
	if (status.state === "available") return <Badge variant="info">{t("updates.availableShort")}</Badge>;
	if (status.state === "downloaded" && !status.installing) {
		return (
			<Badge variant="success">{t(status.local ? "updates.localBuild.staged" : "updates.readyToInstall")}</Badge>
		);
	}
	if (status.state === "idle" || status.state === "checking") {
		return <Spinner label={t("updates.checking")} size="sm" />;
	}
	return null;
}

export interface HostOmpCheck {
	device: string;
	core?: RpcOmpUpdateResult;
	error?: InlineFailure;
	checking: boolean;
}

export function updateOverviewState(status: UpdateStatus, omp: HostOmpCheck | null): UpdateOverviewState {
	if (omp?.checking || status.state === "idle" || status.state === "checking") return "checking";
	if (status.state === "error" || omp?.error) return "error";
	if (
		status.state === "auth-required" ||
		status.state === "available" ||
		status.state === "downloading" ||
		status.state === "downloaded" ||
		omp?.core?.updateAvailable
	) {
		return "attention";
	}
	return "healthy";
}

export function UpdateFailureLines({
	app,
	core,
	coreLabel = "omp",
}: {
	app: Extract<UpdateStatus, { state: "error" }> | null;
	core: InlineFailure | undefined;
	coreLabel?: string;
}) {
	return (
		<>
			{app && (
				<>
					<span className="block">{app.message}</span>
					{app.detail && <ErrorDetail error={app.detail} />}
				</>
			)}
			{core && (
				<>
					<span className="mt-0.5 block">
						{coreLabel}: {core.message}
					</span>
					{core.cause !== undefined && <ErrorDetail error={core.cause} />}
				</>
			)}
		</>
	);
}

export function UpdateProgress({ percent, label }: { percent?: number; label: string }) {
	return (
		<ProgressBar
			ariaLabel={label}
			className="w-32"
			tone="progress"
			value={percent === undefined ? undefined : percent / 100}
		/>
	);
}

function useHostOmpCheck(host: FocusedHost | undefined) {
	const t = useT();
	const tabRpc = useTabRpc();
	const sidecarReady = useSessionStore(state => state.status) === "ready";
	const device = host?.deviceId;
	const online = host?.online ?? false;
	const [omp, setOmp] = useState<HostOmpCheck | null>(null);
	const latest = useRef(0);
	useEffect(
		() => () => {
			latest.current++;
		},
		[],
	);

	const checkCore = useCallback(async () => {
		const ask = ++latest.current;
		const settle = (next: HostOmpCheck | null) => {
			if (ask === latest.current) setOmp(next);
		};
		if (device === undefined || !online || !sidecarReady) {
			settle(device === undefined ? null : { device, checking: false });
			return;
		}
		setOmp(previous => ({ device, checking: true, ...(previous?.device === device ? { core: previous.core } : {}) }));
		const fallback = t("updates.core.checkFailed");
		try {
			const response = await tabRpc.getOmpUpdate();
			settle(
				response.success
					? { device, checking: false, core: response.data as RpcOmpUpdateResult }
					: { device, checking: false, error: inlineFailure(response, fallback) },
			);
		} catch (error) {
			settle({ device, checking: false, error: inlineFailure(error, fallback) });
		}
	}, [device, online, sidecarReady, t, tabRpc.getOmpUpdate]);

	const shown = omp && omp.device === device ? omp : device === undefined ? null : { device, checking: false };
	return { omp: shown, checkCore };
}

export function UpdatesAdvancedFooter() {
	const host = useFocusedHost();
	if (host || webRuntime() !== null) return null;
	return (
		<SettingsAdvanced>
			<SettingsGroup>
				<LocalBuildRow />
				<RemoveFromComputerRow />
			</SettingsGroup>
		</SettingsAdvanced>
	);
}

const SUMMARY_CLAMP_CHARS = { ko: 36, en: 56 } as const;

export function UpdatesSection() {
	const t = useT();
	const host = useFocusedHost();
	const status = useUpdaterStore(state => state.status);
	const setStatus = useUpdaterStore(state => state.setStatus);
	const ompUpdateState = useOmpUpdateStore(state => state.state);
	const guiVersion = useAsyncRead(() => window.omp.updater.version());
	const [summaryExpanded, setSummaryExpanded] = useState(false);
	const { lang } = useLang();
	const installedSummary = useInstalledReleaseSummary(guiVersion, lang);
	const { omp, checkCore } = useHostOmpCheck(host);
	const checking = omp?.checking ?? false;

	// The app check and the omp check settle independently: `omp update
	// --check` can take up to a minute on a slow network, and the app's own
	// result must not wait behind it.
	const checkApp = useCallback(async () => {
		try {
			setStatus(await window.omp.updater.check());
		} catch (error) {
			setStatus({ state: "error", message: error instanceof Error ? error.message : String(error) });
		}
	}, [setStatus]);
	const check = useCallback(async () => {
		await Promise.all([checkApp(), checkCore()]);
	}, [checkApp, checkCore]);

	useEffect(() => {
		void checkApp();
	}, [checkApp]);
	// The shown host's omp is checked when Settings show it and again when its tab is ready; this computer has none.
	useEffect(() => {
		void checkCore();
	}, [checkCore]);

	const overview = updateOverviewState(status, omp);
	const appError = status.state === "error" ? status : null;
	const coreError = omp?.error;
	const hostLabel = host ? `omp (${host.name ?? t("remote.tab.unknownDevice")})` : "omp";

	const offeredVersion =
		status.state !== "not-available" && "version" in status && status.version !== guiVersion ? status : null;
	const hasHeroDetail =
		offeredVersion !== null ||
		(status.state === "not-available" && Boolean(status.unsupportedSystem)) ||
		(status.state === "downloaded" && (status.mode === "manual" || status.restartAt !== undefined));

	const localStatusBadge = <UpdateStatusBadge detailed status={status} />;

	const recheckIconButton = (
		<IconButton
			data-updates-recheck
			disabled={checking}
			icon={<RefreshCw />}
			label={t("updates.checkAll")}
			loading={checking}
			onClick={check}
			size="sm"
			variant="secondary"
		/>
	);

	const heroAction =
		status.state === "available" ? (
			<>
				<Button icon={<Download />} onClick={() => runUpdaterAction("download")} size="sm" variant="primary">
					{status.mode === "manual" ? t("updater.downloadInstaller") : t("updater.download")}
				</Button>
				{recheckIconButton}
			</>
		) : status.state === "downloading" ? (
			<>
				<UpdateProgress label={t("updates.gui.downloading")} percent={status.percent} />
				{recheckIconButton}
			</>
		) : status.state === "downloaded" && status.installing ? (
			<Spinner label={t("updater.card.installing", { version: status.version })} size="sm" />
		) : status.state === "downloaded" ? (
			<>
				<Button
					icon={status.mode === "manual" ? <FolderOpen /> : <RotateCcw />}
					onClick={() => runUpdaterAction("apply")}
					size="sm"
					variant="primary"
				>
					{status.mode === "manual" ? t("updater.openInstaller") : t("updater.restart")}
				</Button>
				{recheckIconButton}
			</>
		) : (
			<Button
				disabled={checking}
				icon={<RefreshCw />}
				loading={checking}
				onClick={check}
				size="sm"
				variant="secondary"
			>
				{t("updates.checkAll")}
			</Button>
		);

	return (
		<div className="space-y-6">
			{overview !== "healthy" && (
				<Banner live title={t(OVERVIEW_BANNER[overview].titleKey)} variant={OVERVIEW_BANNER[overview].variant}>
					{overview === "error" && (appError || coreError) ? (
						<UpdateFailureLines app={appError} core={coreError} coreLabel={hostLabel} />
					) : status.state === "auth-required" ? (
						t(ACCESS_MESSAGE[status.reason])
					) : undefined}
				</Banner>
			)}

			{/* Card 1 — Momo App & Remote Host Updates */}
			<SettingsGroup groupId="app">
				<div className="py-2.5" data-about-brand>
					<div className="flex flex-wrap items-center gap-3">
						<BrandMark size={36} variant="tile" />
						<div className="min-w-0 flex-1">
							<div className="flex flex-wrap items-center gap-1.5">
								<span className="text-sc-md font-semibold tracking-(--sc-tracking-tight) text-(--sc-text)">
									Momo
								</span>
								<Badge className="font-mono" variant="default">
									{guiVersion ? `v${guiVersion}` : "—"}
								</Badge>
								{host && <Badge variant="muted">{t("settings.navGroup.app")}</Badge>}
								{localStatusBadge}
							</div>
							{installedSummary && (
								<div className="mt-1 flex items-center gap-1 text-sc-xs text-(--sc-text-muted)">
									<span
										className={cx("min-w-0 break-words break-keep", !summaryExpanded && "line-clamp-1")}
										data-version-summary="installed"
										title={installedSummary}
									>
										{installedSummary}
									</span>
									{installedSummary.length > SUMMARY_CLAMP_CHARS[lang] && (
										<Button
											aria-expanded={summaryExpanded}
											className="h-5 shrink-0 px-1.5 text-sc-2xs"
											data-version-summary-toggle
											onClick={() => setSummaryExpanded(open => !open)}
											size="sm"
											variant="ghost"
										>
											{summaryExpanded ? t("updates.summaryLess") : t("updates.summaryMore")}
										</Button>
									)}
								</div>
							)}
						</div>
						<div className="flex shrink-0 items-center justify-end gap-1.5">{heroAction}</div>
					</div>
					{hasHeroDetail && (
						<div className="mt-2.5 border-t border-(--sc-line) pt-2">
							{offeredVersion && (
								<p className="text-sc-md break-words break-keep text-(--sc-text-muted)">
									{t(
										offeredVersion.state === "downloaded" && offeredVersion.local
											? "updates.localBuild.label"
											: "updates.latest",
									)}{" "}
									<span className="font-mono text-(--sc-text)">v{offeredVersion.version}</span>
									{offeredVersion.summary?.[lang] && (
										<span data-version-summary="available"> · {offeredVersion.summary[lang]}</span>
									)}
								</p>
							)}
							{status.state === "not-available" && status.unsupportedSystem && (
								<p className="mt-1 text-sc-md text-(--sc-text-muted)" data-macos-requirement-line>
									{t("macosRequirement.description", {
										version: status.unsupportedSystem.version,
										macos: status.unsupportedSystem.minimumMacOS,
									})}
								</p>
							)}
							{status.state === "downloaded" && status.mode === "manual" && (
								<p className="mt-1 text-sc-md text-(--sc-text-muted)">{t("updater.manualInstructions")}</p>
							)}
							{status.state === "downloaded" && (
								<AutoInstallNotice
									onLater={() => runUpdaterAction("postpone")}
									onRestartNow={() => runUpdaterAction("apply")}
									status={status}
								/>
							)}
						</div>
					)}
				</div>

				<AppAutoUpdateRow />

				<UpdateAuthRow onChanged={check} />

				{host && (
					<HostScoped>
						<HostDesktopRow deviceId={host.deviceId} key={host.deviceId} />
					</HostScoped>
				)}
			</SettingsGroup>

			{/* Card 2 — Runtime & Tools */}
			<SettingsGroup
				badge={
					!host && ompUpdateState?.installed ? (
						<Badge className="font-mono" variant="muted">
							omp v{ompUpdateState.installed}
						</Badge>
					) : undefined
				}
				groupId="runtime"
				title={t("updates.card.runtimeTools")}
			>
				{host && (
					<HostScoped>
						<HostOmpUpdateRow
							checking={checking}
							core={omp?.core}
							coreError={coreError}
							deviceId={host.deviceId}
							key={host.deviceId}
							onSettled={checkCore}
						/>
					</HostScoped>
				)}
				<OmpUpdateRows badge={host ? <Badge variant="muted">{t("settings.navGroup.app")}</Badge> : undefined} />
			</SettingsGroup>

			{/* Card 3 — The provider CLIs of every computer */}
			<CliToolsSection />

			{/* Card 4 — Storage & Auto-Cleanup */}
			<SettingsGroup
				badge={host ? <Badge variant="muted">{t("settings.navGroup.app")}</Badge> : undefined}
				groupId="storage"
				title={t("updates.card.storageCleanup")}
			>
				<DiskCareRow />
				<AutoCleanupSection />
			</SettingsGroup>

			{/* Card 5 — Diagnostics & About */}
			<SettingsGroup groupId="diagnostics" title={t("updates.card.diagnosticsAbout")}>
				<PluginDoctorRow />
				<DiagnosticsRow />
				<SettingsRow
					compactControl
					control={<ProductStar />}
					tipOnly
					id="setting-about-star"
					label={t("about.repo")}
				/>
			</SettingsGroup>
		</div>
	);
}

function AutoInstallNotice({
	status,
	onRestartNow,
	onLater,
}: {
	status: Extract<UpdateStatus, { state: "downloaded" }>;
	onRestartNow: () => void;
	onLater: () => void;
}) {
	const t = useT();
	const seconds = useSecondsUntil(status.installing ? undefined : status.restartAt) ?? 0;
	if (status.installing || status.restartAt === undefined) return null;
	return (
		<p className="mt-1 flex items-center gap-2 text-sc-md text-(--sc-text-muted)" data-testid="auto-restart-notice">
			<span>{t("updater.card.autoRestart", { seconds })}</span>
			<Button onClick={onRestartNow} size="sm" variant="primary">
				{t("updater.card.restartNow")}
			</Button>
			<Button onClick={onLater} size="sm" variant="ghost">
				{t("updater.card.later")}
			</Button>
		</p>
	);
}

export function HostOmpUpdateRow({
	deviceId,
	core,
	coreError,
	checking,
	onSettled,
}: {
	deviceId: string;
	core: RpcOmpUpdateResult | undefined;
	coreError: InlineFailure | undefined;
	checking: boolean;
	onSettled: () => void;
}) {
	const t = useT();
	const hostName = useHostView(deviceId)?.name ?? t("remote.tab.unknownDevice");
	const [state, setState] = useState<OmpUpdateState>();
	const busy = state !== undefined && state.phase !== "idle";
	const wasBusy = useRef(false);
	const updatedToAtStart = useRef<string | null>(null);

	useEffect(() => {
		setState(undefined);
		let live = true;
		const unsubscribe = window.omp.hostOmpUpdate.onState(update => {
			if (update.device === deviceId) setState(update.state);
		});
		window.omp.hostOmpUpdate.get(deviceId).then(
			next => live && setState(next),
			() => undefined,
		);
		return () => {
			live = false;
			unsubscribe();
		};
	}, [deviceId]);

	useEffect(() => {
		if (!state) return;
		if (busy) {
			if (!wasBusy.current) updatedToAtStart.current = state.updatedTo;
			wasBusy.current = true;
			return;
		}
		if (!wasBusy.current) return;
		wasBusy.current = false;
		onSettled();
		if (state.failure === null && state.updatedTo !== null && state.updatedTo !== updatedToAtStart.current) {
			toast({ variant: "success", message: t("updates.core.updated", { version: state.updatedTo }) });
		}
	}, [busy, onSettled, state, t]);

	const update = async () => {
		try {
			setState(await window.omp.hostOmpUpdate.now(deviceId));
		} catch (cause) {
			toastError({ title: t("updates.core.updateFailed"), error: cause });
		}
	};

	const stale = state?.held != null && state.installed !== null && !isNewer(state.held.version, state.installed);
	const shownState = state && stale ? { ...state, held: null } : state;
	const missing = core?.installed === false;
	const current = missing ? null : core?.currentVersion || shownState?.installed || null;
	const latest = missing ? null : core?.latestVersion || shownState?.latest || null;
	const updatable = core ? core.updateAvailable : Boolean(shownState?.held);
	const knownCurrent =
		!core &&
		shownState !== undefined &&
		shownState.installed !== null &&
		(shownState.latest === null ? stale : !isNewer(shownState.latest, shownState.installed));
	const control = coreError ? (
		<Badge variant="error">{t("updates.checkFailed")}</Badge>
	) : missing ? (
		<Badge variant="muted">{t("updates.core.notInstalled")}</Badge>
	) : busy ? (
		<UpdateProgress label={t(state.phase === "updating" ? "updates.core.updating" : "ompUpdate.status.checking")} />
	) : checking || (!core && state === undefined) ? (
		<Spinner label={t("updates.checking")} size="sm" />
	) : updatable ? (
		<Button icon={<Download />} onClick={() => void update()} size="sm">
			{t("updates.core.update")}
		</Button>
	) : core?.updateAvailable === false || knownCurrent ? (
		<Badge variant="success">{t("updates.upToDate")}</Badge>
	) : undefined;
	const actionable = !coreError && !busy && !checking && updatable;
	const heldShown = shownState !== undefined && (core ? core.updateAvailable : true);
	const testedKind = shownState ? ompTestedKind(shownState) : "none";

	return (
		<SettingsRow
			badge={<DeviceChip deviceId={deviceId} />}
			compactControl
			control={control}
			description={t("updates.core.hostDescription", { device: hostName })}
			footer={
				<>
					<HostVersionLine
						after={
							shownState &&
							!missing &&
							testedKind === "tested" && (
								<>
									<span aria-hidden>·</span>
									<OmpTestedNote inline state={shownState} />
								</>
							)
						}
						current={current}
						dataAttr={{ "data-host-omp-versions": "" }}
						latest={latest}
					/>
					{shownState && heldShown && <OmpHeldNote actionable={actionable} className="mt-1" state={shownState} />}
					{shownState && !missing && testedKind === "unverified" && (
						<OmpTestedNote className="mt-1" state={shownState} />
					)}
					{state && <OmpUpdateFailureNotice state={state} />}
				</>
			}
			id="setting-host-omp"
			label={t("updates.core.name")}
			tipOnly
		/>
	);
}

const HOST_UPDATE_POLL_MS = 1500;

export function HostDesktopRow({ deviceId }: { deviceId: string }) {
	const t = useT();
	const [state, setState] = useState<HostDesktopState>();
	const [failure, setFailure] = useState<InlineFailure>();
	const hostAction = useBusyAction<HostUpdateAction>();
	const pending = hostAction.busy;
	const status = state?.update;
	const updateState = status?.state;

	const read = useCallback(async () => {
		try {
			setState(await window.omp.hostDesktop.get(deviceId));
			setFailure(undefined);
		} catch (error) {
			setFailure(inlineFailure(error, t("updates.host.readFailed")));
		}
	}, [deviceId, t]);

	useEffect(() => {
		void read();
	}, [read]);

	const hostNotice = status?.state === "downloaded" && status.restartAt !== undefined;
	useEffect(() => {
		if (updateState !== "checking" && updateState !== "downloading" && !hostNotice) return;
		const timer = setInterval(() => void read(), HOST_UPDATE_POLL_MS);
		return () => clearInterval(timer);
	}, [read, updateState, hostNotice]);

	const run = (action: HostUpdateAction) =>
		hostAction.run(
			action,
			async () => {
				setState(await window.omp.hostDesktop.update(action, deviceId));
				if (action === "install" || action === "restart-now")
					toast({ variant: "success", message: t("updates.host.installing") });
			},
			t("updates.host.actionFailed"),
		);

	const control = failure ? (
		<Button icon={<RefreshCw />} onClick={() => void read()} size="sm" variant="secondary">
			{t("common.retry")}
		</Button>
	) : !status || status.state === "checking" || pending === "check" ? (
		<Spinner label={t("updates.checking")} size="sm" />
	) : status.state === "available" ? (
		<Button
			icon={<Download />}
			loading={pending === "download"}
			onClick={() => void run("download")}
			size="sm"
			variant="primary"
		>
			{t("updates.host.download")}
		</Button>
	) : status.state === "downloading" ? (
		<UpdateProgress label={t("updates.gui.downloading")} percent={status.percent} />
	) : status.state === "downloaded" ? (
		status.mode === "manual" ? (
			<Badge variant="warning">{t("updates.host.manual")}</Badge>
		) : (
			<Button
				icon={<RotateCcw />}
				loading={pending === "install"}
				onClick={() => void run("install")}
				size="sm"
				variant="primary"
			>
				{t("updates.host.install")}
			</Button>
		)
	) : (
		<div className="flex shrink-0 items-center justify-end gap-1.5">
			<UpdateStatusBadge status={status} />
			<Button icon={<RefreshCw />} onClick={() => void run("check")} size="sm" variant="secondary">
				{t("updates.host.check")}
			</Button>
		</div>
	);

	const hostNote =
		status?.state === "error"
			? status.message
			: status?.state === "auth-required"
				? t("updates.host.authRequired")
				: status?.state === "downloaded" && status.mode === "manual"
					? t("updates.host.manualHint")
					: null;

	return (
		<SettingsRow
			badge={<DeviceChip deviceId={deviceId} />}
			compactControl
			control={control}
			description={t("updates.host.description")}
			footer={
				<>
					<HostVersionLine
						current={state?.version}
						dataAttr={{ "data-host-desktop-version": "" }}
						latest={status && "version" in status ? status.version : null}
					/>
					{failure ? (
						<p className="mt-1 text-sc-md text-(--sc-danger)" role="alert">
							{failure.message}
						</p>
					) : hostNote ? (
						<p className="mt-1 text-sc-md text-(--sc-text-muted)">{hostNote}</p>
					) : status?.state === "downloaded" ? (
						<AutoInstallNotice
							onLater={() => void run("postpone")}
							onRestartNow={() => void run("restart-now")}
							status={status}
						/>
					) : null}
				</>
			}
			id="setting-updates-host"
			label={t("updates.host.name")}
		/>
	);
}

const DOCTOR_BADGE: Record<RpcDoctorCheck["status"], "success" | "warning" | "error"> = {
	ok: "success",
	warning: "warning",
	error: "error",
};

function PluginDoctorRow() {
	const t = useT();
	const tabRpc = useTabRpc();
	const sidecarReady = useSessionStore(state => state.status) === "ready";
	const [result, setResult] = useState<RpcPluginDoctorResult>();
	const [error, setError] = useState<InlineFailure>();
	const { busy: running, run: runDoctor } = useAsyncAction();
	const run = () =>
		void runDoctor(async () => {
			setError(undefined);
			try {
				const response = await tabRpc.getPluginDoctor();
				if (response.success) setResult(response.data as RpcPluginDoctorResult);
				else setError(inlineFailure(response, t("diagnostics.failed")));
			} catch (cause) {
				setError(inlineFailure(cause, t("diagnostics.failed")));
			}
		});
	const problems = result?.checks.filter(check => check.status !== "ok").length ?? 0;
	return (
		<HostScoped>
			<SettingsRow
				compactControl
				control={
					<Button
						disabled={!sidecarReady || running}
						icon={<Stethoscope />}
						loading={running}
						onClick={run}
						size="sm"
					>
						{t("diagnostics.run")}
					</Button>
				}
				footer={
					error ? (
						<div className="mt-2 text-sc-md text-(--sc-danger)" role="alert">
							<span className="block">{error.message}</span>
							{error.cause !== undefined && <ErrorDetail error={error.cause} />}
						</div>
					) : result ? (
						<div className="mt-2 flex flex-col gap-1" data-plugin-doctor>
							<p className="text-sc-md text-(--sc-text-muted)">
								{problems === 0 ? t("diagnostics.allOk") : t("diagnostics.problems", { count: problems })}
							</p>
							<ul className="flex flex-col gap-1">
								{result.checks.map(check => (
									<li
										className="flex min-w-0 items-start gap-2 text-sc-xs"
										data-doctor-check={check.name}
										key={check.name}
									>
										<Badge variant={DOCTOR_BADGE[check.status]}>
											{t(`diagnostics.status.${check.status}`)}
										</Badge>
										<span className="min-w-0 font-mono break-all text-(--sc-text)">{check.name}</span>
										<span className="min-w-0 flex-1 break-words text-(--sc-text-muted)">{check.message}</span>
									</li>
								))}
							</ul>
						</div>
					) : null
				}
				id="setting-diagnostics"
				label={t("diagnostics.name")}
				tipOnly
			/>
		</HostScoped>
	);
}

export function UpdateAuthRow({ onChanged }: { onChanged: () => Promise<void> }) {
	const t = useT();
	const initialInfo = useAsyncRead(() => window.omp.updater.authInfo());
	const [updatedInfo, setUpdatedInfo] = useState<UpdateAuthInfo>();
	const info = updatedInfo ?? initialInfo;
	const [draft, setDraft] = useState("");
	const authAction = useAsyncAction();
	const busy = authAction.busy;
	const [result, setResult] = useState<UpdateAccess>();

	const run = useCallback(
		(action: "test" | "save" | "clear") => {
			setResult(undefined);
			return authAction.run(async () => {
				if (action === "clear") {
					setUpdatedInfo(await window.omp.updater.clearAuth());
				} else {
					const pasted = draft.trim();
					const outcome =
						action === "save"
							? await window.omp.updater.saveAuth(pasted)
							: await window.omp.updater.testAuth(pasted || undefined);
					setResult(outcome.access);
					if (action === "save" && outcome.access === "ok") setDraft("");
					setUpdatedInfo(await window.omp.updater.authInfo());
				}
				if (action !== "test") await onChanged();
			}, t("updates.auth.failed"));
		},
		[authAction.run, draft, onChanged, t],
	);

	const authRequired = useUpdaterStore(state => state.status.state === "auth-required");
	if (!authRequired && !info?.hasStoredToken && !info?.droppedReason) return null;
	const source = info?.source ?? "none";
	return (
		<SettingsRow
			id="settings-updates-auth"
			control={
				info === undefined ? (
					<Spinner label={t("updates.checking")} size="sm" />
				) : (
					<Badge variant={info.source ? "success" : "muted"}>{t(`updates.auth.source.${source}`)}</Badge>
				)
			}
			tipOnly
			footer={
				<div className="mt-1 flex flex-col gap-1">
					{info?.droppedReason && (
						<p className="text-sc-md text-(--sc-warning)" data-updates-auth-dropped role="status">
							{info.droppedReason === KEYCHAIN_WOULD_ASK
								? t("updates.auth.dropped.keychain-would-ask")
								: info.droppedReason}
						</p>
					)}
					{info?.unreadable && (
						<p className="text-sc-md text-(--sc-warning)" data-updates-auth-unreadable role="status">
							{t("updates.auth.unreadable")}
						</p>
					)}
					{info?.canStore === false && (
						<p className="text-sc-md text-(--sc-text-muted)">{t("updates.auth.cannotStore")}</p>
					)}
					{/* One line: the field, then save, test and remove (it wraps only in a narrow column). */}
					<div className="flex flex-wrap items-center gap-2" data-updates-auth-actions>
						{info?.canStore !== false && (
							<>
								<Input
									aria-label={t("updates.auth.tokenLabel")}
									autoComplete="off"
									className="min-w-48 flex-1"
									controlSize="sm"
									disabled={busy}
									mono
									onChange={event => setDraft(event.target.value)}
									placeholder={t("updates.auth.placeholder")}
									spellCheck={false}
									type="password"
									value={draft}
								/>
								<Button
									disabled={busy || draft.trim().length === 0}
									onClick={() => void run("save")}
									size="sm"
									variant="primary"
								>
									{t("updates.auth.save")}
								</Button>
							</>
						)}
						<Button disabled={busy} loading={busy} onClick={() => void run("test")} size="sm">
							{t("updates.auth.test")}
						</Button>
						{info?.hasStoredToken && (
							<Button disabled={busy} onClick={() => void run("clear")} size="sm" variant="ghost">
								{t("updates.auth.clear")}
							</Button>
						)}
					</div>
					{result && (
						<p
							className={`text-sc-xs ${result === "ok" ? "text-(--sc-text-muted)" : "text-(--sc-danger)"}`}
							role="status"
						>
							{t(ACCESS_MESSAGE[result])}
						</p>
					)}
				</div>
			}
			label={t("updates.auth.label")}
		/>
	);
}
