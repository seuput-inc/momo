/**
 * Settings › Updates: one honest overview (checking / up to date / update
 * available / could not verify) over the momo desktop app, the optional
 * GitHub token for its release feed, and a paired host's omp CLI while
 * Settings show that host — each with its current state and its action —
 * then diagnostics (stock `omp plugin doctor`, plus a way to this computer's
 * setup check) and About (the repository and its star).
 *
 * Each fact is scoped to the device it describes: the app is this device's;
 * the omp check is the shown host's, read through that host's tab and
 * dropped the moment Settings show another device. This computer's omp is
 * its own updater's (machine setup's omp row below), never a tab's check, so
 * a tab that runs no omp (another runtime, or one still starting) is no
 * failure here.
 */

import { Cpu, Download, FolderOpen, KeyRound, RefreshCw, RotateCcw, Server, Star, Stethoscope } from "lucide-react";
import { type ReactNode, useCallback, useEffect, useId, useRef, useState } from "react";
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
	Card,
	ErrorDetail,
	IconButton,
	Input,
	ProgressBar,
	Spinner,
} from "../common";
import { DeviceChip } from "../remote/DeviceChip";
import { HostScoped } from "../remote/HostScope";
import { AppAutoUpdateRow } from "./AppAutoUpdateRow";
import { AutoCleanupSection } from "./AutoCleanupSection";
import { DiagnosticsRow } from "./DiagnosticsRow";
import { DiskCareRow } from "./DiskCareRow";
import { LocalBuildRow } from "./LocalBuildRow";
import { OmpHeldNote, OmpTestedNote, OmpUpdateFailureNotice, OmpUpdateRows, ompTestedKind } from "./OmpUpdateRows";
import { ProductStar } from "./ProductStar";
import { RemoveFromComputerRow } from "./RemoveFromComputerRow";
import { SettingsAdvanced, SettingsRow } from "./SettingsLayout";

export type UpdateOverviewState = "checking" | "healthy" | "attention" | "error";

type ShownOverview = Exclude<UpdateOverviewState, "healthy">;

const OVERVIEW_BANNER: Record<ShownOverview, BannerVariant> = {
	checking: "info",
	attention: "warning",
	error: "danger",
};

const OVERVIEW_TITLE: Record<ShownOverview, string> = {
	checking: "updates.systemChecking",
	attention: "updates.systemAttention",
	error: "updates.systemError",
};

const ACCESS_MESSAGE: Record<UpdateAccess, string> = {
	ok: "updates.auth.ok",
	missing: "updates.auth.missing",
	invalid: "updates.auth.invalid",
	denied: "updates.auth.denied",
	network: "updates.auth.network",
};

function appUpdateAvailable(status: UpdateStatus): boolean {
	return status.state === "available" || status.state === "downloading" || status.state === "downloaded";
}

/** "Up to date", or the macOS a newer release needs when this Mac cannot run it. */
function UpToDateBadge({ status }: { status: Extract<UpdateStatus, { state: "not-available" }> }) {
	const t = useT();
	return status.unsupportedSystem ? (
		<Badge variant="warning">{t("updates.needsMacos", { macos: status.unsupportedSystem.minimumMacOS })}</Badge>
	) : (
		<Badge variant="success">{t("updates.upToDate")}</Badge>
	);
}

/**
 * The shown host's omp, as `omp update --check` on that host says it. `device` names the host the facts are about:
 * a result never outlives a switch to another device.
 */
export interface HostOmpCheck {
	device: string;
	core?: RpcOmpUpdateResult;
	error?: InlineFailure;
	checking: boolean;
}

/**
 * Derive the honest aggregate state shown by the updates header: this device's app, and the shown host's omp check
 * (none while Settings show this computer, whose omp has its own row). A host check that has not run (its tab is
 * still starting) is not a failure.
 */
