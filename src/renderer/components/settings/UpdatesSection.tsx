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

import {
	Cpu,
	Download,
	FolderOpen,
	KeyRound,
	Package,
	RefreshCw,
	RotateCcw,
	Server,
	Star,
	Stethoscope,
} from "lucide-react";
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
import { useLang, useT } from "../../lib/i18n";
import { useTabRpc } from "../../lib/tab-rpc";
import { useSecondsUntil } from "../../lib/use-seconds-until";
import { useInstalledReleaseSummary } from "../../lib/whats-new";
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
	Input,
	ProgressBar,
	Spinner,
} from "../common";
import { DeviceChip } from "../remote/DeviceChip";
import { HostScoped } from "../remote/HostScope";
import { AppAutoUpdateRow } from "./AppAutoUpdateRow";
import { DiagnosticsRow } from "./DiagnosticsRow";
import { LocalBuildRow } from "./LocalBuildRow";
import { OmpHeldNote, OmpTestedNote, OmpUpdateFailureNotice } from "./OmpUpdateRows";
import { ProductStar } from "./ProductStar";
import { RemoveFromComputerRow } from "./RemoveFromComputerRow";
import { SettingsAdvanced, SettingsRow, SettingsSection } from "./SettingsLayout";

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

export function UpdatesSection() {
	const t = useT();
	const host = useFocusedHost();
	const status = useUpdaterStore(state => state.status);
	const setStatus = useUpdaterStore(state => state.setStatus);
	const [guiVersion, setGuiVersion] = useState<string>();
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

	return (
		<SettingsSection>
			{/* The check sits on the brand's line: the section needs no header row of its own. */}
			<div className="mb-3 flex items-center gap-3" data-about-brand>
				<BrandMark size={40} variant="tile" />
				<div className="min-w-0 flex-1">
					<div className="text-sc-lg font-semibold tracking-(--sc-tracking-tight) text-(--sc-text)">Momo</div>
					<div className="text-sc-xs break-words break-keep text-(--sc-text-muted)">
						<span className="font-mono">{guiVersion ? `v${guiVersion}` : "—"}</span>
						{installedSummary && <span data-version-summary="installed"> · {installedSummary}</span>}
					</div>
				</div>
				<Button disabled={checking} icon={<RefreshCw />} loading={checking} onClick={check} size="sm">
					{t("updates.checkAll")}
				</Button>
			</div>

			{/* Healthy, the rows' own badges say so: the banner speaks only for a check, a failure or what needs doing. */}
			{overview !== "healthy" && (
				<Banner className="my-3" live title={t(OVERVIEW_TITLE[overview])} variant={OVERVIEW_BANNER[overview]}>
					{overview === "error" && (appError || coreError) ? (
						<UpdateFailureLines app={appError} core={coreError} coreLabel={hostLabel} />
					) : status.state === "auth-required" ? (
						t(ACCESS_MESSAGE[status.reason])
					) : undefined}
				</Banner>
			)}

			<SettingsRow
				badge={host ? <Badge variant="muted">{t("settings.navGroup.app")}</Badge> : undefined}
				control={
					status.state === "available" ? (
						<Button icon={<Download />} onClick={() => runUpdaterAction("download")} size="sm" variant="primary">
							{status.mode === "manual" ? t("updater.downloadInstaller") : t("updater.download")}
						</Button>
					) : status.state === "downloading" ? (
						<UpdateProgress label={t("updates.gui.downloading")} percent={status.percent} />
					) : status.state === "downloaded" && status.installing ? (
						<Spinner label={t("updater.card.installing", { version: status.version })} size="sm" />
					) : status.state === "downloaded" ? (
						<Button
							icon={status.mode === "manual" ? <FolderOpen /> : <RotateCcw />}
							onClick={() => runUpdaterAction("apply")}
							size="sm"
							variant="primary"
						>
							{status.mode === "manual" ? t("updater.openInstaller") : t("updater.restart")}
						</Button>
					) : status.state === "error" ? undefined : status.state === "auth-required" ? (
						<Badge variant="warning">{t("updates.authRequired")}</Badge>
					) : status.state === "not-available" ? (
						<UpToDateBadge status={status} />
					) : (
						<Spinner label={t("updates.checking")} size="sm" />
					)
				}
				footer={
					<>
						{/* The brand line above names this version; the row says only what is newer. */}
						{status.state !== "not-available" && "version" in status && status.version !== guiVersion && (
							<p className="mt-1 text-sc-xs break-words break-keep text-(--sc-text-muted)">
								{t(
									status.state === "downloaded" && status.local
										? "updates.localBuild.label"
										: "updates.latest",
								)}{" "}
								<span className="font-mono text-(--sc-text)">{status.version}</span>
								{status.summary?.[lang] && (
									<span data-version-summary="available"> · {status.summary[lang]}</span>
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
					</>
				}
				icon={<Package />}
				label={t("updates.gui.name")}
			/>

			<AppAutoUpdateRow />

			<UpdateAuthRow onChanged={check} />

			{/* This computer's omp is updated below (auto switch, Update now); this row is a paired host's omp, updated by that host's own OmpUpdater. */}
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

			{host && (
				<HostScoped>
					<HostDesktopRow deviceId={host.deviceId} key={host.deviceId} />
				</HostScoped>
			)}

			<PluginDoctorRow />

			<DiagnosticsRow />

			<SettingsRow
				control={<ProductStar />}
				description={t("about.repoDesc")}
				tipOnly
				icon={<Star />}
				id="setting-about-star"
				label={t("about.repo")}
			/>

			{/* This computer's own removal: never from a phone's page, nor while Settings show a paired host. */}
			{!host && webRuntime() === null && (
				<SettingsAdvanced>
					<LocalBuildRow />
					<RemoveFromComputerRow />
				</SettingsAdvanced>
			)}
		</SettingsSection>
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
	const current = core?.currentVersion ?? shownState?.installed ?? null;
	const latest = core?.latestVersion ?? shownState?.latest ?? null;
	const updatable = core ? core.updateAvailable : Boolean(shownState?.held);
	const knownCurrent =
		!core &&
		shownState !== undefined &&
		shownState.installed !== null &&
		(shownState.latest === null ? stale : !isNewer(shownState.latest, shownState.installed));
	// What the row shows in place of a button decides whether the held line may ask for one.
	const control = coreError ? (
		<Badge variant="error">{t("updates.checkFailed")}</Badge>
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

	return (
		<SettingsRow
			id="setting-host-omp"
			badge={<DeviceChip deviceId={deviceId} />}
			control={control}
			description={t("updates.core.hostDescription", { device: hostName })}
			tipOnly
			footer={
				<>
					<p className="mt-1 text-sc-xs text-(--sc-text-muted)" data-host-omp-versions>
						{t("updates.current")} <span className="font-mono text-(--sc-text)">{current ?? "—"}</span>
						{" · "}
						{t("updates.latest")} <span className="font-mono text-(--sc-text)">{latest ?? "—"}</span>
					</p>
					{shownState && heldShown && <OmpHeldNote actionable={actionable} className="mt-1" state={shownState} />}
					{shownState && <OmpTestedNote className="mt-1" state={shownState} />}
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
	const { lang } = useLang();
	const installedSummary = useInstalledReleaseSummary(state?.version, lang);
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
	const latestSummary =
		status && "summary" in status
			? status.summary?.[lang]
			: status?.state === "not-available" && status.version === state?.version
				? installedSummary
				: undefined;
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
		<div className="flex items-center gap-2">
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
			control={control}
			description={t("updates.host.description")}
			tipOnly
			footer={
				<>
					<div className="mt-1 text-sc-xs text-(--sc-text-muted)" data-host-desktop-version>
						<p>
							{t("updates.current")} <span className="font-mono text-(--sc-text)">{state?.version ?? "—"}</span>
							{installedSummary && <span data-version-summary="host-installed"> · {installedSummary}</span>}
						</p>
						<p>
							{t("updates.latest")}{" "}
							<span className="font-mono text-(--sc-text)">
								{status && "version" in status ? status.version : "—"}
							</span>
							{latestSummary && <span data-version-summary="host-latest"> · {latestSummary}</span>}
						</p>
					</div>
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
