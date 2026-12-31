/**
 * A bot group's room (Orca's `BotGroupChat.tsx:1-369`, `BotGroupTurn.tsx:1-300`, `BotGroupApprovalDock.tsx:1-100`, MIT,
 * re-implemented over the core's rooms; FK-B41, FK-B42, FM62), laid out as a bot's own chat is (#1019, the owner's ask):
 * the chat alone fills the main area, in the transcript's reading column over the same composer box. Its items, its
 * members and what the group is set to are the side panel's (`RoomPanel`). A chunk of its own, loaded when a room is
 * first shown.
 *
 * - The posts, oldest first, the owner's on the right. Below them each member at work with its face, what it does
 *   (thinking, a tool by name, writing) and the text as it writes it (`room-live.ts`), each with a Stop of its own. A
 *   turn that ended without a post says why under the post that asked it.
 * - What a bot writes to other bots says to whom (`Ada → Rex` with Rex's face, `room-recipients.ts`, `RoomTo.tsx`),
 *   under a rule: one line while it writes, then folded when long or carrying pictures or cards (`RoomFold`).
 *   Replies to the owner are always whole, including a member's answer that its leader gets too. A click on
 *   an `@name` chip (`room-marks.tsx`) or on a name behind the arrow puts it in the box.
 * - The members' item questions are answered above the box (`RoomAsks`). A blocking session prompt takes precedence,
 *   opening the chat on its host if it cannot be answered here.
 * - The box (`RoomBox`) has a bot chat's work rail and its one Send button, Stop for all of them while anyone answers.
 * - A post's files are the cards a prompt's are (`FileCard`): pictures, playing videos, turning 3D models, the rest.
 *   A bot's files use its own computer (`BotFilesScope`), except pictures saved on the room's computer.
 */
import { defaultRangeExtractor, type Range, useVirtualizer } from "@tanstack/react-virtual";
import { Square, UsersRound } from "lucide-react";
import {
	Fragment,
	type HTMLAttributes,
	memo,
	type RefObject,
	type SyntheticEvent,
	useCallback,
	useEffect,
	useLayoutEffect,
	useMemo,
	useRef,
	useState,
} from "react";
import { useShallow } from "zustand/react/shallow";
import type { Bot, Room, RoomFile, RoomMessage, RoomTurn } from "../../../../shared/bots";
import { formatClock, formatTimeAgo } from "../../../lib/format";
import { useT } from "../../../lib/i18n";
import { type MarkdownMarks, MarkdownRenderer } from "../../../lib/markdown";
import { type RoomRef, roomKey, roomMembers, roomUnread, toRoom } from "../../../lib/rooms";
import { renderableTail, segmentStreamingMarkdown } from "../../../lib/streaming-markdown";
import { useBotsStore } from "../../../stores/bots";
import { type PageTab, usePageTabs } from "../../../stores/page-tabs";
import { withoutNoReplyTail } from "../../chat/bots/quiet-turns";
import { ChatFilePreview } from "../../chat/ChatFilePreview";
import { gestureReachesTranscript, scrollKeyReachesTranscript } from "../../chat/viewport/reader-scroll-input";
import {
	Button,
	EmptyState,
	IconButton,
	JumpToLatest,
	LinkButton,
	LiveText,
	PanelErrorBoundary,
	StatusDot,
	WorkingArc,
} from "../../common";
import { A2uiSurface } from "../../common/A2uiSurface";
import { DocumentMarkdown } from "../../home-repo/DocumentMarkdown";
import { FileCard } from "../../tools/media/FileCard";
import { BotAvatar } from "../BotAvatar";
import { toastFailure } from "../bot-kit";
import { openBotChat } from "../bot-launch";
import { type MemberRun, memberDoing, memberRunning, useMemberRuns } from "./member-state";
import { RoomAsks } from "./RoomAsks";
import { RoomBox } from "./RoomBox";
import { BotFilesScope, RoomDraftFiles, RoomFilesScope } from "./RoomDraftFiles";
import { RoomFold, RoomWriting } from "./RoomFold";
import { HEAD_NAME, RoomTo } from "./RoomTo";
import { shownReplyMode } from "./reply-modes";
import { postRoomDraft, type RoomDraftFile, removeRoomFile, setRoomMention, useRoomDrafts } from "./room-drafts";
import { openRoomTurns, relayLabel, roomAnswering, useRoomAway } from "./room-faces";
import { useLiveRoom, useWatchedRoom } from "./room-live";
import { RoomMention, useMentionMarks } from "./room-marks";
import { type OpenAsk, useOpened } from "./room-opened";
import { roomParts } from "./room-parts";
import { amongBots, askedBy, type Member, type Recipients, writingTo } from "./room-recipients";

type Translate = ReturnType<typeof useT>;

