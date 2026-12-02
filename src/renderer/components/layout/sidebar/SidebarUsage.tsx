/**
 * The sidebar footer's usage block on a phone or tablet page: the same usage panel a desktop window opens from its
 * status bar (`components/usage/UsagePanel.tsx`, the core's overview of every registered account), under a header
 * that folds it (remembered, `stores/sidebar-folds.ts`). A desktop window has no footer usage pin: its usage lives in
 * the status bar (the owner's decision, 25 Nov 2026).
 */
import type { KeyboardEvent, MouseEvent } from "react";
import { FOOTER_PINS, type FooterPin } from "../../../../shared/sidebar-prefs";
import { useShellMode } from "../../../hooks/use-shell-mode";
import { useUsageOverviewFeed } from "../../../hooks/use-usage-overview";
import { useT } from "../../../lib/i18n";
import { useSidebarFolds } from "../../../stores/sidebar-folds";
import { DisclosureButton } from "../../common";
import { UsagePanel } from "../../usage/UsagePanel";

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
	const t = useT();
	const collapsed = useSidebarFolds(s => s.usageCollapsed);
	useUsageOverviewFeed();
	return (
		<div
			className="omp-sidebar-usage"
			data-collapsed={collapsed || undefined}
			data-rail-pin="usage"
			onContextMenu={onContextMenu}
			onKeyDown={onKeyDown}
		>
			<DisclosureButton
				chevron="end"
				chevronClassName="size-(--sc-icon-sm)"
				className="h-6 min-w-0 shrink-0 gap-1 rounded-(--sc-radius-md) px-2 text-sc-xs font-medium text-(--sc-text-muted) hover:text-(--sc-text)"
				data-sidebar-usage-toggle
				onToggle={() => useSidebarFolds.getState().setUsageCollapsed(!collapsed)}
				open={!collapsed}
			>
				<span className="min-w-0 flex-1 truncate text-left">{t("sidebar.pin.usage")}</span>
			</DisclosureButton>
			{!collapsed && (
				<div className="omp-sidebar-usage-groups" data-sidebar-usage-scroll>
					<UsagePanel variant="sidebar" />
				</div>
			)}
		</div>
	);
}
