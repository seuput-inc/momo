/**
 * Settings › Tools & extensions: the Momo control tools (`shared/agent-control.ts`), host tools that let a
 * session's agent see and steer the other sessions: open them, message them, read their transcripts, answer their
 * questions, stop them, show them and notify the user. The first row is full control (default on, unset counts as
 * on): no confirmation card at all, the agent may approve for other sessions and change these switches. Then the
 * main switch (on unless stored `false`; main watches the pref itself and (un)registers the tools on this
 * computer's sessions) and two human gates that full control covers while it is on:
 *  - approve (default off): an agent may approve another session's tool approval (otherwise only the user does;
 *    an agent approving would bypass the user's own approval policy);
 *  - manage (default on, like the main switch an unset pref is on): an agent may stop or close sessions it did not
 *    open, merge, schedule and start Autopilot without a confirmation card; deleting a saved session it did not open
 *    still asks.
 */

import { AppWindow, ShieldCheck, ShieldOff, ShieldQuestion } from "lucide-react";
import { useEffect, useState } from "react";
import {
	AGENT_CONTROL_APPROVE_PREF,
	AGENT_CONTROL_FULL_PREF,
	AGENT_CONTROL_MANAGE_PREF,
	AGENT_CONTROL_PREF,
} from "../../../shared/agent-control";
import { useT } from "../../lib/i18n";
import { useMainPreference } from "./GeneralSection";
import { SettingsSwitchRow } from "./SettingsLayout";

const SEARCH =
	"momo agent control tools sessions approve approval manage close delete full 조작 도구 세션 승인 닫기 삭제 모든 권한";

export function AgentControlRow({ query = "" }: { query?: string }) {
	const t = useT();
	const [full, setFull] = useMainPreference(AGENT_CONTROL_FULL_PREF, true);
	const [on, setOn] = useMainPreference(AGENT_CONTROL_PREF, true);
	const [approve, setApprove] = useMainPreference(AGENT_CONTROL_APPROVE_PREF, true);
	const [manage, setManage] = useMainPreference(AGENT_CONTROL_MANAGE_PREF, true);
	const label = t("settings.gui.agentControl");
	// The control socket the `momo` command reaches: a failed start says why under the switch (it is no modal).
	const [socketFailure, setSocketFailure] = useState<string | null>(null);
	useEffect(() => {
		let live = true;
		window.omp.controlSocket.failure().then(
			reason => live && setSocketFailure(reason),
			() => undefined,
		);
		return () => {
			live = false;
		};
	}, []);
	if (query && !`${label} ${SEARCH}`.toLowerCase().includes(query.toLowerCase())) return null;
	const covered = on && full;
	// A switch that is off-limits says why next to it: a pale track alone reads as half-on.
	const hint = (text: string) => <p className="mt-1 text-sc-xs text-(--sc-text-muted)">{text}</p>;
	const needsOn = hint(t("settings.gui.agentControlNeedsOn"));
	return (
		<>
			<SettingsSwitchRow
				checked={full}
				description={t("settings.gui.agentControlFullDesc")}
				disabled={!on}
				footer={on ? undefined : needsOn}
				icon={<ShieldOff />}
				id="setting-gui-agentControlFull"
				label={t("settings.gui.agentControlFull")}
				onCheckedChange={setFull}
			/>
			<SettingsSwitchRow
				checked={on}
				description={t("settings.gui.agentControlDesc")}
				footer={
					socketFailure ? (
						<p className="mt-1 text-sc-xs text-(--sc-warning)" data-control-socket-failure>
							{t("settings.gui.controlSocketFailed", { reason: socketFailure })}
						</p>
					) : undefined
				}
				icon={<AppWindow />}
				id="setting-gui-agentControl"
				label={label}
				onCheckedChange={setOn}
			/>
			<SettingsSwitchRow
				checked={covered || approve}
				description={t("settings.gui.agentControlApproveDesc")}
				disabled={!on || covered}
				footer={covered ? hint(t("settings.gui.agentControlCovered")) : on ? undefined : needsOn}
				icon={<ShieldCheck />}
				id="setting-gui-agentControlApprove"
				label={t("settings.gui.agentControlApprove")}
				onCheckedChange={setApprove}
			/>
			<SettingsSwitchRow
				checked={covered || manage}
				description={t("settings.gui.agentControlManageDesc")}
				disabled={!on || covered}
				footer={covered ? hint(t("settings.gui.agentControlCovered")) : on ? undefined : needsOn}
				icon={<ShieldQuestion />}
				id="setting-gui-agentControlManage"
				label={t("settings.gui.agentControlManage")}
				onCheckedChange={setManage}
			/>
		</>
	);
}
