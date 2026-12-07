import { useT } from "../../lib/i18n";
import { useUiStore } from "../../stores/ui";
import { Button } from "../common";
import { effectiveAdvisorModel } from "./model-setup/model-setup-logic";
import { SchemaField } from "./SchemaField";
import { SettingsRow } from "./SettingsLayout";
import { useSettingsData } from "./settings-data";
import { useSettingsNavigate } from "./settings-navigation";
import { useModelRoles } from "./shared";

/** Advisor configuration has one editor: Models › roles. This row only summarizes it. */
function AdvisorModelRow({ active, sidecarReady }: { active: boolean | undefined; sidecarReady: boolean }) {
	const t = useT();
	const navigate = useSettingsNavigate();
	const { roles } = useModelRoles(sidecarReady);
	const effective = effectiveAdvisorModel(roles);
	return (
		<SettingsRow
			control={
				<Button onClick={() => navigate("models:roles", "settings-models-roles")} size="sm" variant="secondary">
					{t("settings.features.configureRoles")}
				</Button>
			}
			id="setting-advisor-model"
			label={t("settings.features.advisorModel")}
			status={active === false ? t("settings.features.advisorIdle") : undefined}
		>
			<span className="font-mono text-sc-sm text-(--sc-text-muted)">
				{effective?.model ?? t("settings.features.advisorModelUnset")}
			</span>
		</SettingsRow>
	);
}

/** The goal, rule and advisor switches; starting goal mode / autopilot or opening Agents lives in the composer and palette. */
export function AgentModes() {
	const t = useT();
	const { values, advisorActive, loadState, sidecarReady } = useSettingsData();
	return (
		<>
			<SchemaField path="goal.enabled" />
			<SchemaField path="ttsr.enabled" />
			<SchemaField
				action={
					<Button onClick={() => useUiStore.getState().openModelSetup()} size="sm" variant="ghost">
						{t("modelSetup.open")}
					</Button>
				}
				path="advisor.enabled"
			/>
			{sidecarReady && loadState === "ready" && values["advisor.enabled"] === true && (
				<AdvisorModelRow active={advisorActive} sidecarReady={sidecarReady} />
			)}
		</>
	);
}
