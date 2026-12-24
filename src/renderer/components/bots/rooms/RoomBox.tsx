/**
 * A room's box: Enter posts (Shift+Enter breaks the line), `@` lists the members and everyone (↑/↓ move, Enter or Tab
 * takes, Escape closes). The words stay in the room's draft while its view is away.
 */
import { AtSign, Send, UsersRound } from "lucide-react";
import { useEffect, useId, useRef, useState } from "react";
import type { Bot, Room } from "../../../../shared/bots";
import { useShellInput } from "../../../hooks/use-shell-mode";
import { useCurrentLang, useT } from "../../../lib/i18n";
import { isImeKeyEvent } from "../../../lib/ime";
import { focusIsAdrift } from "../../../lib/tab-focus";
import { IconButton, OptionRow, PopoverSurface, TextArea } from "../../common";
import { BotAvatar } from "../BotAvatar";
import { type MentionOption, mentionAt, mentionOptions, withMention } from "./room-mentions";

/** What was typed and not posted, by room, for this window's life. */
const drafts = new Map<string, string>();

export function RoomBox({
	room,
	members,
	onPost,
}: {
	room: Room;
	members: readonly Bot[];
	/** Posts the words; false gives them back to the box. */
	onPost: (words: string) => Promise<boolean>;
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
		<div className="relative border-t border-(--sc-line) px-3 py-2" data-bot-room-box>
			{options.length > 0 && (
				<PopoverSurface className="absolute inset-x-3 bottom-full z-(--sc-z-popover) mb-1 max-h-64 overflow-y-auto p-1">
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
			<div className="flex items-end gap-1.5">
				<IconButton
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
				<div className="min-w-0 flex-1">
					<TextArea
						aria-activedescendant={at >= 0 ? `${listId}-${at}` : undefined}
						aria-autocomplete="list"
						aria-controls={options.length > 0 ? listId : undefined}
						aria-expanded={options.length > 0}
						aria-label={t("bots.groups.postLabel", { name: room.name })}
						autoGrow
						className="w-full"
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
				<IconButton
					disabled={!text.trim() || sending}
					icon={<Send />}
					label={t("bots.groups.post")}
					onClick={() => void post()}
					variant="primary"
				/>
			</div>
		</div>
	);
}
