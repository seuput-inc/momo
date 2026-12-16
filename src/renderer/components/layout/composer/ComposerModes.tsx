/** Session modes open only on an explicit request from the palette, app menu, goal dock or work board. */

import { Suspense } from "react";
import { lazyChunk } from "../../../lib/chunk-load";
import { useT } from "../../../lib/i18n";
import { isLiveAutopilot, useAutopilotStore } from "../../../stores/autopilot";
import { useSessionStore } from "../../../stores/session";
import { useRuntimeTabId } from "../../../stores/session-runtime-context";
import { useTabsStore } from "../../../stores/tabs";
import { type ModesTab, useUiStore } from "../../../stores/ui";
import { Modal, Tabs } from "../../common";

const GoalModeConfig = lazyChunk(() =>
	import("../../modes/ModeConfig").then(module => ({ default: module.GoalModeConfig })),
);
const AutopilotModeConfig = lazyChunk(() =>
	import("../../modes/AutopilotConfig").then(module => ({ default: module.AutopilotModeConfig })),
);

export function ComposerModes() {
	const t = useT();
	const tabId = useRuntimeTabId();
	const focused = useTabsStore(s => tabId === null || tabId === s.activeTabId);
	const open = useUiStore(s => s.modesOpen) && focused;
	const close = useUiStore(s => s.closeModes);
	return (
		<Modal open={open} onClose={close} title={t("input.modes.title")} size="sm">
			<ModeForms />
		</Modal>
	);
}

function ModeForms() {
	const t = useT();
	const selected = useUiStore(s => s.modesTab);
	const select = useUiStore(s => s.openModes);
	const close = useUiStore(s => s.closeModes);
	// Autopilot owns its underlying goal. Follow the live session until a tab is explicitly chosen.
	const autopilot = useAutopilotStore(isLiveAutopilot);
	const goal = useSessionStore(s => s.goalState?.status === "active" || s.goalState?.status === "paused" || !!s.goal);
	const active = autopilot ? "autopilot" : goal ? "goal" : null;
	const tab = selected ?? active;
	return (
		<div className="flex flex-col gap-2 break-keep" data-composer-modes-section>
			<Tabs
				activeId={tab ?? ""}
				ariaLabel={t("input.modes.formsLabel")}
				className="w-full *:flex-1 *:justify-center"
				compact
				onChange={id => select(id as ModesTab)}
				tabs={(["goal", "autopilot"] as const).map(mode => ({
					id: mode,
					label: t(`input.modes.tab.${mode}`),
					attrs: mode === tab ? { "data-dialog-autofocus": true } : undefined,
					badge: mode === active ? t("modesPanel.on") : undefined,
				}))}
			/>
			<Suspense fallback={null}>
				{tab === "goal" && <GoalModeConfig />}
				{tab === "autopilot" && <AutopilotModeConfig onStarted={close} />}
			</Suspense>
		</div>
	);
}
