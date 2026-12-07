import { Check, Copy, ExternalLink, RefreshCw } from "lucide-react";
import type { MobileWebInstall, MobileWebRequest, MobileWebState } from "../../../shared/mobile-web";
import type { SetupFailure } from "../../../shared/setup";
import { formatBytes, formatElapsed } from "../../lib/format";
import { useT } from "../../lib/i18n";
import { PLATFORM } from "../../lib/keymap";
import { useNowTick } from "../../lib/now-tick";
import { openExternal } from "../../lib/open-external";
import { loadMobileWeb, mobileWebCommand, useMobileWebStore, useMobileWebSync } from "../../stores/mobile-web";
import { useRemoteStore } from "../../stores/remote";
import { webPwa } from "../../web/pwa";
import { pageMayUse } from "../../web/runtime";
import { Banner, Button, Card, CopyButton, InlineNotice, ProgressBar, Spinner } from "../common";
import { QrCode } from "../common/QrCode";
import { ConfirmNewDevicesRow, MobileWebAllowedUsers, MobileWebBlocked, MobileWebDevices } from "./MobileWebDevices";
import { SettingsSection, SettingsSwitchRow } from "./SettingsLayout";
import { SettingsLoadGate, type Translate, useAsyncAction, useBusyAction, useCopyFeedback } from "./shared";
import { IosInstallSteps, WebNotificationsSection } from "./WebNotificationsSection";

type PhaseAction = Exclude<
	MobileWebRequest["action"],
	"enable" | "set-allowed-users" | "set-confirm-new-devices" | "watch"
>;

function installFailureText(t: Translate, failure: SetupFailure): string {
	if (failure.reason === "exit")
		return failure.exitCode == null
			? t("machineSetup.reason.exitUnknown")
			: t("machineSetup.reason.exit", { code: failure.exitCode });
	if (failure.reason === "not-detected" || failure.reason === "prerequisite")
		return t(
			failure.reason === "not-detected" ? "machineSetup.reason.notDetected" : "machineSetup.reason.prerequisite",
			{ name: "Tailscale" },
		);
	return t(`machineSetup.reason.${failure.reason}`);
}

function InstallProgress({ install }: { install: MobileWebInstall }) {
	const t = useT();
	const progress = install.progress;
	const now = useNowTick(progress !== null);
	if (!progress) return null;
	const { download } = progress;
	const total = download?.total ?? null;
	const bytes =
		download === null
			? ""
			: total === null
				? t("machineSetup.progress.downloaded", { received: formatBytes(download.received) })
				: t("machineSetup.progress.download", {
						received: formatBytes(download.received),
						total: formatBytes(total),
					});
	const parts = [
		progress.steps > 1 ? t("mobileWeb.installStep", { step: progress.step, steps: progress.steps }) : "",
		bytes,
		formatElapsed(now - progress.startedAt),
	];
	return (
		<div className="flex min-w-0 flex-col gap-1" data-mobile-web-install-progress>
			<ProgressBar
				ariaLabel={t("mobileWeb.installLabel")}
				tone="progress"
				value={download && total !== null ? download.received / total : undefined}
			/>
			<p className="text-sc-xs break-words text-(--sc-text-muted) tabular-nums">
				{parts.filter(Boolean).join(" · ")}
			</p>
		</div>
	);
}

