import type { KeyboardEvent, MouseEvent } from "react";
import { FOOTER_PINS, type FooterPin } from "../../../../shared/sidebar-prefs";
import { useShellMode } from "../../../hooks/use-shell-mode";
import { UsageStrip } from "../../usage/UsageStrip";

const DESKTOP_FOOTER_PINS = FOOTER_PINS.filter(pin => pin !== "usage");

/** The footer pins this page offers: a desktop window's usage block lives in its status bar (the owner's decision, 25 Nov 2026). */
export function useOfferedFooterPins(): readonly FooterPin[] {
	return useShellMode() === null ? DESKTOP_FOOTER_PINS : FOOTER_PINS;
}

export function SidebarUsage({
	onContextMenu,
	onKeyDown,
}: {
	onContextMenu?: (event: MouseEvent<HTMLElement>) => void;
	onKeyDown?: (event: KeyboardEvent<HTMLElement>) => void;
}) {
	return (
		<div className="min-w-0 shrink-0" data-rail-pin="usage" onContextMenu={onContextMenu} onKeyDown={onKeyDown}>
			<UsageStrip sidebar />
		</div>
	);
}
