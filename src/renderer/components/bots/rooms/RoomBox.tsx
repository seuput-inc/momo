/**
 * A room's box, drawn as a session's composer is (the same classes, so both keep one look): Enter posts (Shift+Enter
 * breaks the line), `@` lists the members and everyone (↑/↓ move, Enter or Tab takes, Escape closes). Its first line is
 * the group's work rail (`RoomRail`) and Send is Stop for every member still answering while the draft is empty, one
 * button by the composer's own rule (`send-slot.ts`, #1049). Files come by the clip's chooser, a drop anywhere on the room or a paste, and show
 * above the field until they are posted. Words and files stay in the room's draft (`room-drafts.ts`) while its view is
 * away.
 */
import { ArrowUp, AtSign, ChevronDown, Cpu, FolderPlus, Paperclip, Square, UsersRound } from "lucide-react";
import {
	type ClipboardEvent,
	lazy,
	memo,
	type RefObject,
	Suspense,
	useCallback,
	useEffect,
	useId,
	useLayoutEffect,
	useMemo,
	useRef,
	useState,
} from "react";
import { type Bot, ROOM_FILES_MAX, type Room, type RoomMember } from "../../../../shared/bots";
import { useFileDrop } from "../../../hooks/use-file-drop";
import { useOverlayPresence } from "../../../hooks/use-overlay-presence";
import { useShellInput } from "../../../hooks/use-shell-mode";
import { trackFilePick } from "../../../lib/file-pick";
import { cx } from "../../../lib/format";
import { useCurrentLang, useT } from "../../../lib/i18n";
import { isImeKeyEvent } from "../../../lib/ime";
import { textBesideFiles } from "../../../lib/pasted-files";
import { roomKey } from "../../../lib/rooms";
import { focusIsAdrift } from "../../../lib/tab-focus";
import { useHostView } from "../../../stores/remote";
import { toast } from "../../../stores/toast";
import { folderMenu } from "../../attachments/folder-menu";
import { useFolderAttach } from "../../attachments/use-folder-attach";
import { Button, IconButton, InlineNotice, MenuButton, OptionRow, PopoverSurface, Tooltip } from "../../common";
import { FIELD_SIZING_SUPPORTED, fitFieldHeight } from "../../layout/composer/field-height";
import { keepFocus } from "../../layout/composer/keep-focus";
import { chipIndexForCode, NextPromptChips, type NextPromptChipsHandle } from "../../layout/composer/NextPromptChips";
import { sendSlot } from "../../layout/composer/send-slot";
import { LONG_DRAFT_CHARS, useDraftValue } from "../../layout/composer/use-draft-value";
import { useStopHint } from "../../layout/composer/use-stop-hint";
import { ProviderMark } from "../../settings/providers/ProviderMark";
import { BotAvatar } from "../BotAvatar";
import { groupRuns, useRunsLabel } from "./bot-runs";
import { RoomDraftFiles } from "./RoomDraftFiles";
import { RoomRail } from "./RoomRail";
import {
	attachRoomFiles,
	attachRoomFolder,
	removeRoomFile,
	reviewRoomFolders,
	roomFolderTarget,
	setRoomMention,
	setRoomText,
	useRoomDraft,
} from "./room-drafts";
import { useRoomLive } from "./room-live";
import { type MentionOption, mentionAt, mentionOptions, putMention, withMention } from "./room-mentions";

const RoomModelPicker = lazy(() => import("./RoomModelPicker"));

