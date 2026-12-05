/**
 * The composer's completion listbox (`/` commands, `@` files, `:` emoji): the rows of the open menu above the
 * field, the highlighted one `aria-selected`, the matched characters of a row marked, and under the rows the keys
 * that work and notes on rows that are not shown. The field keeps focus; a row is taken on mouse down, and the
 * pointer moves the highlight like the history search's (one highlight, never a hover beside a selection).
 */
import { Bot, Cpu, FileCode2, GitPullRequest, MessagesSquare, Smile, Sparkles, Terminal } from "lucide-react";
import { Fragment, memo, type RefObject, useEffect, useLayoutEffect, useRef, useState } from "react";
import { currentShellMode, useShellInput } from "../../../hooks/use-shell-mode";
import { cx } from "../../../lib/format";
import { useT } from "../../../lib/i18n";
import { Kbd, OptionRow, useHeldOverlay } from "../../common";
import type { CompletionGroup, CompletionItem, CompletionMenu } from "./use-completion-menu";

const SOURCE_META: Record<CompletionMenu["source"], { icon: typeof Terminal; group: CompletionGroup }> = {
	mention: { icon: FileCode2, group: "files" },
	command: { icon: Terminal, group: "commands" },
	"slash-arg": { icon: Terminal, group: "commands" },
	skill: { icon: Sparkles, group: "skills" },
	model: { icon: Cpu, group: "models" },
	"github-ref": { icon: GitPullRequest, group: "references" },
	emoji: { icon: Smile, group: "emoji" },
};

/** A group's own icon where it is not the menu's (a bot or a session among the `@` files). */
const GROUP_ICON: Partial<Record<CompletionGroup, typeof Terminal>> = { bots: Bot, sessions: MessagesSquare };

/** The label with the spans the query matched set bold in the text colour (Orca's mention highlight). */
function HighlightedLabel({ label, ranges }: { label: string; ranges: readonly [number, number][] | undefined }) {
	if (!ranges || ranges.length === 0) return <>{label}</>;
	const parts: Array<{ text: string; mark: boolean }> = [];
	let cursor = 0;
	for (const [start, end] of ranges) {
		if (start > cursor) parts.push({ text: label.slice(cursor, start), mark: false });
		if (end > start) parts.push({ text: label.slice(start, end), mark: true });
		cursor = Math.max(cursor, end);
	}
	if (cursor < label.length) parts.push({ text: label.slice(cursor), mark: false });
	return (
		<>
			{parts.map((part, index) =>
				part.mark ? (
					<mark className="bg-transparent font-semibold text-(--sc-text)" key={index}>
						{part.text}
					</mark>
				) : (
					part.text
				),
			)}
		</>
	);
}

/**
 * The room above the composer for the menu (a web shell only): from the anchor's top up to the pane's top, less a 16 px
 * margin, re-measured when the pane, the window or the visual viewport (the soft keyboard) resizes. The menu's own
 * `60vh` ceiling reached past the header when the keyboard left 190 px. `null` keeps the CSS ceiling.
 */
function useMenuRoom(menuRef: RefObject<HTMLElement | null>, present: boolean): number | null {
	const [room, setRoom] = useState<number | null>(null);
	useLayoutEffect(() => {
		const menu = menuRef.current;
		const anchor = menu?.parentElement;
		if (!present || !menu || !anchor || currentShellMode() === null) return;
		const pane = menu.closest<HTMLElement>(".omp-session-pane");
		const measure = () => {
			const floor = pane?.getBoundingClientRect().top ?? 0;
			setRoom(Math.max(0, Math.floor(anchor.getBoundingClientRect().top - floor - 16)));
		};
		measure();
		window.addEventListener("resize", measure);
		window.visualViewport?.addEventListener("resize", measure);
		const observer = typeof ResizeObserver === "function" && pane ? new ResizeObserver(measure) : null;
		if (pane) observer?.observe(pane);
		return () => {
			window.removeEventListener("resize", measure);
			window.visualViewport?.removeEventListener("resize", measure);
			observer?.disconnect();
		};
	}, [menuRef, present]);
	return room;
}