/** Older room histories and paired hosts may still send adapter diagnostics with private account ids. */
function turnError(t: Translate, turn: RoomTurn, device?: string) {
	const error = turn.error;
	if (!error) return;
	// Older histories can still contain the instruction that named the quiet marker.
	if (
		error === "No reply was posted. Ask the bot to resend just the answer." ||
		error === "No reply was posted. Ask the bot to send its answer again without NO_REPLY."
	)
		return t("bots.groups.turn.unposted");
	const signIn = error.includes("[needs_auth]");
	if (error.includes("[tab_closed]") && turn.state === "asked") return t("bots.groups.turn.reopening");
	if (
		signIn ||
		/\[needs_account\]|\bacc_[\w-]+|account `[^\x60]+` (?:verification failed|is not registered|is disabled)/i.test(
			error,
		)
	) {
		return (
			<>
				{t(
					signIn
						? "bots.groups.turn.signIn"
						: turn.state === "asked"
							? "bots.groups.turn.waiting"
							: "bots.groups.turn.account",
				)}{" "}
				<LinkButton
					onClick={() =>
						void import("../../../lib/settings-device")
							.then(({ openSettingsOf }) => openSettingsOf(device, "accounts"))
							.catch(toastFailure(t("tabs.switchFailed")))
					}
				>
					{t("bots.groups.turn.settings")}
				</LinkButton>
			</>
		);
	}
	return error.includes("This session's tab is gone.") ? t("bots.groups.turn.gone") : error;
}

/** What a member's face is drawn from: its bot, else its id and name when this window lists no such bot. */
const faceOf = (member: Member | undefined) => member?.bot ?? member;

/** A post uses its author's computer, even after they leave the room. Only the room transcript needs this lookup. */
function authorDevice(room: RoomRef, members: readonly Member[], bots: readonly Bot[], id: string): string | undefined {
	const author = members.find(member => member.id === id) ?? bots.find(bot => bot.id === id);
	return author ? author.device : room.device;
}

export function BotRoom({ room }: { room: Room }) {
	const bots = useBotsStore(useShallow(s => s.state.bots));
	const everyone = useMemo(
		() => roomMembers({ members: room.members, roster: room.roster }, bots),
		[room.members, room.roster, bots],
	);
	const members = useMemo(() => everyone.flatMap(member => member.bot ?? []), [everyone]);
	useWatchedRoom(room);
	const answering = useMemo(() => roomAnswering(room), [room]);
	return (
		<div
			className="omp-transcript-editorial flex h-full min-h-0 min-w-0 flex-col"
			data-bot-room={room.id}
			data-room-device={room.device}
		>
			<h2 className="sr-only">{room.name}</h2>
			<ChatFilePreview>
				<RoomChat answering={answering} bots={bots} everyone={everyone} members={members} room={room} />
			</ChatFilePreview>
		</div>
	);
}

/** Announce only members with a live turn. Text deltas leave the room and its history alone. */
function RoomActivity({ room, runs, answering }: { room: Room; runs: MemberRun[]; answering: ReadonlySet<string> }) {
	const t = useT();
	const names = useLiveRoom(room, live =>
		runs
			.filter(({ bot, run }) => answering.has(bot.id) && memberRunning(live[bot.id], run))
			.map(({ bot }) => bot.name)
			.join(", "),
	);
	return (
		<p aria-live="polite" className="sr-only" data-bot-room-activity>
			{names && t("bots.groups.answering", { names })}
		</p>
	);
}

function stopRoom(room: Room, t: Translate, bot?: string, seq?: number) {
	void useBotsStore
		.getState()
		.command({ action: "roomStop", ...toRoom(room), bot, ...(seq === undefined ? {} : { seq }) })
		.catch(toastFailure(t("bots.groups.stopFailed")));
}

/**
 * Tells the group's computer what the owner has read: its newest post, once the end of the room is on screen in a
 * window that has the owner's eyes. Every device then shows it read.
 */
function useSeenRoom(room: Room, atEnd: boolean, away: boolean): void {
	const [watched, setWatched] = useState(() => document.visibilityState !== "hidden");
	useEffect(() => {
		const look = () => setWatched(document.visibilityState !== "hidden");
		document.addEventListener("visibilitychange", look);
		return () => document.removeEventListener("visibilitychange", look);
	}, []);
	const { id, device, lastSeq } = room;
	const unread = roomUnread(room) > 0;
	useEffect(() => {
		if (!watched || !atEnd || away || !unread) return;
		// Only a mark: one that is lost goes with the next post, or when the room is opened again.
		void useBotsStore
			.getState()
			.command({ action: "roomSeen", ...toRoom({ id, device }), seq: lastSeq })
			.catch(() => {});
	}, [id, device, lastSeq, watched, atEnd, away, unread]);
}

/** Hide Jump to latest within this distance. Only a move back down also resumes following. */
const END_PX = 48;

interface RoomReading {
	top: number;
	anchor?: { post: string; offset: number };
}

// PageTabArea unmounts a room when its tab loses focus. The open tab survives room updates and
// distinguishes groups on different computers. Closing it releases the saved place. No entry = follow.
const roomReadings = new WeakMap<PageTab, RoomReading>();

/** Keep the first visible post in place as earlier cards load or the oldest of the 200 posts drops out. */
function readingAt(box: HTMLElement, posts: HTMLElement | null): RoomReading {
	const top = Math.max(0, box.scrollTop);
	if (!posts || top === 0) return { top };
	const edge = box.getBoundingClientRect().top;
	const rows = posts.querySelectorAll("[data-bot-room-post]");
	let low = 0;
	let high = rows.length;
	while (low < high) {
		const mid = Math.floor((low + high) / 2);
		if (rows[mid].getBoundingClientRect().bottom <= edge) low = mid + 1;
		else high = mid;
	}
	const row = rows[low];
	// A scrollbar jump may have landed in an unmounted part of the log.
	const post =
		row && row.getBoundingClientRect().top < edge + box.clientHeight ? row.getAttribute("data-bot-room-post") : null;
	return post ? { top, anchor: { post, offset: row.getBoundingClientRect().top - edge } } : { top };
}

