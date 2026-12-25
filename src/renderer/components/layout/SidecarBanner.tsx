/**
 * Per-session sidecar status banner. Shows when the agent process is not usable:
 * failed, exited, crash-looping through its restart attempts, "ready" but
 * failing health checks, or still starting past the slow bound (a wait with
 * the agent's stderr tail, never a failure). Restart attempts, a held session and a
 * slow start are amber; the rest is an error. Each offers Restart.
 */

import { RefreshCw } from "lucide-react";
import { useEffect } from "react";
import { useT } from "../../lib/i18n";
import { useAccountsStore } from "../../stores/accounts";
import { useHostView } from "../../stores/remote";
import { useSessionStore } from "../../stores/session";
import { useRuntimeTabId } from "../../stores/session-runtime-context";
import { useTabsStore } from "../../stores/tabs";
import { toastError } from "../../stores/toast";
import { useUiStore } from "../../stores/ui";
import { Banner, Button } from "../common";

export function SidecarBanner() {
	const t = useT();
	const tabId = useRuntimeTabId();
	const status = useSessionStore(s => s.status);
	const cwd = useSessionStore(s => s.cwd);
	const sidecarError = useSessionStore(s => s.sidecarError);
	const sidecarRestart = useSessionStore(s => s.sidecarRestart);
	// Another agent still holds the session. The tab opens it by itself when released.
	const held = useSessionStore(s => s.sidecarHeld);
	// While the agent is still starting, `sidecarError` is what it printed on stderr so far.
	const slow = useSessionStore(s => s.sidecarSlow);
	const sidecarDismissed = useSessionStore(s => s.sidecarDismissed);
	const clearSidecarError = useSessionStore(s => s.clearSidecarError);
	const dismissSidecarBanner = useSessionStore(s => s.dismissSidecarBanner);
	const device = useTabsStore(s => s.tabs.find(tab => tab.id === tabId)?.device);
	const host = useHostView(device);

	// The tab list says so too (`needsAccount` on its entry): a status push can reach this pane's runtime before the
	// account reason does (a placeholder tab replaced on first load), and an accountless tab is never a failed start.
	const tabNeedsAccount = useTabsStore(
		s => s.tabs.find(tab => tab.id === (tabId ?? s.activeTabId))?.needsAccount === true,
	);
	const needsAccount = useSessionStore(s => s.sidecarNeedsAccount) || tabNeedsAccount;
	const hasAccount = useAccountsStore(state => state.accounts.some(account => account.enabled));
	const local = device === undefined;
	const restarting = status === "restarting";
	// Show banner when the sidecar is down, respawning itself, or a health check
	// failed on a nominally "ready" process.
	const show = needsAccount || restarting || status === "error" || status === "exited" || sidecarError !== null;
	// Once an account exists, a tab opened before it takes what its picker shows checked (lib/bind-waiting-tab.ts).
	const bindTabId = useTabsStore(s => tabId ?? s.activeTabId);
	useEffect(() => {
		if (!needsAccount || !hasAccount || !local || !bindTabId) return;
		void import("../../lib/bind-waiting-tab")
			.then(({ bindWaitingTab }) => bindWaitingTab(bindTabId))
			.catch(() => undefined);
	}, [needsAccount, hasAccount, local, bindTabId]);

	// A remote tab whose link is down is reconnecting, not broken: its pane's
	// RemoteTabBanner says so, and a restart here could not reach the host.
	if (!local && host?.state !== "online") return null;
	if (!show || sidecarDismissed) return null;

	if (needsAccount) {
		return (
			<Banner
				live
				variant="neutral"
				className="rounded-none border-x-0 border-t-0 border-(--sc-line) bg-(--sc-surface-sidebar) px-3"
				title={t(hasAccount && local ? "sidecar.chooseAccount" : "sidecar.noAccount")}
				actions={
					<Button
						size="sm"
						variant="secondary"
						onClick={() => {
							const ui = useUiStore.getState();
							if (local && hasAccount) ui.openModelPicker();
							else if (local) ui.openAccounts();
							else
								void import("../../lib/settings-device")
									.then(({ openSettingsOf }) => openSettingsOf(device, "accounts"))
									.catch((error: unknown) => toastError({ title: t("tabs.switchFailed"), error }));
						}}
					>
						{t(local && hasAccount ? "input.chooseModel" : "sidecar.accountSettings")}
					</Button>
				}
			>
				{!local ? t("sidecar.hostAccount") : !hasAccount && t("sidecar.addAccount")}
			</Banner>
		);
	}

	const progress =
		sidecarRestart === null
			? null
			: restarting
				? t("sidecar.attempt", { attempt: sidecarRestart.attempt, maxAttempts: sidecarRestart.maxAttempts })
				: status === "error"
					? t("sidecar.exhausted", { maxAttempts: sidecarRestart.maxAttempts })
					: null;
	const reason = slow
		? t("sidecar.slow")
		: sidecarError?.trim() ||
			(status === "error"
				? t("sidecar.failedStart")
				: status === "exited"
					? t("sidecar.exited")
					: restarting
						? t("sidecar.restartingTitle")
						: t("sidecar.notResponding"));

	return (
		<Banner
			live
			variant={restarting || held || slow ? "warning" : "danger"}
			className="rounded-none border-x-0 border-t-0 border-(--sc-line) bg-(--sc-surface-sidebar) px-3"
			title={
				held
					? t("sidecar.heldTitle")
					: slow
						? t("sidecar.slowTitle")
						: restarting
							? t("sidecar.restartingTitle")
							: t("sidecar.title")
			}
			onDismiss={dismissSidecarBanner}
			actions={
				<Button
					icon={<RefreshCw />}
					onClick={() => {
						clearSidecarError();
						void window.omp.sidecar
							.restart(tabId ? { tabId } : undefined)
							.catch((error: unknown) => toastError({ title: t("settings.connection.restartFailed"), error }));
					}}
					size="sm"
					variant="secondary"
				>
					{t("sidecar.restart")}
				</Button>
			}
		>
			<p className="max-h-24 overflow-auto text-sc-sm whitespace-pre-wrap break-words" title={reason}>
				{progress ? `${progress} — ${reason}` : reason}
			</p>
			{slow && sidecarError ? (
				<pre className="mt-1 max-h-24 overflow-auto whitespace-pre-wrap break-words font-mono text-sc-xs text-(--sc-text-muted)">
					{sidecarError}
				</pre>
			) : null}
			{cwd && <p className="mt-0.5 text-sc-xs break-all text-(--sc-text-muted)">{t("sidecar.project", { cwd })}</p>}
		</Banner>
	);
}