function MobileWebPhasePanel({ state }: { state: MobileWebState }) {
	const t = useT();
	const { busy: pending, run } = useBusyAction<PhaseAction>();
	const send = (request: MobileWebRequest & { action: PhaseAction }) =>
		void run(request.action, () => mobileWebCommand(request, t("mobileWeb.commandFailed")));
	const btn = (action: PhaseAction, label: string, variant: "primary" | "secondary" | "ghost") => (
		<Button
			data-mobile-web-action={action}
			loading={pending === action}
			onClick={() => send({ action })}
			size="sm"
			variant={variant}
		>
			{label}
		</Button>
	);
	const extBtn = (url: string | null | undefined, label: string, variant: "primary" | "ghost", disabled = false) => (
		<Button
			disabled={disabled}
			icon={<ExternalLink />}
			onClick={() => openExternal(url ?? "")}
			size="sm"
			variant={variant}
		>
			{label}
		</Button>
	);
	const retry = (
		<Button
			data-mobile-web-action="retry"
			icon={<RefreshCw />}
			loading={pending === "retry"}
			onClick={() => send({ action: "retry" })}
			size="sm"
			variant="secondary"
		>
			{t("common.retry")}
		</Button>
	);
	const funnel = state.funnelExposed && (
		<Banner actions={retry} className="mt-2" live title={t("mobileWeb.funnel.title")} variant="danger">
			{t("mobileWeb.funnel.body")}
		</Banner>
	);
	const body = (() => {
		switch (state.phase) {
			case "off":
			case "ready":
				return null;
			case "detecting":
			case "starting":
				return <Spinner className="mt-2" label={t(`mobileWeb.phase.${state.phase}`)} size="sm" />;
			case "not-installed": {
				const failure = state.install?.failure;
				return (
					<>
						{failure && (
							<InlineNotice
								className="mt-1"
								detail={failure.detail}
								live
								title={`${t("mobileWeb.installFailed")} ${installFailureText(t, failure)}`}
								tone="danger"
							/>
						)}
						<Banner
							actions={
								<>
									{btn("install", t("mobileWeb.install"), "primary")}
									{state.install?.manualUrl &&
										extBtn(state.install.manualUrl, t("mobileWeb.installManual"), "ghost")}
								</>
							}
							className="mt-2"
							title={t("mobileWeb.phase.notInstalled")}
						>
							{t("mobileWeb.phase.notInstalledDesc")}
						</Banner>
					</>
				);
			}
			case "installing":
				return (
					<div className="mt-2 flex min-w-0 flex-col gap-2">
						<div className="flex min-w-0 flex-wrap items-center gap-3">
							<Spinner label={t("mobileWeb.installing")} size="sm" />
							{btn("cancel-install", t("common.cancel"), "ghost")}
						</div>
						{state.install && <InstallProgress install={state.install} />}
					</div>
				);
			case "app-not-running":
				return (
					<Banner actions={btn("start-app", t("mobileWeb.startApp"), "primary")} className="mt-2">
						{t("mobileWeb.phase.appNotRunning")}
					</Banner>
				);
			case "needs-os-approval": {
				const windows = state.tailscale ? state.tailscale.variant === "windows" : PLATFORM === "windows";
				return (
					<Banner
						actions={
							windows ? undefined : btn("open-system-settings", t("mobileWeb.openSystemSettings"), "primary")
						}
						className="mt-2"
						variant="warning"
					>
						{t(windows ? "mobileWeb.phase.needsOsApprovalWindows" : "mobileWeb.phase.needsOsApprovalMac")}
					</Banner>
				);
			}
			case "needs-login":
				return (
					<Banner actions={btn("login", t("mobileWeb.signIn"), "primary")} className="mt-2">
						{t("mobileWeb.phase.needsLogin")}
					</Banner>
				);
			case "logging-in":
				return (
					<div className="mt-2 flex min-w-0 flex-wrap items-center gap-3">
						<Spinner label={t("mobileWeb.phase.loggingIn")} size="sm" />
						{btn("login", t("mobileWeb.reopenLogin"), "secondary")}
						{btn("disable", t("common.cancel"), "ghost")}
					</div>
				);
			case "needs-machine-approval":
				return (
					<Banner
						actions={state.guideUrl ? extBtn(state.guideUrl, t("mobileWeb.openAdmin"), "primary") : undefined}
						className="mt-2"
						title={t("mobileWeb.phase.needsMachineApproval")}
						variant="warning"
					>
						{t("mobileWeb.phase.needsMachineApprovalDesc")}
					</Banner>
				);
			case "https-disabled":
				return (
					<Banner
						actions={extBtn(state.guideUrl, t("mobileWeb.enableHttps"), "primary", !state.guideUrl)}
						className="mt-2"
						title={t("mobileWeb.phase.httpsDisabled")}
						variant="warning"
					>
						<p>{t("mobileWeb.phase.httpsDisabledDesc")}</p>
						<div className="mt-2 flex min-w-0 flex-col gap-1" data-mobile-web-admin-message>
							<span className="text-sc-xs font-medium text-(--sc-text-muted)">
								{t("mobileWeb.adminMessageLabel")}
							</span>
							<div className="flex min-w-0 items-start gap-1">
								<p className="min-w-0 flex-1 text-sc-sm break-words text-(--sc-text) select-text">
									{t("mobileWeb.adminMessage")}
								</p>
								<CopyButton label={t("mobileWeb.adminMessageCopy")} text={t("mobileWeb.adminMessage")} />
							</div>
						</div>
					</Banner>
				);
			case "serve-blocked":
			case "error":
				return (
					<Banner
						actions={retry}
						className="mt-2"
						live
						title={t(state.phase === "error" ? "mobileWeb.phase.error" : "mobileWeb.phase.serveBlocked")}
						variant="danger"
					>
						{state.detail && (
							<details className="mt-1 min-w-0 text-sc-xs" data-mobile-web-details>
								<summary className="cursor-pointer text-(--sc-text-muted)">{t("mobileWeb.details")}</summary>
								<Card
									as="pre"
									className="mt-1 max-h-40 overflow-auto font-mono break-all whitespace-pre-wrap text-(--sc-text-secondary) select-text"
									padding="sm"
								>
									{state.detail}
								</Card>
							</details>
						)}
					</Banner>
				);
		}
	})();
	if (!body && !funnel) return null;
	return (
		<div data-mobile-web-phase={state.phase}>
			{funnel}
			{body}
		</div>
	);
}

