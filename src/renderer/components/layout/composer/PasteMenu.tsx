/**
 * The large-paste choice above the composer box (use-composer-paste.ts): the paste's size and a head/tail preview,
 * then how it goes in — inline marker, wrapped attachment block, saved file — or cancel. The field keeps the caret:
 * ←/→ (or ↑/↓, Tab) walk the four actions and Enter takes the one marked; a click elsewhere keeps the paste inline.
 */

import type { RefObject } from "react";
import { cx } from "../../../lib/format";
import { useT } from "../../../lib/i18n";
import { Button, useHeldOverlay } from "../../common";
import type { PendingPaste } from "./use-composer-paste";
import { useMenuRoom } from "./use-menu-room";

export function PasteMenu({
	paste: live,
	menuRef,
	active,
	onInline,
	onWrap,
	onSaveFile,
	onCancel,
}: {
	paste: PendingPaste | null;
	menuRef: RefObject<HTMLDivElement | null>;
	/** The action the keyboard is on: 0 inline, 1 wrapped, 2 file, 3 cancel. */
	active: number;
	onInline: () => void;
	onWrap: () => void;
	onSaveFile: () => void;
	onCancel: () => void;
}) {
	const t = useT();
	// The choice leaves with its last content: `pending` is `null` the moment a way is taken.
	const { shown: paste, closing } = useHeldOverlay(live, "instant");
	useMenuRoom(menuRef, paste !== null);
	if (!paste) return null;
	const title = t("input.paste.title", { lines: paste.lineCount, chars: paste.content.length });
	const lines = paste.content.split("\n");
	const preview =
		lines.length <= 6
			? paste.content
			: `${lines.slice(0, 3).join("\n")}\n${t("input.paste.moreLines", { count: lines.length - 5 })}\n${lines.slice(-2).join("\n")}`;
	const mark = (index: number) => ({
		"data-active": index === active || undefined,
		className: index === active ? "ring-2 ring-(--sc-accent)" : undefined,
	});
	return (
		<div
			ref={menuRef}
			role={closing ? "presentation" : "dialog"}
			aria-label={title}
			inert={closing}
			className={cx(
				"omp-composer-menu absolute right-0 bottom-full left-0 z-(--sc-z-popover) mb-2 overflow-y-auto rounded-(--sc-radius-lg) border border-(--sc-line) bg-(--sc-surface-popover) p-3 shadow-(--sc-shadow-md) [--sc-pop-origin:bottom_center]",
				closing ? "omp-pop-out" : "omp-pop-in",
			)}
		>
			<div className="flex items-baseline justify-between gap-3">
				<span className="text-sc-md font-medium text-(--sc-text)">{title}</span>
				<span className="shrink-0 text-sc-sm text-(--sc-text-muted)">{t("input.paste.hint")}</span>
			</div>
			<pre className="mt-2 max-h-32 overflow-hidden rounded-(--sc-radius-md) border border-(--sc-line) bg-(--sc-surface-sidebar) px-2.5 py-2 font-mono text-sc-sm break-all whitespace-pre-wrap text-(--sc-text-secondary)">
				{preview}
			</pre>
			<div className="mt-3 flex flex-wrap gap-2">
				<Button {...mark(0)} onClick={onInline} size="sm" variant="primary">
					{t("input.paste.inline")}
				</Button>
				<Button {...mark(1)} onClick={onWrap} size="sm">
					{t("input.paste.wrap")}
				</Button>
				<Button {...mark(2)} onClick={onSaveFile} size="sm">
					{t("input.paste.saveFile")}
				</Button>
				<Button {...mark(3)} onClick={onCancel} size="sm" variant="ghost">
					{t("input.paste.cancel")}
				</Button>
			</div>
		</div>
	);
}