function restoreReading(box: HTMLElement, posts: HTMLElement | null, { anchor, top }: RoomReading) {
	const row = anchor && posts?.querySelector(`[data-bot-room-post="${anchor.post}"]`);
	const delta =
		anchor && row
			? row.getBoundingClientRect().top - box.getBoundingClientRect().top - anchor.offset
			: top - box.scrollTop;
	if (Math.abs(delta) >= 1) box.scrollTop += delta;
}

function useRoomScroll(key: string, empty: boolean, confirmedId: string | undefined) {
	const tab = usePageTabs(s => s.tabs.find(tab => tab.kind === "room" && tab.key === key));
	const saved = tab && roomReadings.get(tab);
	const reading = useRef(saved);
	const [view, setView] = useState<"following" | "nearby" | "reading">(saved ? "reading" : "following");
	const scroller = useRef<HTMLDivElement>(null);
	const posts = useRef<HTMLDivElement>(null);
	const layout = useRef({
		measured: typeof ResizeObserver === "undefined",
		content: 0,
		viewport: 0,
		top: 0,
		moves: 0,
		up: false,
	});
	const restore = useCallback((source: "layout" | "scroll" | "leave" | "jump" = "layout") => {
		const box = scroller.current;
		if (!box?.clientHeight) return;
		const last = layout.current;
		const { scrollHeight: content, clientHeight: viewport } = box;
		const end = Math.max(0, content - viewport);
		const previousEnd = last.content - last.viewport;
		const resized = content !== last.content || viewport !== last.viewport;
		// Exclude elastic overscroll. A shorter log can clamp the old offset to the end, with
		// subpixel rounding. Elsewhere even fractional moves belong to the reader.
		const offset = () => Math.max(0, Math.min(box.scrollTop, end));
		const top = offset();
		const wasFollowing = !reading.current;
		// A replacement can shrink the log and grow it again before the browser reports
		// the clamped offset. Only reader input can take a following view off the tail.
		const up = top < last.top && (!wasFollowing || last.up) && (end >= previousEnd || end - top >= 1);
		const down = top > last.top && !wasFollowing;
		// A live row or resize can see the reader's move before the scroll event does.
		const moved = source !== "jump" && last.measured && last.viewport > 0 && (up || down);
		if (moved) {
			last.moves++;
			// A post can arrive just as the reader reaches the previous end. AppShell can also shrink
			// the outgoing view before removing it, so judge that last move in the old viewport.
			const gap = content - (source === "leave" ? last.viewport : viewport) - top;
			const follow = down && (Math.abs(previousEnd - top) < 1 || gap <= END_PX);
			reading.current = follow ? undefined : readingAt(box, posts.current);
		} else if (top === end && last.top === end && previousEnd > end && reading.current?.top === end) {
			// The viewport reached the reader without clamping a saved place that's still out of reach.
			reading.current = undefined;
		}
		if (source === "leave") return;
		if (moved || resized || source === "jump") last.up = false;
		const place = reading.current;
		if (place) {
			if (!moved && source === "layout") {
				restoreReading(box, posts.current, place);
				if (!place.anchor && place.top === box.scrollTop) reading.current = readingAt(box, posts.current);
			}
		} else if (source === "jump" || !last.measured || resized || (wasFollowing && top < last.top)) {
			// A token that did not move the end must not interrupt a scroll finishing near it.
			if (box.scrollTop !== end) box.scrollTop = content;
		}
		last.content = content;
		last.viewport = viewport;
		last.top = offset();
		// A short upward scroll or a temporarily clamped tab still owns its reading position. The
		// button depends on the actual gap, including when only the log or the viewport resized.
		if (place) setView(end - last.top <= END_PX ? "nearby" : "reading");
		else if (!wasFollowing) setView("following");
	}, []);
	useLayoutEffect(() => {
		// The tab can switch after a movement but before its scroll event.
		return () => {
			if (!tab) return;
			restore("leave");
			const place = reading.current;
			if (place) roomReadings.set(tab, place);
			else roomReadings.delete(tab);
		};
	}, [tab, restore]);
	const jump = () => {
		reading.current = undefined;
		setView("following");
		restore("jump");
	};
	// The room feed can confirm this send before the command returns. Only the first confirmation
	// owns the jump, and only in the view that sent it.
	const waiting = useRef<{ key: string; id: string; finish: (sent: boolean) => void } | null>(null);
	useLayoutEffect(() => {
		const request = waiting.current;
		if (!request) return;
		if (request.key !== key) waiting.current = null;
		else if (request.id === confirmedId) request.finish(true);
	}, [key, confirmedId]);
	const followPost = async (send: () => Promise<boolean>) => {
		if (useRoomDrafts.getState()[key]?.posting) return;
		restore("scroll");
		const { moves } = layout.current;
		const result = send();
		// postRoomDraft sets posting synchronously, before waiting for uploads.
		const id = useRoomDrafts.getState()[key]?.posting?.messageId;
		if (!id) return;
		const finish = (sent: boolean) => {
			if (waiting.current?.finish !== finish) return;
			waiting.current = null;
			if (!sent || !scroller.current) return;
			restore("scroll");
			if (layout.current.moves === moves) jump();
		};
		waiting.current = { key, id, finish };
		finish(await result);
	};
	// biome-ignore lint/correctness/useExhaustiveDependencies: the log mounts with the first post
	useLayoutEffect(() => {
		const box = scroller.current;
		if (!box || typeof ResizeObserver === "undefined") return;
		const resize = new ResizeObserver(() => {
			restore();
			layout.current.measured = box.clientHeight > 0;
		});
		resize.observe(box);
		if (posts.current) resize.observe(posts.current);
		return () => resize.disconnect();
	}, [empty, restore]);
	// A single gesture can reach zero as a new answer arrives. Distinguish that from a log
	// collapsing on tab return, but wait for actual movement before giving up the live edge.
	const startReading = (event: SyntheticEvent<HTMLDivElement>) => {
		const box = event.currentTarget;
		if (
			reading.current ||
			!layout.current.top ||
			event.defaultPrevented ||
			!gestureReachesTranscript(event.target, box, -1)
		)
			return;
		layout.current.measured = true;
		layout.current.up = true;
	};
	const touch = useRef<{ x: number; y: number } | undefined>(undefined);
	const scrollEvents: HTMLAttributes<HTMLDivElement> = {
		onScroll: () => restore("scroll"),
		onPointerDown(event) {
			// A scrollbar drag can coincide with the same reflow as a wheel or touch scroll.
			if (event.target === event.currentTarget && event.pointerType === "mouse") startReading(event);
		},
		onWheel(event) {
			if (event.deltaY < 0 && !event.ctrlKey) startReading(event);
		},
		onKeyDown(event) {
			if (!scrollKeyReachesTranscript(event)) return;
			if (["ArrowUp", "PageUp", "Home"].includes(event.key) || (event.key === " " && event.shiftKey))
				startReading(event);
		},
		onTouchStart(event) {
			const point = event.touches[0];
			touch.current = event.touches.length === 1 ? { x: point.clientX, y: point.clientY } : undefined;
		},
		onTouchMove(event) {
			const from = touch.current;
			const to = event.touches[0];
			if (from && event.touches.length === 1 && to.clientY - from.y > Math.abs(to.clientX - from.x))
				startReading(event);
		},
	};
	// All live rows share the same frame. A scroll can take ownership before it runs.
	const frame = useRef<number | null>(null);
	const grow = useCallback(() => {
		if (frame.current !== null) return;
		frame.current = requestAnimationFrame(() => {
			frame.current = null;
			if (!reading.current) restore();
		});
	}, [restore]);
	useLayoutEffect(
		() => () => {
			if (frame.current !== null) {
				if (typeof cancelAnimationFrame === "function") cancelAnimationFrame(frame.current);
				frame.current = null;
			}
		},
		[],
	);
	return { scroller, posts, view, restore, scrollEvents, jump, followPost, grow, saved };
}