const STORE_LINKS = [
	{
		labelKey: "mobileWeb.step1Ios",
		qrKey: "mobileWeb.qrIos",
		url: "https://apps.apple.com/app/tailscale/id1470499037",
	},
	{
		labelKey: "mobileWeb.step1Android",
		qrKey: "mobileWeb.qrAndroid",
		url: "https://play.google.com/store/apps/details?id=com.tailscale.ipn",
	},
] as const;
const DOWNLOAD_URL = "https://tailscale.com/download";

const STEP_BADGE_CLASS =
	"mt-px flex size-5 shrink-0 items-center justify-center rounded-full bg-(--sc-selected) text-sc-2xs font-semibold text-(--sc-text-secondary)";

function MobileWebConnect({ state, url }: { state: MobileWebState; url: string }) {
	const t = useT();
	const clipboard = useCopyFeedback();
	return (
		<SettingsSection title={t("mobileWeb.connect.title")}>
			<div className="settings-row flex min-w-0 flex-wrap items-center gap-4 py-3" data-mobile-web-link>
				<div className="flex min-w-0 flex-1 basis-56 flex-col gap-3">
					<span
						className="min-w-0 font-mono text-sc-lg break-all text-(--sc-text) select-all"
						data-copyable={url}
						id="settings-mobile-web-link"
					>
						{url}
					</span>
					<div>
						<Button
							data-copied={clipboard.copied || undefined}
							data-mobile-web-copy
							icon={clipboard.copied ? <Check /> : <Copy />}
							onClick={() => clipboard.copy(url)}
							size="lg"
							variant="primary"
						>
							{t(clipboard.copied ? "mobileWeb.linkCopied" : "mobileWeb.copyLink")}
						</Button>
						{clipboard.liveRegion}
					</div>
				</div>
				<QrCode size={132} title={t("mobileWeb.qr")} value={url} />
			</div>
			<div className="settings-row py-2">
				<ol className="flex flex-col gap-3" data-mobile-web-steps>
					<li className="flex min-w-0 gap-2.5">
						<span aria-hidden className={STEP_BADGE_CLASS}>
							1
						</span>
						<div className="flex min-w-0 flex-1 flex-col gap-2">
							<p className="text-sc-md">{t("mobileWeb.step1")}</p>
							<div className="flex flex-wrap items-start gap-4">
								{STORE_LINKS.map(store => (
									<div
										className="flex flex-col items-center gap-1"
										data-mobile-web-store={store.url}
										key={store.url}
									>
										<QrCode size={72} title={t(store.qrKey)} value={store.url} />
										<Button
											icon={<ExternalLink />}
											onClick={() => openExternal(store.url)}
											size="sm"
											variant="ghost"
										>
											{t(store.labelKey)}
										</Button>
									</div>
								))}
							</div>
							<div>
								<Button
									icon={<ExternalLink />}
									onClick={() => openExternal(DOWNLOAD_URL)}
									size="sm"
									variant="ghost"
								>
									{t("mobileWeb.download")}
								</Button>
							</div>
						</div>
					</li>
					<li className="flex min-w-0 gap-2.5">
						<span aria-hidden className={STEP_BADGE_CLASS}>
							2
						</span>
						<div className="flex min-w-0 flex-1 flex-col gap-1">
							<p className="text-sc-md break-words">
								{state.user ? t("mobileWeb.step2", { user: state.user }) : t("mobileWeb.step2NoUser")}
							</p>
							{state.phones.length > 0 ? (
								<ul className="flex flex-col gap-0.5" data-mobile-web-phones>
									{state.phones.map(name => (
										<li className="text-sc-sm text-(--sc-success)" key={name}>
											{t("mobileWeb.phoneConnected", { name })}
										</li>
									))}
								</ul>
							) : (
								<Spinner label={t("mobileWeb.phoneWaiting")} size="sm" />
							)}
						</div>
					</li>
					<li className="flex min-w-0 gap-2.5">
						<span aria-hidden className={STEP_BADGE_CLASS}>
							3
						</span>
						<p className="min-w-0 flex-1 text-sc-md break-words">{t("mobileWeb.step3")}</p>
					</li>
					<li className="flex min-w-0 gap-2.5" data-mobile-web-ios-install>
						<span aria-hidden className={STEP_BADGE_CLASS}>
							4
						</span>
						<div className="flex min-w-0 flex-1 flex-col gap-2">
							<p className="text-sc-md">{t("mobileWeb.step4")}</p>
							<IosInstallSteps />
						</div>
					</li>
				</ol>
			</div>
		</SettingsSection>
	);
}

