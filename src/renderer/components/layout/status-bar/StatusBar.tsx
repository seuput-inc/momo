/**
 * The desktop status bar (Orca's 24 px bar under the whole window, the owner's decision of 25 Nov 2026): a desktop
 * window only (this computer's and a paired computer's view); a phone or tablet page has none. The bar itself is on the
 * first frame (its height never arrives late); its items come with their own chunk (`StatusBarSegments`).
 */
import { type ComponentType, type KeyboardEvent, type MouseEvent, useEffect, useState } from "react";
import { useShellMode } from "../../../hooks/use-shell-mode";
import { loadChunk } from "../../../lib/chunk-load";
import { useT } from "../../../lib/i18n";

import { anchorFromEvent, type ContextMenuAnchor } from "../../common";

export interface SegmentProps {
	sessionStats: boolean;
	menu: ContextMenuAnchor | null;
	closeMenu: () => void;
}
type SegmentsComponent = ComponentType<SegmentProps>;
let loaded: SegmentsComponent | null = null;

export function StatusBar({ sessionStats }: { sessionStats: boolean }) {
	const [menu, setMenu] = useState<ContextMenuAnchor | null>(null);
	const openMenu = (event: MouseEvent) => {
		event.preventDefault();
		setMenu(anchorFromEvent(event));
	};
	const onKeyDown = (event: KeyboardEvent<HTMLElement>) => {
		if (event.key !== "ContextMenu" && !(event.key === "F10" && event.shiftKey)) return;
		event.preventDefault();
		const rect = event.currentTarget.getBoundingClientRect();
		setMenu({ x: rect.left || 8, y: rect.top || 8 });
	};
	const desktop = useShellMode() === null;
	const [Segments, setSegments] = useState<SegmentsComponent | null>(() => loaded);
	useEffect(() => {
		if (!desktop || Segments) return;
		let live = true;
		loadChunk(() => import("./StatusBarSegments"))
			.then(module => {
				loaded = module.StatusBarSegments;
				if (live) setSegments(() => module.StatusBarSegments);
			})
			.catch(() => {});
		return () => {
			live = false;
		};
	}, [desktop, Segments]);
	const t = useT();
	if (!desktop) return null;
	return (
		<footer
			aria-label={t("statusBar.label")}
			className="omp-status-bar flex h-(--sc-statusbar-h) shrink-0 items-center border-t border-(--sc-line) bg-(--sc-surface-sidebar) px-3"
			data-status-bar
			tabIndex={0}
			onContextMenu={openMenu}
			onKeyDown={onKeyDown}
		>
			{Segments && <Segments sessionStats={sessionStats} menu={menu} closeMenu={() => setMenu(null)} />}
		</footer>
	);
}