function RoomChat({
	room,
	bots,
	everyone,
	members,
	answering,
}: {
	room: Room;
	bots: readonly Bot[];
	everyone: readonly Member[];
	members: readonly Bot[];
	answering: ReadonlySet<string>;
}) {
	const t = useT();
	const key = roomKey(room);
	const posting = useRoomDrafts(drafts => drafts[key]?.posting ?? null);
	const marks = useMentionMarks(everyone.map(member => member.name));
	const { id, device } = room;
	const mention = useCallback((name: string) => setRoomMention({ id, device }, name), [id, device]);
	const away = useRoomAway(room);
	const empty = room.messages.length === 0 && !posting;
	const confirmed =
		posting && room.messages.some(message => message.author === "owner" && message.id === posting.messageId);
	const { scroller, posts, view, restore, scrollEvents, jump, followPost, grow, saved } = useRoomScroll(
		key,
		empty,
		confirmed ? posting.messageId : undefined,
	);
	const runs = useMemberRuns(room, members, answering);
	const asking = runs.filter(({ run }) => run?.ask);
	const here = asking.flatMap(({ bot, tabId }) => (tabId !== undefined && !bot.device ? [{ bot, tabId }] : []));
	const elsewhere = asking.filter(({ bot, tabId }) => tabId === undefined || bot.device);
	const open = openRoomTurns(room);
	const mode = shownReplyMode(room.replyMode, everyone);
	const lead = mode.startsWith("bot:") ? mode.slice(4) : undefined;
	const opened = useOpened(room.messages, open);
	// biome-ignore lint/correctness/useExhaustiveDependencies: each of these grows the room
	useLayoutEffect(restore, [room.lastSeq, open.size, posting, asking.length, restore]);
	useSeenRoom(room, view === "following", away !== undefined);
	const pending = confirmed ? null : posting;
	return (
		<RoomMention.Provider value={mention}>
			<RoomActivity room={room} runs={runs} answering={answering} />
			<div className="flex min-h-0 flex-1 flex-col">
				<div className="relative flex min-h-0 flex-1 flex-col">
					<div
						className="omp-transcript-scroll min-h-0 flex-1 overflow-y-auto overscroll-contain py-4"
						data-bot-room-messages
						ref={scroller}
						{...scrollEvents}
					>
						{empty ? (
							<EmptyState icon={<UsersRound />} size="sm" title={t("bots.groups.emptyTitle")} />
						) : (
							<div
								className="omp-transcript-row flex flex-col gap-5 px-(--sc-column-pad)"
								ref={posts}
								role="log"
							>
								{room.messages.length > 0 && (
									<RoomHistory
										key={key}
										room={room}
										everyone={everyone}
										bots={bots}
										marks={marks}
										startsOpen={opened.startsOpen}
										scroller={scroller}
										saved={saved}
										following={view === "following"}
										restore={restore}
									/>
								)}
								{pending && (
									<OwnerPost marks={marks} pending={{ room, files: pending.files }} text={pending.text} />
								)}
								{[...open.values()].map(({ message, turn }) => (
									<RoomWorking
										bot={faceOf(everyone.find(member => member.id === turn.bot))}
										device={authorDevice(room, everyone, bots, turn.bot)}
										key={turn.bot}
										marks={marks}
										onGrow={view === "following" ? grow : undefined}
										onOpen={next => opened.setOpen(turn.bot, next)}
										onStop={
											away === undefined
												? () => stopRoom(room, t, turn.bot, turn.error ? message.seq : undefined)
												: undefined
										}
										open={opened.isOpen(turn.bot)}
										recipients={writingTo(turn.bot, message, room.messages, everyone, lead)}
										room={room}
										run={runs.find(({ bot }) => bot.id === turn.bot)?.run ?? null}
										ask={{ message, turn }}
									/>
								))}
							</div>
						)}
					</div>
					{/* Use the margin beside the reading column, or the avatar gutter in a narrow room. */}
					<JumpToLatest
						className="bottom-3 w-9 justify-center [&_.omp-jump-label]:hidden"
						style={{ left: "max(1.5rem, (100% - var(--sc-column-reading)) / 2 - 1.5rem)", paddingInline: 0 }}
						onClick={jump}
						pinned={view !== "reading"}
					/>
				</div>
				<div className="omp-composer-region relative shrink-0 bg-transparent pb-3">
					<div className="omp-composer-shell relative w-full">
						<RoomAsks asks={here} members={members} roomId={key} />
						{elsewhere.map(({ bot, path, run }) => (
							<div className="flex items-center gap-2 py-2 text-sc-sm" key={bot.id}>
								<StatusDot decorative tone="attention" />
								<BotAvatar bot={bot} size={18} />
								<span className="min-w-0 flex-1 truncate">
									{run?.ask === "approval"
										? t("bots.groups.needsApproval", { name: bot.name })
										: t("bots.groups.needsAnswer", { name: bot.name })}
								</span>
								{/* The chat that asks, whichever window or paired host runs it. */}
								<Button
									onClick={() =>
										void openBotChat(bot, path === bot.home ? null : (path ?? null)).catch(() => {})
									}
									size="sm"
									variant="secondary"
								>
									{t("bots.needs.open")}
								</Button>
							</div>
						))}
						{away !== undefined && (
							<p
								className="flex items-center gap-2 py-2 text-sc-sm text-(--sc-text-muted)"
								data-bot-room-away
								role="status"
							>
								<StatusDot decorative tone="neutral" />
								{t("bots.groups.away", { device: away })}
							</p>
						)}
						<RoomBox
							away={away}
							members={everyone}
							onPost={() => void followPost(() => postRoomDraft(room, t))}
							onStop={answering.size > 0 && away === undefined ? () => stopRoom(room, t) : undefined}
							room={room}
						/>
					</div>
				</div>
			</div>
		</RoomMention.Provider>
	);
}

