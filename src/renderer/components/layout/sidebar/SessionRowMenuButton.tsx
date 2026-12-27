import { MoreHorizontal } from "lucide-react";
import { useT } from "../../../lib/i18n";
import { type ContextMenuAnchor, IconButton } from "../../common";

/** Context-menu position under the focused row or its menu button. */
export const anchorBelow = (element: HTMLElement): ContextMenuAnchor => {
	const rect = element.getBoundingClientRect();
	return {
		x: Number.isFinite(rect.left) ? rect.left : 8,
		y: (Number.isFinite(rect.bottom) ? rect.bottom : 40) + 4,
	};
};

export function SessionRowMenuButton({ onOpen }: { onOpen: (anchor: ContextMenuAnchor) => void }) {
	const t = useT();
	return (
		<IconButton
			data-sidebar-row-menu
			icon={<MoreHorizontal />}
			label={t("sidebar.sessionMenu")}
			onClick={event => onOpen(anchorBelow(event.currentTarget))}
			size="sm"
			tabIndex={-1}
		/>
	);
}
