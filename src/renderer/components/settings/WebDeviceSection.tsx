import { Download } from "lucide-react";
import { useSyncExternalStore } from "react";
import { uiLocale } from "../../lib/format";
import { useT } from "../../lib/i18n";
import { installStepKeys } from "../../web/install";
import { useInstallGuidance } from "../../web/install-ui";
import { linkLog } from "../../web/link-log";
import type { WebPwa } from "../../web/pwa";
import { Button, SectionLabel } from "../common";
import { SettingsAdvanced, SettingsRow, SettingsSection } from "./SettingsLayout";
import { useAsyncAction } from "./shared";

function InstallStepList({ steps }: { steps: readonly string[] }) {
	const t = useT();
	return (
		<ol
			className="flex list-decimal flex-col gap-1 ps-5 text-sc-sm text-(--sc-text-secondary)"
			data-web-install-steps
		>
			{steps.map(key => (
				<li key={key}>{t(key)}</li>
			))}
		</ol>
	);
}

/** Share › Add to Home Screen, for iOS and iPadOS. */
export function IosInstallSteps() {
	return <InstallStepList steps={installStepKeys("ios-share")} />;
}

function InstallSection({ pwa }: { pwa: WebPwa }) {
	const t = useT();
	const guidance = useInstallGuidance(pwa);
	const installAction = useAsyncAction();
	// Installed there is nothing to do: no group at all.
	if (guidance === "none" || guidance === "installed") return null;
	const steps = installStepKeys(guidance);
	return (
		<SettingsSection title={t("web.install.title")}>
			<div data-web-install={guidance}>
				{steps.length > 0 && (
					<SettingsRow
						id="settings-web-install"
						label={t(guidance === "ios-share" ? "web.install.iosTitle" : "web.install.menu")}
					>
						<InstallStepList steps={steps} />
					</SettingsRow>
				)}
				{guidance === "prompt" && (
					<SettingsRow
						compactControl
						control={
							<Button
								icon={<Download />}
								loading={installAction.busy}
								onClick={() => void installAction.run(() => pwa.install.install())}
								size="sm"
							>
								{t("web.install.menu")}
							</Button>
						}
						id="settings-web-install"
						label={t("web.install.androidTitle")}
					/>
				)}
			</div>
		</SettingsSection>
	);
}

const HELP_KEYS = ["web.link.help.tailscale", "web.link.help.network"] as const;

/** This page's recent link events, newest first, and what to check when the link fails. */
function ConnectionFold() {
	const t = useT();
	const events = useSyncExternalStore(linkLog.subscribe, linkLog.entries);
	return (
		<SettingsAdvanced label={t("web.link.title")}>
			<div className="flex flex-col gap-3 text-sc-sm" data-web-link-log>
				{events.length === 0 ? (
					<p className="text-(--sc-text-muted)">{t("web.link.empty")}</p>
				) : (
					<ol className="flex flex-col gap-1">
						{events.toReversed().map(event => (
							<li data-link-event={event.kind} key={`${event.at}-${event.kind}-${event.detail ?? ""}`}>
								<time
									className="text-(--sc-text-muted) tabular-nums"
									dateTime={new Date(event.at).toISOString()}
								>
									{new Date(event.at).toLocaleTimeString(uiLocale())}
								</time>{" "}
								{t(`web.link.${event.kind}`)}
								{event.detail && <span className="text-(--sc-text-muted)"> · {event.detail}</span>}
							</li>
						))}
					</ol>
				)}
				<div>
					<SectionLabel as="div">{t("web.link.help")}</SectionLabel>
					<ul className="list-disc ps-5 text-(--sc-text-secondary)">
						{HELP_KEYS.map(key => (
							<li key={key}>{t(key)}</li>
						))}
					</ul>
				</div>
			</div>
		</SettingsAdvanced>
	);
}

export function WebDeviceSection({ pwa }: { pwa: WebPwa }) {
	return (
		<div data-web-device-section>
			<InstallSection pwa={pwa} />
			<ConnectionFold />
		</div>
	);
}