// Keep the live rows in normal flow below history. Only useRoomScroll may move
// the viewport, including on mount and while earlier images change height.
const ROW_ESTIMATE = 88;
const ROW_GAP = 20;
const INITIAL_HEIGHT = 720;
const OVERSCAN = 8;
const tailStart = (count: number, height: number) => Math.max(0, count - Math.ceil(height / 56));
function RoomHistory({
	room,
	everyone,
	bots,
	marks,
	startsOpen,
	scroller,
	saved,
	following,
	restore,
}: {
	room: Room;
	everyone: readonly Member[];
	bots: readonly Bot[];
	marks: MarkdownMarks;
	startsOpen: (id: string) => boolean;
	scroller: RefObject<HTMLDivElement | null>;
	saved?: RoomReading;
	following: boolean;
	restore: () => void;
}) {
	const { messages } = room;
	const count = messages.length;
	const virtual = count > 24;
	const history = useRef<HTMLDivElement>(null);
	const [folds] = useState(() => new Map<string, boolean>());
	// A turn update replaces its post object. Keep choices until the post leaves history.
	useEffect(() => {
		if (!folds.size) return;
		const retained = new Set(messages.map(message => message.id));
		for (const id of folds.keys()) if (!retained.has(id)) folds.delete(id);
	}, [folds, messages]);
	const getItemKey = useCallback((i: number) => messages[i].id, [messages]);
	const rangeExtractor = useCallback(
		(range: Range) => {
			if (!following) return defaultRangeExtractor(range);
			// A live answer below history can fill the viewport. Keep the measured range
			// and its overscan, capping it to the last screen while a jump catches up.
			const height = scroller.current?.clientHeight || INITIAL_HEIGHT;
			return defaultRangeExtractor({
				...range,
				startIndex: Math.max(range.startIndex, tailStart(count, height)),
				endIndex: count - 1,
			});
		},
		[following, count, scroller],
	);
	const list = useVirtualizer<HTMLDivElement, HTMLDivElement>({
		count,
		enabled: virtual,
		// Keep the same post mounted when the host trims or reseeds the front of the log.
		// useRoomScroll still owns the DOM write, using the post's actual position.
		anchorTo: "end",
		// The parent ref attaches after this child's first layout effect.
		getScrollElement: () =>
			scroller.current ?? history.current?.closest<HTMLDivElement>("[data-bot-room-messages]") ?? null,
		getItemKey,
		estimateSize: () => ROW_ESTIMATE,
		gap: ROW_GAP,
		overscan: OVERSCAN,
		initialRect: { width: 0, height: INITIAL_HEIGHT },
		initialOffset: () => {
			// A short room can cross the virtualization threshold while the reader is partway up.
			const top = scroller.current?.scrollTop ?? 0;
			if (top > 0) return top;
			const index = saved?.anchor && messages.findIndex(message => String(message.seq) === saved.anchor?.post);
			return typeof index === "number" && index >= 0 ? index * (ROW_ESTIMATE + ROW_GAP) : (saved?.top ?? 0);
		},
		rangeExtractor,
		scrollToFn: () => {},
		useFlushSync: false,
		measureElement: (node, entry, instance) =>
			entry?.borderBoxSize?.[0]?.blockSize ||
			node.offsetHeight ||
			instance.measurementsCache[instance.indexFromElement(node)]?.size ||
			ROW_ESTIMATE,
	});
	list.shouldAdjustScrollPositionOnItemSizeChange = () => false;
	const rows = virtual ? list.getVirtualItems() : [];
	const first = rows[0];
	const last = rows.at(-1);
	const start = first?.index ?? (virtual ? Math.max(0, tailStart(count, INITIAL_HEIGHT) - OVERSCAN) : 0);
	const end = last ? last.index + 1 : count;
	const before = first?.start ?? start * (ROW_ESTIMATE + ROW_GAP);
	const after = last ? Math.max(0, list.getTotalSize() - last.end) : 0;
	// biome-ignore lint/correctness/useExhaustiveDependencies: moving the window can replace estimates with measured rows
	useLayoutEffect(() => {
		if (virtual) restore();
	}, [virtual, restore, before, after, start, end]);
	return (
		<div ref={history} className="flex flex-col gap-5" style={{ paddingTop: before, paddingBottom: after }}>
			{messages.slice(start, end).map((message, i) => (
				<div key={message.id} data-index={start + i} ref={virtual ? list.measureElement : undefined}>
					<RoomPost
						roomId={room.id}
						folds={folds}
						authorOn={authorDevice(room, everyone, bots, message.author)}
						device={room.device}
						marks={marks}
						members={everyone}
						message={message}
						startOpen={startsOpen(message.id)}
					/>
				</div>
			))}
		</div>
	);
}

