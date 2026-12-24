/**
 * A room's box, drawn as a session's composer is (the same classes, so both keep one look): Enter posts (Shift+Enter breaks the line), `@` lists the members and everyone (↑/↓ move, Enter or Tab
 * takes, Escape closes), and Stop for every member still answering beside Send. The words stay in the room's draft while its view is away.
 */
import { ArrowUp, AtSign, Square, UsersRound } from "lucide-react";
import { useEffect, useId, useLayoutEffect, useRef, useState } from "react";
import type { Bot, Room } from "../../../../shared/bots";
import { useShellInput } from "../../../hooks/use-shell-mode";
import { cx } from "../../../lib/format";
import { useCurrentLang, useT } from "../../../lib/i18n";
import { isImeKeyEvent } from "../../../lib/ime";
import { focusIsAdrift } from "../../../lib/tab-focus";
import { IconButton, OptionRow, PopoverSurface } from "../../common";
import { FIELD_SIZING_SUPPORTED, fitFieldHeight } from "../../layout/composer/field-height";
import { BotAvatar } from "../BotAvatar";
import { type MentionOption, mentionAt, mentionOptions, withMention } from "./room-mentions";

/** What was typed and not posted, by room, for this window's life. */
const drafts = new Map<string, string>();

export function RoomBox({
	room,
	members,
	onPost,
	onStop,
}: {
	room: Room;
	members: readonly Bot[];
	/** Posts the words; false gives them back to the box. */
	onPost: (words: string) => Promise<boolean>;
	/** Stops every answer still open; absent while nobody answers. */
	onStop?: () => void;
}) {
	const t = useT();
	const korean = useCurrentLang() === "ko";
	const touch = useShellInput() === "touch";
	const [text, setText] = useState(() => drafts.get(room.id) ?? "");
	const [caret, setCaret] = useState(text.length);
	const [index, setIndex] = useState(0);
	const [closed, setClosed] = useState<number | null>(null);
	const [sending, setSending] = useState(false);
	const field = useRef<HTMLTextAreaElement>(null);
	const place = useRef<number | null>(null);
	const listId = useId();
	const query = mentionAt(text, caret);
	const options = query && query.start !== closed ? mentionOptions(query.query, members, korean) : [];
	const at = Math.min(index, options.length - 1);
	// biome-ignore lint/correctness/useExhaustiveDependencies: the field is measured again for every text it holds
	useLayoutEffect(() => {
		if (field.current) fitFieldHeight(field.current, false);
	}, [text]);
	useEffect(() => {
		if (text) drafts.set(room.id, text);
		else drafts.delete(room.id);
	}, [room.id, text]);
	useEffect(() => {
		if (place.current === null) return;
		field.current?.focus();
		field.current?.setSelectionRange(place.current, place.current);
		place.current = null;
	});
	useEffect(() => {
		if (at >= 0) document.getElementById(`${listId}-${at}`)?.scrollIntoView?.({ block: "nearest" });
	}, [at, listId]);
	// A room just shown is there to write in, as a session's composer is; a finger opens its keyboard itself.
	useEffect(() => {
		if (touch) return;
		const active = document.activeElement;
		if (focusIsAdrift(active) || active?.contains(field.current)) field.current?.focus({ preventScroll: true });
	}, [touch]);
	const write = (next: string, to: number) => {
		setText(next);
		setCaret(to);
		setIndex(0);
	};
	const take = (option: MentionOption) => {
		if (!query) return;
		const next = withMention(text, query, option.name);
		place.current = next.caret;
		write(next.text, next.caret);
	};
	const post = async () => {
		const words = text.trim();
		if (!words || sending) return;
		write("", 0);
		setSending(true);
		const posted = await onPost(words);
		setSending(false);
		// The words come back for another try, unless new ones were written meanwhile.
		if (!posted) setText(current => current || words);
	};
	return (
		<div className="omp-composer-anchor relative" data-bot-room-box>
			{options.length > 0 && (
				<PopoverSurface className="absolute inset-x-0 bottom-full z-(--sc-z-popover) mb-1 max-h-64 overflow-y-auto p-1">
					<div aria-label={t("bots.groups.mention")} data-bot-room-mentions id={listId} role="listbox">
						{options.map((option, row) => (
							<OptionRow
								active={row === at}
								id={`${listId}-${row}`}
								key={option.kind === "bot" ? option.bot.id : option.kind}
								onMouseDown={event => {
									event.preventDefault();
									take(option);
								}}
								onMouseMove={() => setIndex(row)}
								pointerMoves
								size="sm"
							>
								{option.kind === "bot" ? (
									<BotAvatar bot={option.bot} size={20} />
								) : (
									<UsersRound aria-hidden className="size-5 shrink-0 p-0.5 text-(--sc-text-muted)" />
								)}
								<span className="min-w-0 truncate text-sc-sm">{option.name}</span>
								<span className="ml-auto min-w-0 truncate text-sc-xs text-(--sc-text-muted)">
									{option.kind === "bot" ? option.bot.specialty : t("bots.groups.everyone")}
								</span>
							</OptionRow>
						))}
					</div>
				</PopoverSurface>
			)}
			<div
				className="omp-composer-box relative flex flex-col rounded-(--sc-radius-xl) border border-(--sc-line) bg-(--sc-surface-elevated) shadow-(--sc-shadow-sm) transition-[border-color,box-shadow] duration-(--sc-duration-fast)" // surface-ok: the session composer's own box
			>
				<div className="px-3 pt-2.5 pb-1" data-composer-field-row>
					<textarea
						aria-activedescendant={at >= 0 ? `${listId}-${at}` : undefined}
						aria-autocomplete="list"
						aria-controls={options.length > 0 ? listId : undefined}
						aria-expanded={options.length > 0}
						aria-label={t("bots.groups.postLabel", { name: room.name })}
						className={cx(
							"omp-composer-input block w-full resize-none bg-transparent text-sc-lg break-keep text-(--sc-text) outline-none placeholder:text-(--sc-text-subtle) focus-visible:outline-none",
							FIELD_SIZING_SUPPORTED ? "min-h-6" : "max-h-[40vh] min-h-6",
						)}
						data-sizing={FIELD_SIZING_SUPPORTED ? "content" : undefined}
						onBlur={() => setClosed(query?.start ?? null)}
						onChange={event => {
							setClosed(null);
							write(event.target.value, event.target.selectionStart);
						}}
						onKeyDown={event => {
							if (isImeKeyEvent(event)) return;
							const option = options[at];
							if (option && (event.key === "ArrowDown" || event.key === "ArrowUp")) {
								event.preventDefault();
								setIndex((at + (event.key === "ArrowDown" ? 1 : options.length - 1)) % options.length);
							} else if (option && !event.shiftKey && (event.key === "Enter" || event.key === "Tab")) {
								event.preventDefault();
								take(option);
							} else if (option && event.key === "Escape") {
								event.preventDefault();
								event.stopPropagation();
								setClosed(query?.start ?? null);
							} else if (event.key === "Enter" && !event.shiftKey) {
								event.preventDefault();
								void post();
							}
						}}
						onSelect={event => setCaret(event.currentTarget.selectionStart)}
						placeholder={t("bots.groups.postPlaceholder", { name: room.name })}
						ref={field}
						role="combobox"
						rows={1}
						value={text}
					/>
				</div>
				<div className="omp-composer-toolbar flex min-h-10 flex-nowrap items-center gap-0.5 px-1.5 pb-2">
					<IconButton
						className="omp-composer-add"
						icon={<AtSign />}
						label={t("bots.groups.mention")}
						onClick={() => {
							const head = text.slice(0, caret);
							const next = `${head}${head && !/\s$/.test(head) ? " " : ""}@`;
							place.current = next.length;
							setClosed(null);
							write(next + text.slice(caret), next.length);
						}}
					/>
					<span className="flex-1" />
					<div className="omp-composer-actions flex items-center gap-1.5">
						{onStop && (
							<IconButton
								className="omp-composer-action"
								data-bot-room-stop
								icon={<Square className="omp-composer-stop-glyph" fill="currentColor" />}
								label={t("bots.groups.stop")}
								onClick={onStop}
								variant="secondary"
							/>
						)}
						<IconButton
							className="omp-composer-action"
							disabled={!text.trim() || sending}
							icon={<ArrowUp />}
							label={t("bots.groups.post")}
							onClick={() => void post()}
							variant="primary"
						/>
					</div>
				</div>
			</div>
		</div>
	);
}
