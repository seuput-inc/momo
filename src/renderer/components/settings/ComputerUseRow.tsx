/**
 * Settings › Agent behavior › Computer use engine: how agents see and operate apps on this computer (pref
 * `computerUse`, src/shared/computer-use.ts). agent-desktop is the default; Momo installs and updates it through
 * machine setup (item `agent-desktop`), so the note under the row follows that item. A session started without the
 * executable runs on the built-in computer use and says so in its transcript; the pick applies from a session's next
 * start, so nothing is pushed to the open ones.
 */

import { useEffect } from "react";
import {
	COMPUTER_USE_PREF,
	type ComputerUseEngine,
	isComputerUseEngine,
	parseComputerUseEngine,
} from "../../../shared/computer-use";
import { useT } from "../../lib/i18n";
import { useMachineSetupStore } from "../../stores/machine-setup";
import { SettingsSelectRow } from "./SettingsLayout";
import { usePreference } from "./shared";

export function ComputerUseRow() {
	const t = useT();
	const [pref, setPref] = usePreference<ComputerUseEngine, null>(COMPUTER_USE_PREF, {
		initial: null,
		parse: parseComputerUseEngine,
		fallback: parseComputerUseEngine(undefined),
		loadErrorTitle: t("settings.gui.computerUseLoadFailed"),
	});
	const item = useMachineSetupStore(state => state.state?.items.find(entry => entry.id === "agent-desktop"));

	useEffect(() => {
		useMachineSetupStore.getState().ensureLoaded();
	}, []);

	// Not shown before detection has answered: "not installed" would flash on a computer that has it.
	const presence = item?.presence;
	const installed = presence?.kind === "present";
	let note: string | null = null;
	if (pref === "agent-desktop" && presence) {
		if (!installed) note = t("settings.gui.computerUseMissing");
		else if (presence.version) note = t("settings.gui.computerUseVersion", { version: presence.version });
		else note = t("settings.gui.computerUseInstalled");
	}

	return (
		<SettingsSelectRow
			disabled={pref === null}
			id="setting-gui-computerUse"
			label={t("settings.gui.computerUse")}
			onValueChange={next => {
				if (isComputerUseEngine(next)) setPref(next);
			}}
			options={[
				{ value: "agent-desktop", label: t("settings.gui.computerUse.agentDesktop") },
				{ value: "builtin", label: t("settings.gui.computerUse.builtin") },
			]}
			status={note ? <span data-computer-use-installed={installed}>{note}</span> : undefined}
			value={pref ?? "agent-desktop"}
		/>
	);
}
