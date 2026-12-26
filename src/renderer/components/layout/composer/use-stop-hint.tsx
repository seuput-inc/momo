/**
 * Stop behind the composer's one action button (`send-slot.ts`): while something runs and the button is not Stop, a
 * right click, or a long press on touch (`lib/long-press-menu.ts`), opens a one-item menu whose Stop keeps the draft,
 * and a small ■ on the button says so. A session's composer and a bot group's box share it.
 */
import { Square } from "lucide-react";
import { type MouseEvent, type ReactNode, useId, useState } from "react";
import { useT } from "../../../lib/i18n";
import { anchorFromEvent, ContextMenu, type ContextMenuAnchor } from "../../common";

export function useStopHint({
	offered,
	touch,
	label,
	menuLabel,
	hint,
	onStop,
}: {
	/** `SendSlot.stopHint`. */
	offered: boolean;
	touch: boolean;
	/** What the menu's one item is called. */
	label: string;
	menuLabel: string;
	/** What the button is described by: how to reach Stop. */
	hint: string;
	onStop: () => void;
}): {
	/** For the button itself. */
	props: { "aria-describedby"?: string; onContextMenu?: (event: MouseEvent<HTMLElement>) => void };
	/** The button's glyph with the ■ on it. */
	mark: (glyph: ReactNode) => ReactNode;
	/** The description and the open menu, beside the button. */
	extras: ReactNode;
} {
	const t = useT();
	const id = useId();
	/** The menu at the pointer (a bottom sheet on touch). */
	const [menu, setMenu] = useState<ContextMenuAnchor | null>(null);
	// The menu belongs to this turn: once Stop is not offered (the turn ended, the draft emptied) it is gone for good,
	// never reopening on the next turn's draft.
	if (menu && !offered) setMenu(null);
	return {
		props: offered ? { "aria-describedby": id, onContextMenu: event => setMenu(anchorFromEvent(event)) } : {},
		mark: glyph =>
			offered ? (
				<>
					{glyph}
					<span aria-hidden className="omp-send-stop-hint" data-send-stop-hint />
				</>
			) : (
				glyph
			),
		extras: (
			<>
				{offered && (
					<span className="sr-only" id={id}>
						{hint}
					</span>
				)}
				{menu && (
					<ContextMenu
						align="end"
						ariaLabel={menuLabel}
						items={[
							{
								id: "stop",
								label,
								description: t("input.stopKeepsDraft"),
								icon: Square,
								onSelect: () => {
									setMenu(null);
									onStop();
								},
							},
						]}
						keepFocus={touch}
						onClose={() => setMenu(null)}
						side="above"
						above={menu.y}
						x={menu.x}
						y={menu.y}
					/>
				)}
			</>
		),
	};
}
