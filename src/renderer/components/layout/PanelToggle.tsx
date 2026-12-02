/**
 * The side panel's toggle in the title bars (the desktop window's and a web session's): while the panel is closed
 * beside a bot chat it carries the count of that bot's items waiting on the owner's answer (Orca's
 * `RightSidebarToggle` needs-you badge), so a question the bot put on an item is seen without opening the panel.
 */
import { PanelRight } from "lucide-react";
import { useInspectorNeedsYou } from "../../hooks/use-chat-inspector";
import { useT } from "../../lib/i18n";
import { actionKbd } from "../../lib/keymap";
import { useUiStore } from "../../stores/ui";
import { Badge, IconButton, type IconButtonSize } from "../common";

export function PanelToggle({
	pressed,
	size,
	tooltipSide,
}: {
	/** Drawn pressed while the panel shows (a web session's bar keeps its toggle with the panel open). */
	pressed?: boolean;
	size?: IconButtonSize;
	tooltipSide?: "top" | "bottom";
}) {
	const t = useT();
	const visible = useUiStore(s => s.panelVisible);
	const keys = useUiStore(s => s.keymapOverrides);
	const needs = useInspectorNeedsYou();
	const shown = visible ? 0 : needs;
	return (
		<span className="no-drag relative inline-flex shrink-0" data-panel-toggle="">
			<IconButton
				data-tour="panel"
				icon={<PanelRight />}
				label={shown ? t("titlebar.sidePanelNeedsYou", { count: shown }) : t("titlebar.sidePanel")}
				onClick={() => useUiStore.getState().togglePanel()}
				pressed={pressed}
				shortcut={actionKbd("panel.toggle", keys)}
				size={size}
				tooltipSide={tooltipSide}
			/>
			{shown > 0 && (
				<Badge
					aria-hidden
					className="omp-panel-toggle-badge"
					data-panel-needs-you={shown}
					size="xs"
					variant="attention"
				>
					{shown}
				</Badge>
			)}
		</span>
	);
}
