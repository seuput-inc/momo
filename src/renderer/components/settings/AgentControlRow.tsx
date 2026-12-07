import {
	AGENT_CONTROL_APPROVE_PREF,
	AGENT_CONTROL_FULL_PREF,
	AGENT_CONTROL_MANAGE_PREF,
	AGENT_CONTROL_PREF,
} from "../../../shared/agent-control";
import { useT } from "../../lib/i18n";
import { SettingsSwitchRow } from "./SettingsLayout";
import { useAsyncRead, useMainPreference } from "./shared";

const SEARCH =
	"momo agent control tools sessions approve approval manage close delete full 조작 도구 세션 승인 닫기 삭제 모든 권한";

export function AgentControlRow({ query = "" }: { query?: string }) {
	const t = useT();
	const [full, setFull] = useMainPreference(AGENT_CONTROL_FULL_PREF, true);
	const [on, setOn] = useMainPreference(AGENT_CONTROL_PREF, true);
	const [approve, setApprove] = useMainPreference(AGENT_CONTROL_APPROVE_PREF, true);
	const [manage, setManage] = useMainPreference(AGENT_CONTROL_MANAGE_PREF, true);
	const socketFailure = useAsyncRead(() => window.omp.controlSocket.failure()) ?? null;
	const label = t("settings.gui.agentControl");
	if (query && !`${label} ${SEARCH}`.toLowerCase().includes(query.toLowerCase())) return null;
	const covered = on && full;
	const hint = (key: string) => <p className="mt-1 text-sc-md text-(--sc-text-muted)">{t(key)}</p>;
	const needsOn = hint("settings.gui.agentControlNeedsOn");
	const gateFooter = covered ? hint("settings.gui.agentControlCovered") : on ? undefined : needsOn;
	return (
		<>
			<SettingsSwitchRow
				checked={full}
				description={t("settings.gui.agentControlFullDesc")}
				disabled={!on}
				footer={on ? undefined : needsOn}
				id="setting-gui-agentControlFull"
				label={t("settings.gui.agentControlFull")}
				onCheckedChange={setFull}
			/>
			<SettingsSwitchRow
				checked={on}
				footer={
					socketFailure ? (
						<p className="mt-1 text-sc-md text-(--sc-warning)" data-control-socket-failure>
							{t("settings.gui.controlSocketFailed", { reason: socketFailure })}
						</p>
					) : undefined
				}
				id="setting-gui-agentControl"
				label={label}
				onCheckedChange={setOn}
			/>
			{(
				[
					["Approve", approve, setApprove],
					["Manage", manage, setManage],
				] as const
			).map(([suffix, value, onChange]) => (
				<SettingsSwitchRow
					checked={covered || value}
					description={t(`settings.gui.agentControl${suffix}Desc`)}
					disabled={!on || covered}
					footer={gateFooter}
					id={`setting-gui-agentControl${suffix}`}
					key={suffix}
					label={t(`settings.gui.agentControl${suffix}`)}
					onCheckedChange={onChange}
				/>
			))}
		</>
	);
}
