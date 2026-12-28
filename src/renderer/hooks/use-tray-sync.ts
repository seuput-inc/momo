/**
 * Keeps the system tray in sync: derives a TrayState snapshot (run status,
 * project name, UI language) from the focused session's summary and pushes it
 * to the main process on every change. Main updates the hover text and rebuilds
 * the menu only when something a user can read changed.
 */

import { useEffect } from "react";
import type { TrayState } from "../../shared/ipc-types";
import type { Attention } from "../lib/attention";
import { useBotFolderName } from "../lib/bot-folder-name";
import { basename } from "../lib/format";
import { useLang } from "../lib/i18n";
import type { SessionRun } from "../lib/session-run";
import { useFocusedTabDevice } from "../stores/remote";
import { useSessionStore } from "../stores/session";
import { useSessionAttention } from "./use-session-attention";
import { useFocusedRun } from "./use-tab-run";

/**
 * What the tray says of the focused session, by its sidebar row's rule (`sessionRun`): a failed omp, else what it
 * needs from the person, else its work. A session another omp still holds is a wait that ends by itself, not an error.
 */
export function trayStatusOf(
	run: Pick<SessionRun, "failed" | "running">,
	attention: Attention | null,
): TrayState["status"] {
	if (run.failed) return "error";
	return attention?.kind ?? (run.running ? "streaming" : "idle");
}

export function useTraySync(): void {
	const { lang } = useLang();
	const cwd = useSessionStore(s => s.cwd);
	const nameOfBot = useBotFolderName();
	const device = useFocusedTabDevice();
	const projectName = cwd ? (nameOfBot(cwd, device) ?? (basename(cwd) || cwd)) : "Momo";
	const { failed, running } = useFocusedRun().run;
	const attention = useSessionAttention();

	useEffect(() => {
		window.omp.tray.pushState({
			status: trayStatusOf({ failed, running }, attention),
			language: lang,
			projectName,
		});
	}, [lang, projectName, failed, running, attention]);
}