export function MobileWebSection() {
	const pwa = webPwa();
	if (!pwa) return <MobileWebHostSection />;
	return (
		<>
			<WebNotificationsSection pwa={pwa} />
			{pageMayUse("pairing-admin") && <MobileWebHostSection />}
		</>
	);
}

function MobileWebHostSection() {
	const t = useT();
	useMobileWebSync();
	const state = useMobileWebStore(store => store.state);
	const devices = useMobileWebStore(store => store.devices);
	const blocked = useMobileWebStore(store => store.blocked);
	const loadError = useMobileWebStore(store => store.loadError);
	const toggleAction = useAsyncAction();
	const sharing = useRemoteStore(store => store.state?.host.enabled === true);

	return (
		<SettingsLoadGate
			error={loadError}
			errorTitle={t("mobileWeb.loadFailed")}
			loadingFallback={
				<div className="flex justify-center py-8">
					<Spinner />
				</div>
			}
			onRetry={() => void loadMobileWeb()}
			ready={state !== null}
		>
			{state && (
				<div data-mobile-web-section data-mobile-web-state={state.phase}>
					<SettingsSection>
						<SettingsSwitchRow
							checked={state.enabled}
							disabled={toggleAction.busy}
							footer={<MobileWebPhasePanel state={state} />}
							id="settings-mobile-web-toggle"
							label={t("mobileWeb.toggle")}
							onCheckedChange={enabled =>
								void toggleAction.run(() =>
									mobileWebCommand({ action: enabled ? "enable" : "disable" }, t("mobileWeb.toggleFailed")),
								)
							}
							tipOnly
						/>
						{state.enabled && !sharing && <ConfirmNewDevicesRow state={state} />}
					</SettingsSection>
					{state.enabled && state.phase === "ready" && state.url && (
						<MobileWebConnect state={state} url={state.url} />
					)}
					{(state.enabled || (devices?.length ?? 0) > 0) && <MobileWebDevices devices={devices ?? []} />}
					{!sharing && (blocked?.length ?? 0) > 0 && <MobileWebBlocked blocked={blocked ?? []} />}
					{!sharing && state.enabled && <MobileWebAllowedUsers state={state} />}
				</div>
			)}
		</SettingsLoadGate>
	);
}