/** The owner's words and files; `pending`: a post still on its way, with the files it waits for. */
function OwnerPost({
	text,
	marks,
	files = [],
	device = undefined,
	pending,
	at,
}: {
	text: string;
	files?: readonly RoomFile[];
	/** The paired computer that keeps the group's files. */
	device?: string;
	pending?: { room: RoomRef; files: readonly RoomDraftFile[] };
	marks: MarkdownMarks;
	at?: string;
}) {
	const t = useT();
	return (
		<div
			className={`omp-user-bubble omp-user-text relative ml-auto min-w-0 rounded-(--sc-radius-xl) px-3.5 py-2.5 text-sc-lg text-(--sc-text) ${pending ? "opacity-60" : ""}`}
			data-bot-room-sending={pending ? true : undefined}
			title={at ? formatClock(at) : undefined}
		>
			<span className="sr-only">{t("bots.items.activity.you")}</span>
			{text && <MarkdownRenderer content={text} marks={marks} userText />}
			{pending && (
				<RoomDraftFiles
					device={pending.room.device}
					files={pending.files}
					focusField={() => {}}
					onRemove={id => removeRoomFile(pending.room, id)}
					posting
				/>
			)}
			{files.length > 0 && (
				<RoomFilesScope device={device}>
					<div aria-label={t("chat.promptFiles")} className="omp-prompt-files" data-bot-room-files role="group">
						{files.map(file => (
							<FileCard key={file.path} label={file.name} path={file.path} />
						))}
					</div>
				</RoomFilesScope>
			)}
		</div>
	);
}

/** The ends of a turn a post names. One that had nothing to add (`passed`) is not told (owner, #1041). */
const TURN_KEY = { stopped: "stopped", failed: "failed" } as const;

/** Keep the preview's text and mention chips without mounting images, figures or players. */
function wordsOnly(marks?: MarkdownMarks): MarkdownMarks {
	return {
		...marks,
		key: `room-words:${marks?.key ?? ""}`,
		components: {
			...marks?.components,
			p: "p",
			img: ({ alt }) => alt ?? null,
			audio: () => null,
			video: () => null,
			pre: "pre",
		},
	};
}