/** The model and level every member runs on, as a session's composer shows its own; a pick changes them all. */
const RoomModel = memo(function RoomModel({
	room,
	members,
	box,
	disabled,
}: {
	room: Room;
	members: readonly { bot?: Bot }[];
	box: RefObject<HTMLElement | null>;
	disabled: boolean;
}) {
	const t = useT();
	const [open, setOpen] = useState(false);
	const { replyMode } = room;
	const runs = useMemo(
		() =>
			groupRuns(
				{ replyMode },
				members.flatMap(member => member.bot ?? []),
			),
		[replyMode, members],
	);
	const label = useRunsLabel(runs, t);
	const name = label?.name ?? t("input.chooseModel");
	const spoken = label?.effort ? `${name} · ${label.effort}` : name;
	return (
		<>
			<Tooltip content={t("bots.groups.model", { name: room.name })}>
				<Button
					aria-haspopup="dialog"
					aria-label={`${t("bots.groups.model", { name: room.name })}: ${spoken}`}
					className="omp-composer-chip omp-composer-fold-4 min-w-0 max-w-64 shrink!"
					data-model-chip
					disabled={disabled}
					icon={
						label?.mark.id ? (
							<ProviderMark className="size-(--sc-icon-md)" provider={label.mark} />
						) : (
							<Cpu aria-hidden />
						)
					}
					onClick={() => setOpen(true)}
					size="sm"
					trailingIcon={<ChevronDown aria-hidden className="omp-composer-chevron text-(--sc-text-subtle)" />}
					variant="ghost"
				>
					<span className="omp-composer-model-label truncate">{name}</span>
					{label?.effort && (
						<span className="omp-composer-effort shrink-0 font-normal text-(--sc-text-subtle)">
							· {label.effort}
						</span>
					)}
				</Button>
			</Tooltip>
			{open && (
				<Suspense fallback={null}>
					<RoomModelPicker box={box} onClose={() => setOpen(false)} room={room} runs={runs} />
				</Suspense>
			)}
		</>
	);
});

