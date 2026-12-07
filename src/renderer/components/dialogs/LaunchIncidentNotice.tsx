/** Offers to report a prior-launch freeze or crash loop once via a toast. */

import { useEffect, useRef } from "react";
import { LAUNCH_INCIDENT_PREF, parseLaunchIncident } from "../../../shared/launch-incident";
import { useT } from "../../lib/i18n";
import { useMachineSetupStore } from "../../stores/machine-setup";
import { toast } from "../../stores/toast";
import { useUiStore } from "../../stores/ui";
import { webRuntime } from "../../web/runtime";
import { useFirstRunActive } from "../onboarding/FirstRunSlot";

const NOTICE_MS = 30_000;

export function LaunchIncidentNotice() {
	const t = useT();
	const firstRunActive = useFirstRunActive();
	const takeover = useMachineSetupStore(state => state.takeover);
	const decided = useRef(false);

	useEffect(() => {
		if (firstRunActive || takeover || decided.current || webRuntime() !== null) return;
		decided.current = true;
		void (async () => {
			const incident = parseLaunchIncident(await window.omp.prefs.get(LAUNCH_INCIDENT_PREF));
			if (!incident) return;
			await window.omp.prefs.set(LAUNCH_INCIDENT_PREF, null);
			const title = t(incident.kind === "hang" ? "launchIncident.hangTitle" : "launchIncident.unstableTitle");
			toast({
				variant: "info",
				message: t(incident.kind === "hang" ? "launchIncident.hang" : "launchIncident.unstable"),
				durationMs: NOTICE_MS,
				action: {
					label: t("launchIncident.report"),
					run: () => useUiStore.getState().openFeedback({ title, error: incident.detail }),
				},
			});
		})().catch(() => {});
	}, [firstRunActive, takeover, t]);

	return null;
}