export function updateOverviewState(status: UpdateStatus, omp: HostOmpCheck | null): UpdateOverviewState {
	if (omp?.checking || status.state === "idle" || status.state === "checking") return "checking";
	if (status.state === "error" || omp?.error) return "error";
	if (status.state === "auth-required" || appUpdateAvailable(status) || omp?.core?.updateAvailable) return "attention";
	return "healthy";
}

/**
 * One line per component under the failed-check banner: the app's and omp's
 * localized sentences read as text, each raw cause quieter beneath it.
 */
export function UpdateFailureLines({
	app,
	core,
	coreLabel = "omp",
}: {
	app: Extract<UpdateStatus, { state: "error" }> | null;
	core: InlineFailure | undefined;
	/** Whose omp failed: the host's name goes with it, so the line never reads as this device's. */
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

/**
 * A row's running update: the app download with its percent, the omp update
 * (which reports none) as an indeterminate bar.
 */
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

/**
 * `omp update --check` on the shown host, through its focused tab; nothing while Settings show this computer. The
 * facts are the host's alone: they are dropped when Settings show another device, and an answer that arrives after
 * that switch (or after a newer check) is ignored. A tab whose session is not ready yet is waited for, not a
 * failure: the check runs once it is.
 */
function useHostOmpCheck(host: FocusedHost | undefined): {
	omp: HostOmpCheck | null;
	checkCore: () => Promise<void>;
} {
	const t = useT();
	const tabRpc = useTabRpc();
	const sidecarReady = useSessionStore(state => state.status) === "ready";
	const device = host?.deviceId;
	const online = host?.online ?? false;
	const [omp, setOmp] = useState<HostOmpCheck | null>(null);
	const latest = useRef(0);
	// An answer that lands after Settings closed is nobody's.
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
		// An offline host shows its offline notice (HostScoped): nothing is asked of it until it is back.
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

	// Another device's facts never show, not even for the render before the check above runs again.
	const shown = omp && omp.device === device ? omp : device === undefined ? null : { device, checking: false };
	return { omp: shown, checkCore };
}

/** Cohesive surface card used across Settings › Updates & about: 1px border, subtle header, internal hairlines. */
export function UpdatesCard({
	id,
	title,
	badge,
	actions,
	cardId,
	children,
	className,
}: {
	id?: string;
	title?: ReactNode;
	badge?: ReactNode;
	actions?: ReactNode;
	cardId?: string;
	children: ReactNode;
	className?: string;
}) {
	const headingId = useId();
	return (
		<section
			aria-labelledby={title ? headingId : undefined}
			className={cx("scroll-mt-4", className)}
			data-updates-card={cardId}
			id={id}
		>
			{(title || badge || actions) && (
				<div className="mb-1 flex items-center justify-between gap-2 px-0.5">
					<div className="flex min-w-0 items-center gap-2">
						{title && (
							<h3 className="text-sc-xs font-semibold text-(--sc-text-muted)" id={headingId}>
								{title}
							</h3>
						)}
						{badge}
					</div>
					{actions && <div className="flex shrink-0 items-center gap-1.5">{actions}</div>}
				</div>
			)}
			<Card className="updates-card overflow-hidden" padding="none" radius="lg">
				{children}
			</Card>
		</section>
	);
}

/** Local-only advanced maintenance actions (test a local build, remove Momo from this computer). */
export function UpdatesAdvancedFooter() {
	const host = useFocusedHost();
	if (host || webRuntime() !== null) return null;
	return (
		<SettingsAdvanced>
			<Card className="updates-card overflow-hidden" padding="none" radius="lg">
				<LocalBuildRow />
				<RemoveFromComputerRow />
			</Card>
		</SettingsAdvanced>
	);
}

/** Character count past which the installed release summary offers a More/Less toggle instead of wrapping inline. */
const SUMMARY_CLAMP_CHARS = { ko: 36, en: 56 } as const;

export function UpdatesSection() {
	const t = useT();
	const host = useFocusedHost();
	const status = useUpdaterStore(state => state.status);
	const setStatus = useUpdaterStore(state => state.setStatus);
	const ompUpdateState = useOmpUpdateStore(state => state.state);
	const [guiVersion, setGuiVersion] = useState<string>();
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
		void window.omp.updater.version().then(setGuiVersion, () => undefined);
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

	const localStatusBadge =
		status.state === "not-available" ? (
			<UpToDateBadge status={status} />
		) : status.state === "auth-required" ? (
			<Badge variant="warning">{t("updates.authRequired")}</Badge>
		) : status.state === "error" ? (
			<Badge variant="error">{t("updates.checkFailed")}</Badge>
		) : status.state === "available" ? (
			<Badge variant="info">{t("updates.availableShort")}</Badge>
		) : status.state === "downloaded" && !status.installing ? (
			<Badge variant="success">{t(status.local ? "updates.localBuild.staged" : "updates.readyToInstall")}</Badge>
		) : status.state === "idle" || status.state === "checking" ? (
			<Spinner label={t("updates.checking")} size="sm" />
		) : null;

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
		<div className="updates-stack">
			{/* Healthy, the card badges say so: the banner speaks only for a check, a failure or what needs doing. */}
			{overview !== "healthy" && (
				<Banner live title={t(OVERVIEW_TITLE[overview])} variant={OVERVIEW_BANNER[overview]}>
					{overview === "error" && (appError || coreError) ? (
						<UpdateFailureLines app={appError} core={coreError} coreLabel={hostLabel} />
					) : status.state === "auth-required" ? (
						t(ACCESS_MESSAGE[status.reason])
					) : undefined}
				</Banner>
			)}

			{/* Card 1 — Momo App & Remote Host Updates */}
			<UpdatesCard cardId="app">
				<div className="bg-(--sc-surface-sidebar) px-3.5 py-2.5" data-about-brand>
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
								<p className="text-sc-xs break-words break-keep text-(--sc-text-muted)">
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
								<p className="mt-1 text-sc-xs text-(--sc-text-muted)" data-macos-requirement-line>
									{t("macosRequirement.description", {
										version: status.unsupportedSystem.version,
										macos: status.unsupportedSystem.minimumMacOS,
									})}
								</p>
							)}
							{status.state === "downloaded" && status.mode === "manual" && (
								<p className="mt-1 text-sc-xs text-(--sc-text-muted)">{t("updater.manualInstructions")}</p>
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
			</UpdatesCard>

			{/* Card 2 — Runtime & Tools */}
			<UpdatesCard
				badge={
					!host && ompUpdateState?.installed ? (
						<Badge className="font-mono" variant="muted">
							omp v{ompUpdateState.installed}
						</Badge>
					) : undefined
				}
				cardId="runtime"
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
			</UpdatesCard>

			{/* Card 3 — Storage & Auto-Cleanup */}
			<UpdatesCard
				badge={host ? <Badge variant="muted">{t("settings.navGroup.app")}</Badge> : undefined}
				cardId="storage"
				title={t("updates.card.storageCleanup")}
			>
				<DiskCareRow />
				<AutoCleanupSection />
			</UpdatesCard>

			{/* Card 4 — Diagnostics & About */}
			<UpdatesCard cardId="diagnostics" title={t("updates.card.diagnosticsAbout")}>
				<PluginDoctorRow />
				<DiagnosticsRow />
				<SettingsRow
					compactControl
					control={<ProductStar />}
					description={t("about.repoDesc")}
					tipOnly
					icon={<Star />}
					id="setting-about-star"
					label={t("about.repo")}
				/>
			</UpdatesCard>
		</div>
	);
}

/**
 * The automatic install's quiet line, this computer's or a paired host's: the countdown with "Now" and "Later".
 * Never a modal.
 */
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
	if (status.installing) return null;
	if (status.restartAt !== undefined) {
		return (
			<p
				className="mt-1 flex items-center gap-2 text-sc-xs text-(--sc-text-muted)"
				data-testid="auto-restart-notice"
			>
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
	return null;
}

/**
 * omp on the paired host the focused tab runs on: what `omp update --check` says there, and an update
 * run by that host's own OmpUpdater (helpers released and resumed, the setup supervisor, its tabs moved
 * to the new omp, one run at a time with its scheduled one). Its state is the one the host's own row shows:
 * read once, then followed through the host's pushes. Until the check has answered (the host's tab is still
 * starting) the row says what the host's updater last saw. The held line asks for the Update button only
 * while the row shows one, and never shows once the check finds the installed omp current.
 */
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
	/** The host's check or update ended: read what `omp update --check` says there again. */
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
		// Unreadable: the row keeps what `omp update --check` says.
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

	// A host on Momo 0.3.0 keeps the hold its last check saw after its omp reached that version: the row reads
	// the host's own installed version against it at once, without waiting for this tab's check.
	const stale = state?.held != null && state.installed !== null && !isNewer(state.held.version, state.installed);
	const shownState = state && stale ? { ...state, held: null } : state;
	// The check's answer when there is one, else what the host's updater saw last (a held omp is a newer one).
	// A host without omp answers empty versions: the row shows none, not what its updater saw before omp went.
	const missing = core?.installed === false;
	const current = missing ? null : core?.currentVersion || shownState?.installed || null;
	const latest = missing ? null : core?.latestVersion || shownState?.latest || null;
	const updatable = core ? core.updateAvailable : Boolean(shownState?.held);
	const knownCurrent =
		!core &&
		shownState !== undefined &&
		shownState.installed !== null &&
		(shownState.latest === null ? stale : !isNewer(shownState.latest, shownState.installed));
	// What the row shows in place of a button decides whether the held line may ask for one.
	const control = coreError ? (
		<Badge variant="error">{t("updates.checkFailed")}</Badge>
	) : core?.installed === false ? (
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
	// The live check found the installed omp current: a hold an older host still reports is not news.
	const heldShown = shownState !== undefined && (core ? core.updateAvailable : true);

	const testedKind = shownState ? ompTestedKind(shownState) : "none";

	return (
		<SettingsRow
			compactControl
			id="setting-host-omp"
			badge={<DeviceChip deviceId={deviceId} />}
			control={control}
			description={t("updates.core.hostDescription", { device: hostName })}
			tipOnly
			footer={
				<>
					<p className="mt-0.5 flex flex-wrap items-center gap-x-1.5 text-sc-xs tabular-nums text-(--sc-text-muted)">
						<span data-host-omp-versions>
							{t("updates.current")}{" "}
							<span className="font-mono text-(--sc-text)">{current ? `v${current}` : "—"}</span>
							{" · "}
							{t("updates.latest")}{" "}
							<span className="font-mono text-(--sc-text)">{latest ? `v${latest}` : "—"}</span>
						</span>
						{shownState && !missing && testedKind === "tested" && (
							<>
								<span aria-hidden>·</span>
								<OmpTestedNote inline state={shownState} />
							</>
						)}
					</p>
					{shownState && heldShown && <OmpHeldNote actionable={actionable} className="mt-1" state={shownState} />}
					{shownState && !missing && testedKind === "unverified" && (
						<OmpTestedNote className="mt-1" state={shownState} />
					)}
					{state && <OmpUpdateFailureNotice state={state} />}
				</>
			}
			icon={<Cpu />}
			label={t("updates.core.name")}
		/>
	);
}

/** How often the host row re-reads a host's check or download in progress. */
const HOST_UPDATE_POLL_MS = 1500;

/**
 * B26: Momo on the paired host the focused tab runs on — its version and
 * updater state, with Check, Download and Install & restart run on the host.
 * The host refuses an install while anything runs there (`host_busy`) and one
 * that needs someone at it (`update_not_ready`, the macOS manual installer).
 */
export function HostDesktopRow({ deviceId }: { deviceId: string }) {
	const t = useT();
	const [state, setState] = useState<HostDesktopState>();
	const [failure, setFailure] = useState<InlineFailure>();
	const [pending, setPending] = useState<HostUpdateAction>();
	const updateState = state?.update.state;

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

	const hostUpdate = state?.update;
	const hostNotice = hostUpdate?.state === "downloaded" && hostUpdate.restartAt !== undefined;
	// The host's check and download run on after its reply, and its automatic install's notice changes there: follow them.
	useEffect(() => {
		if (updateState !== "checking" && updateState !== "downloading" && !hostNotice) return;
		const timer = setInterval(() => void read(), HOST_UPDATE_POLL_MS);
		return () => clearInterval(timer);
	}, [read, updateState, hostNotice]);

	const run = async (action: HostUpdateAction) => {
		setPending(action);
		try {
			setState(await window.omp.hostDesktop.update(action, deviceId));
			if (action === "install" || action === "restart-now")
				toast({ variant: "success", message: t("updates.host.installing") });
		} catch (error) {
			toastError({ title: t("updates.host.actionFailed"), error });
		} finally {
			setPending(undefined);
		}
	};

	const status = state?.update;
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
			{status.state === "error" ? (
				<Badge variant="error">{t("updates.checkFailed")}</Badge>
			) : status.state === "auth-required" ? (
				<Badge variant="warning">{t("updates.authRequired")}</Badge>
			) : status.state === "not-available" ? (
				<UpToDateBadge status={status} />
			) : null}
			<Button icon={<RefreshCw />} onClick={() => void run("check")} size="sm" variant="secondary">
				{t("updates.host.check")}
			</Button>
		</div>
	);

	return (
		<SettingsRow
			badge={<DeviceChip deviceId={deviceId} />}
			compactControl
			control={control}
			description={t("updates.host.description")}
			tipOnly
			footer={
				<>
					{/* Compact single-line version delta: release summaries are never repeated on host comparison rows. */}
					<p
						className="mt-0.5 flex flex-wrap items-center gap-x-1.5 text-sc-xs tabular-nums text-(--sc-text-muted)"
						data-host-desktop-version
					>
						<span>
							{t("updates.current")}{" "}
							<span className="font-mono text-(--sc-text)">{state?.version ? `v${state.version}` : "—"}</span>
						</span>
						<span aria-hidden>·</span>
						<span>
							{t("updates.latest")}{" "}
							<span className="font-mono text-(--sc-text)">
								{status && "version" in status ? `v${status.version}` : "—"}
							</span>
						</span>
					</p>
					{failure ? (
						<p className="mt-1 text-sc-xs text-(--sc-danger)" role="alert">
							{failure.message}
						</p>
					) : status?.state === "error" ? (
						<p className="mt-1 text-sc-xs text-(--sc-text-muted)">{status.message}</p>
					) : status?.state === "auth-required" ? (
						<p className="mt-1 text-sc-xs text-(--sc-text-muted)">{t("updates.host.authRequired")}</p>
					) : status?.state === "downloaded" && status.mode === "manual" ? (
						<p className="mt-1 text-sc-xs text-(--sc-text-muted)">{t("updates.host.manualHint")}</p>
					) : status?.state === "downloaded" ? (
						<AutoInstallNotice
							onLater={() => void run("postpone")}
							onRestartNow={() => void run("restart-now")}
							status={status}
						/>
					) : null}
				</>
			}
			icon={<Server />}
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

/**
 * Diagnostics (mixdog's "Run doctor"): stock `omp plugin doctor --json` on the
 * tab's machine, run on demand; this computer's Bun/omp/Git/gh/Node check lives
 * in Settings › General › Machine setup, one click away.
 */
function PluginDoctorRow() {
	const t = useT();
	const tabRpc = useTabRpc();
	const sidecarReady = useSessionStore(state => state.status) === "ready";
	const [result, setResult] = useState<RpcPluginDoctorResult>();
	const [error, setError] = useState<InlineFailure>();
	const [running, setRunning] = useState(false);
	const run = async () => {
		setRunning(true);
		setError(undefined);
		try {
			const response = await tabRpc.getPluginDoctor();
			if (response.success) setResult(response.data as RpcPluginDoctorResult);
			else setError(inlineFailure(response, t("diagnostics.failed")));
		} catch (cause) {
			setError(inlineFailure(cause, t("diagnostics.failed")));
		} finally {
			setRunning(false);
		}
	};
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
						onClick={() => void run()}
						size="sm"
					>
						{t("diagnostics.run")}
					</Button>
				}
				description={t("diagnostics.description")}
				tipOnly
				footer={
					error ? (
						<div className="mt-2 text-sc-xs text-(--sc-danger)" role="alert">
							<span className="block">{error.message}</span>
							{error.cause !== undefined && <ErrorDetail error={error.cause} />}
						</div>
					) : result ? (
						<div className="mt-2 flex flex-col gap-1" data-plugin-doctor>
							<p className="text-sc-xs text-(--sc-text-muted)">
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
				icon={<Stethoscope />}
				id="setting-diagnostics"
				label={t("diagnostics.name")}
			/>
		</HostScoped>
	);
}

/**
 * GitHub token for the update check (releases are public, so the default user
 * never sees this): shown only when the updater reports `auth-required` or a
 * token is already saved (so it can be removed). It offers the active source
 * (env → gh → saved token; none = anonymous), a masked field to save a token
 * (encrypted by the main process), a test, and removal of the saved token.
 */
export function UpdateAuthRow({ onChanged }: { onChanged: () => Promise<void> }) {
	const t = useT();
	const [info, setInfo] = useState<UpdateAuthInfo>();
	const [draft, setDraft] = useState("");
	const [busy, setBusy] = useState(false);
	const [result, setResult] = useState<UpdateAccess>();

	useEffect(() => {
		void window.omp.updater.authInfo().then(setInfo, () => undefined);
	}, []);

	const run = useCallback(
		async (action: "test" | "save" | "clear") => {
			setBusy(true);
			setResult(undefined);
			try {
				if (action === "clear") {
					setInfo(await window.omp.updater.clearAuth());
				} else {
					const pasted = draft.trim();
					const outcome =
						action === "save"
							? await window.omp.updater.saveAuth(pasted)
							: await window.omp.updater.testAuth(pasted || undefined);
					setResult(outcome.access);
					if (action === "save" && outcome.access === "ok") setDraft("");
					setInfo(await window.omp.updater.authInfo());
				}
				if (action !== "test") await onChanged();
			} catch (error) {
				toastError({ title: t("updates.auth.failed"), error });
			} finally {
				setBusy(false);
			}
		},
		[draft, onChanged, t],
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
			description={t("updates.auth.description")}
			tipOnly
			footer={
				<div className="mt-1 flex flex-col gap-1">
					{info?.droppedReason && (
						<p className="text-sc-xs text-(--sc-warning)" data-updates-auth-dropped role="status">
							{info.droppedReason === KEYCHAIN_WOULD_ASK
								? t("updates.auth.dropped.keychain-would-ask")
								: info.droppedReason}
						</p>
					)}
					{info?.unreadable && (
						<p className="text-sc-xs text-(--sc-warning)" data-updates-auth-unreadable role="status">
							{t("updates.auth.unreadable")}
						</p>
					)}
					{info?.canStore === false && (
						<p className="text-sc-xs text-(--sc-text-muted)">{t("updates.auth.cannotStore")}</p>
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
			icon={<KeyRound />}
			label={t("updates.auth.label")}
		/>
	);
}
