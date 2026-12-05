import { LayoutDashboard, Rocket } from "lucide-react";
import { useT } from "../../lib/i18n";
import { useRuntimeTabId } from "../../stores/session-runtime-context";
import { useUiStore } from "../../stores/ui";
import { IconButton } from "../common";
import { AutopilotControls } from "./AutopilotControls";
import { useAutopilotStateText } from "./use-autopilot-state-text";

/**
 * What the dock shows for a Goal that is an Autopilot run, in place of the plain Goal strip (whose pause, edit and
 * drop would fight the coordinator): the run's state, the way to the run on the work board, and the two stops.
 */
export function AutopilotDockRow() {
	const tabId = useRuntimeTabId();
	const t = useT();
	const text = useAutopilotStateText();
	return (
		<div
			className="flex min-w-0 items-center gap-2 rounded-(--sc-radius-lg) border border-(--sc-line) bg-(--sc-surface-popover) py-1.5 pr-1.5 pl-3"
			data-autopilot-dock
		>
			<Rocket aria-hidden="true" className="size-(--sc-icon-md) shrink-0 text-(--sc-text-muted)" />
			<span className="sr-only">{t("autopilot.name")}</span>
			<span className="min-w-0 flex-1 truncate text-sc-sm text-(--sc-text-muted)">{text}</span>
			<IconButton
				icon={<LayoutDashboard />}
				label={t("autopilot.chip.open")}
				onClick={() => useUiStore.getState().revealWorkBoard(tabId)}
				size="sm"
			/>
			<AutopilotControls compact />
		</div>
	);
}
