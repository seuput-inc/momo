/**
 * Settings › Devices & connections › Mobile web: Momo's own page on this computer, published to the
 * user's tailnet with `tailscale serve`, so a phone or tablet signed in to the same Tailscale account runs Momo
 * in its browser — no code, no QR to scan, the first visit connects it.
 *
 * The switch turns it on; main walks the Tailscale steps (install, start, approve, sign in, HTTPS) and
 * the phase panel under the switch shows the current one with its single next action. When it is ready the
 * link (a big Copy button and one QR) and the phone-side steps appear, then the connected devices (Block), the
 * blocked ones (Unblock) and the allowed Tailscale users. "Approve new devices on this computer" brings back a
 * confirm step. Main owns the state (`window.omp.mobileWeb`, stores/mobile-web.ts); this page tells main it is
 * open (`watch`) so Tailscale is polled every 2 s meanwhile.
 */
import { RefreshCw } from "lucide-react";
import { useState } from "react";
import { useT } from "../../lib/i18n";
import { loadMobileWeb, mobileWebCommand, useMobileWebStore, useMobileWebSync } from "../../stores/mobile-web";
import { useRemoteStore } from "../../stores/remote";
import { webPwa } from "../../web/pwa";
import { pageMayUse } from "../../web/runtime";
import { Banner, Button, ErrorDetail, Spinner } from "../common";
import { MobileWebConnect } from "./MobileWebConnect";
import { ConfirmNewDevicesRow, MobileWebAllowedUsers, MobileWebBlocked, MobileWebDevices } from "./MobileWebDevices";
import { MobileWebPhasePanel } from "./MobileWebPhase";
import { SettingsSection, SettingsSwitchRow } from "./SettingsLayout";
import { WebNotificationsSection } from "./WebNotificationsSection";

/**
 * On the computer: the whole section. On the web page (a paired device): this device's own notification and install
 * controls, then the computer's section too while the page holds `pairing-admin` (every paired device does by default,
 * item 216: the owner administers pairing from the phone as from the computer).
 */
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
	const [toggling, setToggling] = useState(false);
	const sharing = useRemoteStore(store => store.state?.host.enabled === true);

	if (!state) {
		return loadError ? (
			<Banner
				actions={
					<Button icon={<RefreshCw />} onClick={() => void loadMobileWeb()} size="sm" variant="secondary">
						{t("common.retry")}
					</Button>
				}
				live
				title={t("mobileWeb.loadFailed")}
				variant="danger"
			>
				<ErrorDetail error={loadError} />
			</Banner>
		) : (
			<div className="flex justify-center py-8">
				<Spinner />
			</div>
		);
	}

	return (
		<div data-mobile-web-section data-mobile-web-state={state.phase}>
			<SettingsSection>
				<SettingsSwitchRow
					checked={state.enabled}
					tipOnly
					disabled={toggling}
					footer={<MobileWebPhasePanel state={state} />}
					id="settings-mobile-web-toggle"
					label={t("mobileWeb.toggle")}
					onCheckedChange={enabled => {
						setToggling(true);
						void mobileWebCommand(
							{ action: enabled ? "enable" : "disable" },
							t("mobileWeb.toggleFailed"),
						).finally(() => setToggling(false));
					}}
				/>
				{state.enabled && !sharing && <ConfirmNewDevicesRow state={state} />}
			</SettingsSection>
			{state.enabled && state.phase === "ready" && state.url && <MobileWebConnect state={state} url={state.url} />}
			{(state.enabled || (devices?.length ?? 0) > 0) && <MobileWebDevices devices={devices ?? []} />}
			{/* Allowed accounts and blocked devices are one list for phones and computers: while sharing is on they show in
			    its section (RemoteSection), once on the page. */}
			{!sharing && (blocked?.length ?? 0) > 0 && <MobileWebBlocked blocked={blocked ?? []} />}
			{!sharing && state.enabled && <MobileWebAllowedUsers state={state} />}
		</div>
	);
}