/** One post, including every surface in its original position. Saved cards cannot answer a live form. */
function PostBody({
	message,
	marks,
	device,
	fold,
	remember,
	startOpen,
}: {
	message: RoomMessage;
	marks: MarkdownMarks;
	device?: string;
	fold: boolean;
	remember: (open: boolean) => void;
	startOpen: boolean;
}) {
	const t = useT();
	// Relay words were addressed outside this room. Never resolve their paths on a member's computer.
	const parts = message.relay ? [] : roomParts(message);
	const body = message.relay ? (
		<DocumentMarkdown content={message.text} marks={wordsOnly()} />
	) : (
		parts.map(({ at, text, cards }, index) => {
			const surface = cards && (
				<PanelErrorBoundary>
					<A2uiSurface className="mt-1.5" inert messages={cards} />
				</PanelErrorBoundary>
			);
			return (
				<Fragment key={at}>
					{text.trim() && (
						<div className={index ? "omp-room-text mt-2" : "omp-room-text"}>
							<MarkdownRenderer content={text} marks={marks} />
						</div>
					)}
					{surface && message.uiInRoom ? (
						<RoomFilesScope device={device} imagesOnly>
							{surface}
						</RoomFilesScope>
					) : (
						surface
					)}
				</Fragment>
			);
		})
	);
	if (!fold) return body;
	const attached =
		!message.relay && (parts.some(part => part.cards) || /!\[|<(?:img|audio|video)\b/i.test(message.text));
	return (
		<RoomFold
			startOpen={startOpen}
			text={message.text}
			remember={remember}
			preview={
				attached ? (
					message.text.trim() ? (
						<DocumentMarkdown content={message.text} marks={wordsOnly(marks)} />
					) : (
						t("bots.groups.sharedCard")
					)
				) : undefined
			}
		>
			{body}
		</RoomFold>
	);
}

/** One of up to 200 posts. A room update draws only the posts that changed. */
const RoomPost = memo(
	function RoomPost({
		roomId,
		folds,
		message,
		members,
		marks,
		device,
		authorOn,
		startOpen,
	}: {
		roomId: string;
		folds: Map<string, boolean>;
		message: RoomMessage;
		members: readonly Member[];
		marks: MarkdownMarks;
		/** The paired computer that keeps the group. */
		device: string | undefined;
		/** The paired computer the bot that wrote it is on. */
		authorOn: string | undefined;
		/** Read once, as the post is first drawn. */
		startOpen: boolean;
	}) {
		const t = useT();
		const bot = faceOf(members.find(member => member.id === message.author));
		const name = (turn: RoomTurn) => members.find(member => member.id === turn.bot)?.name ?? turn.name;
		const ended = message.turns.filter(turn => turn.state in TURN_KEY);
		const owner = message.author === "owner";
		const relay = message.relay && relayLabel(message.relay, t);
		const asked = message.relay ? null : askedBy(message, members);
		const fold = !asked || amongBots(message, members, asked);
		return (
			<article
				className="flex flex-col gap-1.5"
				data-bot-room-author={owner ? "owner" : "bot"}
				data-bot-room-post={message.seq}
			>
				{owner ? (
					<OwnerPost
						at={message.at}
						device={device}
						files={message.attachments}
						marks={marks}
						text={message.text}
					/>
				) : (
					<div className="flex gap-2.5">
						{bot ? (
							<BotAvatar bot={bot} className="mt-0.5" size={24} />
						) : (
							<span
								aria-hidden
								className="mt-0.5 block size-6 shrink-0 rounded-full border border-(--sc-line)"
							/>
						)}
						<div className="min-w-0 flex-1">
							<p className="flex items-baseline gap-1.5 text-sc-sm">
								<span className={`${HEAD_NAME} truncate font-semibold`}>{bot?.name ?? message.name}</span>
								{message.relay && (
									<span
										className={`${HEAD_NAME} truncate text-(--sc-text-muted)`}
										data-bot-room-relay={message.relay.direction}
										title={relay}
									>
										{relay}
									</span>
								)}
								{asked && <RoomTo to={asked} />}
								<span
									className="shrink-0 whitespace-nowrap text-sc-xs text-(--sc-text-subtle)"
									title={formatClock(message.at)}
								>
									{formatTimeAgo(message.at)}
								</span>
							</p>
							<BotFilesScope bot={message.author} device={authorOn}>
								<PostBody
									message={message}
									marks={marks}
									device={device}
									fold={fold}
									startOpen={folds.get(message.id) ?? startOpen}
									remember={open => folds.set(message.id, open)}
								/>
							</BotFilesScope>
						</div>
					</div>
				)}
				{ended.length > 0 && (
					<ul
						className={`flex flex-wrap gap-x-3 gap-y-0.5 text-sc-xs text-(--sc-text-muted) ${owner ? "justify-end" : "pl-8.5"}`}
						data-bot-room-turns
					>
						{ended.map(turn => (
							<li data-bot-room-turn={turn.state} key={turn.bot}>
								<span className="font-medium">{name(turn)}</span>{" "}
								<span className={turn.state === "failed" ? "text-(--sc-danger)" : undefined}>
									{turnError(t, turn, authorDevice({ id: roomId, device }, members, [], turn.bot)) ??
										t(`bots.groups.turn.${TURN_KEY[turn.state as keyof typeof TURN_KEY]}`)}
								</span>
								{turn.state === "failed" &&
									turn.retryable &&
									members.some(member => member.id === turn.bot) && (
										<Button
											className="ml-1"
											size="sm"
											variant="secondary"
											aria-label={t("bots.groups.turn.retryFor", { name: name(turn) })}
											onClick={() =>
												void useBotsStore
													.getState()
													.command({
														action: "roomRetry",
														id: roomId,
														device,
														seq: message.seq,
														bot: turn.bot,
													})
													.catch(toastFailure(t("bots.groups.postFailed")))
											}
										>
											{t("bots.groups.turn.retry")}
										</Button>
									)}
							</li>
						))}
					</ul>
				)}
			</article>
		);
	},
	(before, after) =>
		before.roomId === after.roomId &&
		before.device === after.device &&
		before.authorOn === after.authorOn &&
		before.members === after.members &&
		before.marks === after.marks &&
		(before.message === after.message || JSON.stringify(before.message) === JSON.stringify(after.message)),
);

/** A member still answering: its face, what it does, the words so far and its own Stop. */
function RoomWorking({
	ask,
	bot,
	device,
	room,
	marks,
	run,
	recipients,
	open,
	onGrow,
	onOpen,
	onStop,
}: {
	ask: OpenAsk;
	bot: ReturnType<typeof faceOf>;
	/** The paired computer the bot is on. */
	device: string | undefined;
	room: RoomRef;
	marks: MarkdownMarks;
	run: MemberRun["run"];
	/** The bots its words are for; none: they are for the owner. */
	recipients: (text: string) => Recipients;
	/** Its words to other bots are shown whole. */
	open: boolean;
	/** Follow this answer while the reader is at the end. */
	onGrow?: () => void;
	onOpen: (open: boolean) => void;
	/** Absent while the computer that keeps the group is away. */
	onStop?: () => void;
}) {
	const t = useT();
	const { turn } = ask;
	const row = useLiveRoom(room, rows => rows[turn.bot]);
	const blocked = turnError(t, turn, device);
	const working = !blocked && memberRunning(row, run);
	const live = working ? row : undefined;
	// Mounting, thinking and replacing text can all change the row without adding a character.
	useLayoutEffect(() => {
		onGrow?.();
	});
	// The next delta's offset counts the original text, including any hidden marker.
	const text = withoutNoReplyTail(live?.text ?? "", true);
	const to = recipients(text);
	const name = bot?.name ?? turn.name;
	const words = text ? (
		<BotFilesScope bot={turn.bot} device={device}>
			<div className="omp-room-text">
				<RoomStream text={text} marks={marks} />
			</div>
		</BotFilesScope>
	) : null;
	return (
		<article className="flex gap-2.5" data-bot-room-live={turn.bot} data-phase={live?.phase}>
			{bot && (
				<BotAvatar bot={bot} className="mt-0.5" mark={run?.ask ? "needsYou" : null} size={24} working={working} />
			)}
			<div className="min-w-0 flex-1">
				<div className="flex items-center gap-1.5 text-sc-sm">
					<span className={`${HEAD_NAME} truncate font-semibold`}>{name}</span>
					{words && <RoomTo to={to} />}
					{working && <WorkingArc state="turn" />}
					{!blocked && (working || run?.ask || !turn.delivered) && (
						<span
							className="min-w-0 max-w-max flex-1 truncate text-sc-xs text-(--sc-text-muted)"
							data-bot-room-doing
						>
							<LiveText state={live && !run?.ask ? "turn" : null} text={memberDoing(t, live, run, ask)} />
						</span>
					)}
					{onStop &&
						(blocked ? (
							<Button
								className="ml-auto"
								size="sm"
								variant="ghost"
								aria-label={t("bots.groups.turn.cancelFor", { name })}
								onClick={onStop}
							>
								{t("bots.groups.turn.cancel")}
							</Button>
						) : (
							<IconButton
								className="ml-auto"
								icon={<Square />}
								label={t("bots.groups.stopOne", { name })}
								onClick={onStop}
								size="sm"
							/>
						))}
				</div>
				{blocked && (
					<p className="text-sc-sm text-(--sc-text-muted)" role="status">
						{blocked}
					</p>
				)}
				{text && to.bots.length > 0 ? (
					<RoomWriting onToggle={() => onOpen(!open)} open={open} text={text}>
						{words}
					</RoomWriting>
				) : (
					words
				)}
			</div>
		</article>
	);
}

function RoomStream({ text, marks }: { text: string; marks: MarkdownMarks }) {
	const { blocks, tail, mathOpen } = useMemo(() => segmentStreamingMarkdown(text), [text]);
	const content = mathOpen ? tail : renderableTail(tail);
	return (
		<div className="omp-streaming">
			{blocks.map(block => (
				<div className="omp-streaming-block" key={block.end}>
					<MarkdownRenderer content={block.content} marks={marks} />
				</div>
			))}
			{content.trim() && (
				<div className={mathOpen ? "omp-streaming-tail" : "omp-streaming-block"}>
					{mathOpen ? content : <MarkdownRenderer content={content} marks={marks} streaming />}
				</div>
			)}
		</div>
	);
}