export const CompletionList = memo(function CompletionList({
	menu: live,
	menuId,
	onPick,
	onHover,
}: {
	menu: CompletionMenu | null;
	/** The listbox id; row `i` is `${menuId}-${i}` (the field's `aria-activedescendant`). */
	menuId: string;
	onPick: (item: CompletionItem) => void;
	/** The pointer rests on row `index`: it becomes the highlighted one. */
	onHover: (index: number) => void;
}) {
	const t = useT();
	// The menu leaves with its last rows (it is `null` the moment the field stops completing).
	const { shown: menu, closing } = useHeldOverlay(live, "instant");
	const menuIndex = menu?.index;
	// Home/End/PageDown/↓ can land on a row below the listbox's fold.
	useEffect(() => {
		if (menuIndex !== undefined)
			document.getElementById(`${menuId}-${menuIndex}`)?.scrollIntoView?.({ block: "nearest" });
	}, [menuId, menuIndex]);
	/** Key hints are for a hardware keyboard: a touch screen (phone or tablet) shows the notes only. */
	const touch = useShellInput() === "touch";
	const ref = useRef<HTMLDivElement>(null);
	const room = useMenuRoom(ref, menu !== null);
	if (!menu) return null;
	const footer = menu.footer;
	const meta = SOURCE_META[menu.source] ?? SOURCE_META.command;
	const shownCount = menu.items.length;
	const totalCount = menu.total ?? shownCount;
	return (
		<div
			aria-hidden={closing || undefined}
			className={cx(
				"absolute bottom-full left-0 z-(--sc-z-popover) mb-1 flex max-h-[60vh] w-full flex-col overflow-hidden rounded-(--sc-radius-lg) border border-(--sc-line) bg-(--sc-surface-popover) shadow-(--sc-shadow-md) [--sc-pop-origin:bottom_left]",
				closing ? "omp-pop-out" : "omp-pop-in",
			)}
			data-completion-menu={menu.source}
			inert={closing}
			ref={ref}
			style={room === null ? undefined : { maxHeight: room }}
		>
			<div
				aria-label={t("input.completion.label")}
				className="min-h-0 flex-1 overflow-y-auto p-1"
				id={menuId}
				role="listbox"
			>
				{menu.items.map((item, index) => {
					const group = item.group ?? meta.group;
					const heading = index === 0 || (menu.items[index - 1]?.group ?? meta.group) !== group;
					const RowIcon = GROUP_ICON[group] ?? meta.icon;
					const active = index === menu.index;
					return (
						<Fragment key={`${menu.source}:${item.label}:${index}`}>
							{heading && (
								// Orca's picker group heading; the first one also says how many rows the menu holds.
								<div
									className="flex items-baseline justify-between gap-2 px-2 pt-1.5 pb-1 text-sc-2xs font-semibold tracking-[0.05em] text-(--sc-text-muted) uppercase"
									data-completion-header={index === 0 ? "" : undefined}
									data-completion-group={group}
									role="presentation"
								>
									<span className="truncate">{t(`input.completion.group.${group}`)}</span>
									{index === 0 && (
										<span className="shrink-0 font-mono tracking-normal text-(--sc-text-subtle) tabular-nums normal-case">
											{totalCount > shownCount ? `${shownCount} / ${totalCount}` : shownCount}
										</span>
									)}
								</div>
							)}
							<OptionRow
								pointerMoves
								active={active}
								// The name is the label; the description reads once, as the option's description.
								aria-label={item.label}
								aria-description={item.description ? item.description.replace(/\s+/g, " ").trim() : undefined}
								id={`${menuId}-${index}`}
								size="sm"
								onMouseDown={event => {
									event.preventDefault();
									onPick(item);
								}}
								onMouseMove={() => {
									if (index !== menu.index) onHover(index);
								}}
								title={
									item.description
										? `${item.label}\n${item.description.replace(/\s+/g, " ").trim()}`
										: item.label
								}
								className="min-h-8 items-start gap-2 px-2 py-1.5"
							>
								<RowIcon
									aria-hidden
									className={cx(
										"mt-0.5 size-(--sc-icon-sm) shrink-0",
										active ? "text-(--sc-text-secondary)" : "text-(--sc-text-subtle)",
									)}
								/>
								{/* Orca's command row: the name in code type, its description on the line under it. */}
								<span className="min-w-0 flex-1">
									<span className="block truncate font-mono text-sc-sm font-medium text-(--sc-text)">
										<HighlightedLabel label={item.label} ranges={item.highlights} />
									</span>
									{item.description && (
										<span className="block truncate text-sc-xs text-(--sc-text-muted)">
											{item.description}
										</span>
									)}
								</span>
								{item.hint && (
									<span className="ml-auto shrink-0 pt-0.5 font-mono text-sc-2xs text-(--sc-text-subtle)">
										{item.hint}
									</span>
								)}
							</OptionRow>
						</Fragment>
					);
				})}
			</div>
			{footer && (!touch || footer.notes.length > 0) && (
				<div
					className="shrink-0 border-t border-(--sc-line) bg-(--sc-surface-sidebar) px-3 py-1.5 text-sc-xs text-(--sc-text-muted)"
					data-menu-footer
				>
					{footer.notes.map(note => (
						<div className="truncate py-0.5" data-menu-note key={note} title={note}>
							{note}
						</div>
					))}
					{!touch && (
						<div className="flex flex-wrap items-center gap-x-4 gap-y-1">
							{footer.hints.map(hint => (
								<span className="flex items-center gap-1.5" key={hint.keys}>
									{hint.keys.split(" ").map(key => (
										<Kbd key={key} shortcut={key} />
									))}
									{hint.label}
								</span>
							))}
						</div>
					)}
				</div>
			)}
		</div>
	);
});

/**
 * The polite status that goes with the listbox: "N suggestions" while a menu is open, "No suggestions" once a
 * trigger found nothing and the menu closed. Always mounted (a live region announces what changes inside it).
 */
export function CompletionStatus({ count, empty }: { count: number; empty: boolean }) {
	const t = useT();
	return (
		<div aria-live="polite" className="sr-only" data-completion-status role="status">
			{count > 0 ? t("input.menu.count", { count }) : empty ? t("input.menu.none") : ""}
		</div>
	);
}