export function RoomBox({
	room,
	members,
	away,
	onPost,
	onStop,
}: {
	room: Room;
	members: readonly (RoomMember & { bot?: Bot })[];
	/** The paired computer that keeps the group is away (its name): words can be written, not sent. */
	away?: string;
	/** Posts the room's draft. */
	onPost: () => void;
	/** Stops every answer still open; absent while nobody answers. */
	onStop?: () => void;
}) {
	const t = useT();
	const korean = useCurrentLang() === "ko";
	const touch = useShellInput() === "touch";
	const { text, files, posting, mention, retryFolders } = useRoomDraft(room);
	const key = roomKey(room);
	const suggestion = useRoomLive(state => (state.room === key ? state.suggestion : undefined));
	const chips =
		!onStop && !posting && away === undefined && suggestion?.seq === room.lastSeq ? suggestion.candidates : undefined;
	const chipsRef = useRef<NextPromptChipsHandle>(null);
	const [caret, setCaret] = useState(text.length);
	const [index, setIndex] = useState(0);
	const [closed, setClosed] = useState<number | null>(null);
	const field = useRef<HTMLTextAreaElement>(null);
	useDraftValue(field, text);
	const place = useRef<number | null>(null);
	const listId = useId();
	const boxRef = useRef<HTMLDivElement>(null);
	const picker = useRef<HTMLInputElement>(null);
	const endPick = useRef<(() => void) | null>(null);
	const focusField = useCallback(() => field.current?.focus(), []);
	const host = useHostView(room.device)?.name ?? room.device;
	const audience = useMemo(
		() => JSON.stringify([room.name, room.replyMode, members.map(({ id, name, device }) => [id, name, device])]),
		[room.name, room.replyMode, members],
	);
	const changed = files.some(file => file.folder && !file.folder.stale && file.folder.audience !== audience);
	useLayoutEffect(() => {
		if (changed) reviewRoomFolders(room);
	}, [changed, room]);
	const stale = files.filter(file => file.folder?.stale);
	const folders = useFolderAttach(
		{
			scope: key,
			target: () => roomFolderTarget(room),
			text,
			audience,
			label: () => [room.name, host].filter(Boolean).join(" · "),
			previousPaths: () =>
				files.flatMap(file => (file.folder && !file.folder.stale ? [file.folder.selectionId] : [])),
			blocked: name =>
				files.length >= ROOM_FILES_MAX && !stale.some(file => file.name === name)
					? t("bots.groups.files.max", { max: ROOM_FILES_MAX })
					: undefined,
			onComplete: (result, name, target) => {
				if ("roomId" in target && "selectionId" in result && result.selectionId)
					attachRoomFolder(target, name, result.selectionId, audience);
			},
		},
		focusField,
	);
	const attach = async (picked: readonly File[], directories?: ReadonlySet<File>) => {
		if (away !== undefined)
			return void toast({ variant: "warning", message: t("bots.groups.away", { device: away }) });
		// A caption pasted alongside the files may already have replaced the selection in the draft.
		const start = place.current ?? field.current?.selectionStart ?? caret;
		const end = place.current ?? field.current?.selectionEnd ?? start;
		focusField();
		await attachRoomFiles(room, picked, t, directories, {
			start,
			end,
			place: next => {
				place.current = next;
				setCaret(next);
				setIndex(0);
			},
		});
	};
	const dropping = useFileDrop({
		regionRef: boxRef,
		pane: "[data-bot-room]",
		onFiles: (dropped, directories) => {
			if (away !== undefined) return void attach(dropped, directories);
			folders.drop(dropped, directories, regular => void attach(regular, directories));
		},
	});
	const drop = useOverlayPresence(dropping, "fast");
	const query = mentionAt(text, caret);
	const named = useMemo(() => members.map(member => member.bot ?? member), [members]);
	const wanted = query && query.start !== closed ? query.query : undefined;
	const options = useMemo(
		() => (wanted === undefined ? [] : mentionOptions(wanted, named, korean)),
		[wanted, named, korean],
	);
	const at = Math.min(index, options.length - 1);
	// biome-ignore lint/correctness/useExhaustiveDependencies: refit after React commits each text change
	useLayoutEffect(() => {
		if (!FIELD_SIZING_SUPPORTED && field.current) fitFieldHeight(field.current, false);
	}, [text]);
	useEffect(() => {
		if (place.current === null) return;
		field.current?.focus();
		field.current?.setSelectionRange(place.current, place.current);
		place.current = null;
	});
	useEffect(() => {
		if (at >= 0) document.getElementById(`${listId}-${at}`)?.scrollIntoView?.({ block: "nearest" });
	}, [at, listId]);
	const showingMentions = options.length > 0;
	useLayoutEffect(() => {
		if (!showingMentions) return;
		const list = document.getElementById(listId);
		const menu = list?.parentElement;
		const messages = boxRef.current?.closest("[data-bot-room]")?.querySelector("[data-bot-room-messages]");
		if (!list || !menu || !messages) return;
		// Use the space above the composer, keeping a gap at both ends even when names wrap.
		const fitMentions = () => {
			menu.style.maxHeight = `${Math.max(0, messages.clientHeight - 8)}px`;
			list.querySelector('[aria-selected="true"]')?.scrollIntoView?.({ block: "nearest" });
		};
		fitMentions();
		if (typeof ResizeObserver === "undefined") return;
		const observer = new ResizeObserver(fitMentions);
		observer.observe(list);
		observer.observe(messages);
		return () => observer.disconnect();
	}, [showingMentions, listId]);
	// A room just shown is there to write in, as a session's composer is; a finger opens its keyboard itself.
	useEffect(() => {
		if (touch) return;
		const active = document.activeElement;
		if (focusIsAdrift(active) || active?.contains(field.current)) field.current?.focus({ preventScroll: true });
	}, [touch]);
	const write = (next: string, to: number) => {
		setRoomText(room, next);
		setCaret(to);
		setIndex(0);
	};
	// biome-ignore lint/correctness/useExhaustiveDependencies: a name goes in once, where the caret is then
	useEffect(() => {
		if (mention === undefined) return;
		const next = putMention(text, caret, mention);
		place.current = next.caret;
		setRoomMention(room, undefined);
		write(next.text, next.caret);
	}, [mention]);
	const take = (option: MentionOption) => {
		if (!query) return;
		const next = withMention(text, query, option.name);
		place.current = next.caret;
		write(next.text, next.caret);
	};
	const hasDraft = text.trim() !== "" || files.length > 0;
	const ready =
		!posting &&
		!folders.pending &&
		!changed &&
		!stale.length &&
		files.length <= ROOM_FILES_MAX &&
		away === undefined &&
		hasDraft;
	const pick = (value: string) => {
		place.current = value.length;
		write(value, value.length);
	};
	const slot = sendSlot({
		recording: false,
		editingQueued: false,
		stoppable: onStop !== undefined,
		hasDraft,
		micOffered: false,
	});
	const stopping = slot.state === "stop";
	const stopHint = useStopHint({
		offered: slot.stopHint,
		touch,
		label: t("bots.groups.stop"),
		menuLabel: t("bots.groups.stop"),
		hint: t(touch ? "bots.groups.stopHintTouch" : "bots.groups.stopHint"),
		onStop: () => onStop?.(),
	});
	const post = () => {
		if (!ready) return;
		setCaret(0);
		setIndex(0);
		onPost();
	};
	const paste = (event: ClipboardEvent<HTMLTextAreaElement>) => {
		const pasted = Array.from(event.clipboardData.files);
		if (pasted.length === 0) return;
		event.preventDefault();
		const words = textBesideFiles(event.clipboardData.getData("text/plain"), pasted);
		if (words) {
			const { selectionStart: from, selectionEnd: to } = event.currentTarget;
			place.current = from + words.length;
			write(text.slice(0, from) + words + text.slice(to), place.current);
		}
		void attach(pasted);
	};
	return (
		<div className="omp-composer-anchor relative" data-bot-room-box ref={boxRef}>
			{showingMentions && (
				<PopoverSurface className="absolute inset-x-0 bottom-full z-(--sc-z-popover) mb-1 overscroll-contain p-1">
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
									// Mirror the row, keeping the face's SVG layers inside their own box.
									<BotAvatar bot={option.bot} className="[direction:ltr]" size={20} />
								) : (
									<UsersRound aria-hidden className="size-5 shrink-0 p-0.5 text-(--sc-text-muted)" />
								)}
								<span className="min-w-0 text-start wrap-anywhere text-sc-sm" data-room-mention-name>
									{option.name}
								</span>
								<span className="min-w-0 flex-1 truncate text-end text-sc-xs text-(--sc-text-muted)">
									{option.kind === "bot" ? option.bot.specialty : t("bots.groups.everyone")}
								</span>
							</OptionRow>
						))}
					</div>
				</PopoverSurface>
			)}
			{chips && chips.length > 0 && (
				<NextPromptChips
					away={!!text || !!files.length}
					chips={chips}
					handleRef={chipsRef}
					onPick={pick}
					onReturn={focusField}
					touch={touch}
				/>
			)}
			<div
				className="omp-composer-box relative flex flex-col rounded-(--sc-radius-xl) border border-(--sc-line) bg-(--sc-surface-elevated) shadow-(--sc-shadow-sm) transition-[border-color,box-shadow] duration-(--sc-duration-fast)" // surface-ok: the session composer's own box
				data-drag-active={dropping || undefined}
			>
				<RoomRail members={members} room={room} />
				{drop.mounted && (
					<div aria-hidden className={cx("omp-composer-drop", drop.closing ? "omp-fade-out" : "omp-fade-in")}>
						<Paperclip aria-hidden className="size-(--sc-icon-md)" />
						{t("bots.groups.files.drop")}
					</div>
				)}
				{folders.view}
				{!folders.pending && (stale.length > 0 || retryFolders) && (
					<InlineNotice
						live
						tone="warning"
						title={t(
							retryFolders
								? "folders.retryPost"
								: stale.some(file => file.folder?.audience !== audience)
									? "folders.destinationChanged"
									: "folders.postChanged",
						)}
						action={
							<Button
								size="sm"
								onClick={() => {
									if (retryFolders) reviewRoomFolders(room);
									folders.begin(
										(retryFolders ? files.filter(file => file.folder) : stale).map(file => file.name),
									);
								}}
							>
								{t("folders.reviewAgain")}
							</Button>
						}
					/>
				)}
				<RoomDraftFiles
					device={room.device}
					files={files}
					focusField={focusField}
					onRemove={id => removeRoomFile(room, id)}
				/>
				<div className="px-3 pt-2.5 pb-1" data-composer-field-row>
					<textarea
						aria-activedescendant={at >= 0 ? `${listId}-${at}` : undefined}
						aria-autocomplete="list"
						aria-controls={showingMentions ? listId : undefined}
						aria-expanded={showingMentions}
						aria-label={t("bots.groups.postLabel", { name: room.name })}
						className={cx(
							"omp-composer-input block w-full resize-none bg-transparent text-sc-lg break-keep text-(--sc-text) outline-none placeholder:text-(--sc-text-subtle) focus-visible:outline-none",
							FIELD_SIZING_SUPPORTED ? "min-h-6" : "max-h-[40vh] min-h-6",
						)}
						data-long={text.length > LONG_DRAFT_CHARS || undefined}
						data-sizing={FIELD_SIZING_SUPPORTED ? "content" : undefined}
						onBlur={() => setClosed(query?.start ?? null)}
						onChange={event => {
							setClosed(null);
							write(event.target.value, event.target.selectionStart);
						}}
						onKeyDown={event => {
							if (isImeKeyEvent(event)) return;
							if (
								chips?.length &&
								!text &&
								!files.length &&
								!touch &&
								!event.ctrlKey &&
								!event.shiftKey &&
								!event.metaKey
							) {
								const index = event.altKey ? chipIndexForCode(event.code) : undefined;
								if (index !== undefined && chips[index]) {
									event.preventDefault();
									pick(chips[index]);
									return;
								}
								if (!event.altKey && event.key === "ArrowDown") {
									event.preventDefault();
									chipsRef.current?.focusFirst();
									return;
								}
							}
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
								post();
							}
						}}
						onPaste={paste}
						onSelect={event => setCaret(event.currentTarget.selectionStart)}
						placeholder={t("bots.groups.postPlaceholder", { name: room.name })}
						ref={field}
						role="combobox"
						rows={1}
					/>
				</div>
				<div className="omp-composer-toolbar flex min-h-10 flex-nowrap items-center gap-0.5 px-1.5 pb-2">
					<IconButton
						className="omp-composer-add"
						icon={<Paperclip />}
						disabled={away !== undefined}
						label={t("input.attach")}
						onClick={() => {
							const input = picker.current;
							if (!input) return;
							endPick.current?.();
							endPick.current = trackFilePick(input);
							input.click();
						}}
					/>
					{folders.actions && (
						<MenuButton
							className="omp-composer-add"
							icon={<FolderPlus />}
							side="above"
							label={t("folders.menu")}
							items={folderMenu(t, folders.actions, away !== undefined)}
						/>
					)}
					<input
						className="hidden"
						multiple
						onChange={event => {
							const picked = Array.from(event.target.files ?? []);
							const done = endPick.current;
							endPick.current = null;
							event.target.value = "";
							void attach(picked).finally(() => done?.());
						}}
						ref={picker}
						type="file"
					/>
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
					<span className="omp-composer-spacer flex-1" />
					<div className="omp-composer-send-cluster flex min-w-0 shrink items-center gap-0.5">
						<RoomModel box={boxRef} disabled={away !== undefined} members={members} room={room} />
					</div>
					<div className="omp-composer-actions flex items-center gap-1.5">
						<IconButton
							{...(touch ? keepFocus : undefined)}
							{...stopHint.props}
							className="omp-composer-action relative"
							data-send-state={slot.state}
							disabled={!stopping && !ready}
							icon={
								stopping ? (
									<Square className="omp-composer-stop-glyph" fill="currentColor" />
								) : (
									stopHint.mark(<ArrowUp />)
								)
							}
							label={t(stopping ? "bots.groups.stop" : "bots.groups.post")}
							onClick={stopping ? onStop : post}
							variant="primary"
						/>
						{stopHint.extras}
					</div>
				</div>
			</div>
		</div>
	);
}
