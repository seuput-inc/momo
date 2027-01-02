/**
 * Bots and their items (Orca's local-first bot model on stock omp sessions; the owner's decision, 25 Nov 2026,
 * reversing the bot's removal in 0a5d4f0d7). A bot is a folder on this computer (`~/.momo/bots/<slug>` unless the
 * owner picks one, `momo-paths.ts`) with one Home chat on its host. Older chat records remain addressable.
 * `SOUL.md` in the folder says who it is (the bot writes it on its first run); `MEMORY.md`
 * there is what it remembers. Items are what a bot works on for its owner and what it needs from them; a group is
 * bots the owner put together, talking with the owner in the group's room. The core's agent control holds all of it
 * (`native/momo/crates/agentctl/src/agentctl`); this file is the contract main, the renderer and the tests share.
 *
 * Dependency-free (types aside).
 */
import type { BotAppearance } from "./bot-avatar";
import type { BotDecisionTrace } from "./bot-decision-trace";
import type { BotFoldersApi } from "./bot-folders";
import type { IpcAgentBackendId } from "./ipc-types";
import type { ItemsV2Reply, ItemsV2Request } from "./items-v2";
import type { SpeedMode } from "./orchestration";
import type { ModelRolesResult } from "./rpc-types";
import type { ScheduleEvent, ScheduleFrequency } from "./schedules";
import type { HubSkill, SkillHubAnswer, SkillHubParams, SkillPreview } from "./skills-hub";
import type { ApprovalMode } from "./tool-approval";

export {
	isLeftover,
	isMarkerDressing,
	isQuietResult,
	markerStartOnLine,
	NO_REPLY,
	pendingQuietRetry,
} from "../../resources/gui-bridge/modes/quiet-result";

/**
 * Whether this build has bots: the registry and a way to make the first one (`momo_bot create`, the `momo bot`
 * CLI). The Bots navigation row and page (orca-look-shell) show only while it is true.
 */
export const BOTS_AVAILABLE = true;
export const BOTS_COMMAND = "bots:command";
export const BOTS_STATE = "bots:state";
export const ITEMS_V2_QUERY = "bots:itemsV2";
export const ITEMS_V2_CHANGE = "bots:itemsChange";
export const ITEMS_V2_CHANGED = "bots:itemsV2Changed";
export const ROOM_LIVE = "bots:roomLive";
export interface ItemsV2Change {
	device: string | null;
	reseed: boolean;
	/** Echo once on the automatic delta read this notification triggered, outside the peer query. */
	notice?: string;
}

/** Days an open item may go untouched before it reads as stale, unless the bot says otherwise. */
export const ITEM_STALE_DAYS = 7;
/** Days a closed item stays in the state after it closed. */
export const ITEM_CLOSED_KEPT_DAYS = 7;
/** The model for a bot's Home is its own pick or its group's, else its computer's coordinator (core `room_model.rs`). */
export interface BotRuns {
	backend?: IpcAgentBackendId;
	modelId: string;
	subProvider?: string;
	effort?: string;
}

export interface Bot extends Partial<BotAppearance> {
	id: string;
	/** Read-time capability of this bot's host: itemBatch records the command and its result. */
	itemReceipts?: true;
	name: string;
	/** Absolute folder its chats run in. */
	folder: string;
	/** The registered Home session (null until first use). */
	home: string | null;
	/** This computer's first chat started from Bots. A shortcut, never a runtime identity. */
	chatHome?: string;
	/** Registered sessions, including historical records and room chats, oldest first. */
	sessions: string[];
	/** Previous chat IDs mapped by the owning host to the currently registered ID after a handoff. */
	sessionAliases?: Record<string, string>;
	/** Those of its chats that answer a group's room, here or on a paired device. */
	roomChats?: string[];
	/** Verified native titles keyed by the owning host's registered chat IDs. */
	sessionTitles?: Record<string, string>;
	/** A paused bot is woken by nothing: its mail is held until it is resumed, sends to it are refused. */
	paused: boolean;
	/** `--model` selector for Home and its routines. Null uses omp's default. */
	model: string | null;
	/** Absent when its computer has no default, or an older Momo (then `model` alone says). */
	runs?: BotRuns;
	/** Its routines run every tool without asking (`--yolo`); a chat still asks as any session does. */
	autoApprove: boolean;
	/** The approval mode its chats start in (stock's `--approval-mode`); null starts them as any chat. Owner-only. */
	chatApproval?: ApprovalMode | null;
	/** Device grants for protected operations such as reading bot files and group transfers. */
	reach: string[];
	/** True extends those grants to every paired computer. Messaging is always allowed between paired computers. */
	allPaired?: boolean;
	/** Old owner snapshots may include a pending request. No user action is required. */
	legacyPeerRequest?: string;
	/** Days an open item goes untouched before it reads as stale; null = never. */
	staleDays: number | null;
	/** Sessions its chats opened or were handed, oldest first (absent in a state from before them). */
	workers?: BotWorker[];
	/** Saved and live worker links on a paired host; worker activity and launch details stay there. */
	workerLinks?: { session: string; openedBySession: string; tabId?: string }[];
	/** Project folders whose skills its chats load besides its own. */
	skillProjects?: string[];
	/**
	 * The host MCP servers (names in this computer's MCP config) its chats may use; null or absent = every one. Absent
	 * from a paired host's bot, whose settings read it there (`BotAccess`).
	 */
	hostMcp?: string[] | null;
	/** The flags its chats start with (`--approval-mode`, a `--config` overlay); main adds them to every spawn. */
	launch?: string[];
	/** The first paragraph of its SOUL.md that is not a heading, about 120 characters: what it is for. */
	specialty?: string;
	createdAt: string;
	/** The newest item event the owner had seen when they last opened its Items tab (`itemsOpened`). */
	itemsSeen?: number;
	/** A paired host's bot (its device id), as this computer's views list it; absent = this computer's own. */
	device?: string;
	/** Its first run lasts: its home chat is sent the kickoff and carries the first-run rules until the owner's first
	 *  turn there ends (the core's `bot_first_run.rs`). */
	firstRun?: boolean;
	peerPending?: "home" | "kickoff" | "limit";
	/** The kickoffs sent to its home chat (their mail ids), oldest first. */
	kickoffs?: string[];
	/** The newest kickoff's turn ended without a word: its page offers Try again. */
	kickoffSilent?: boolean;
}

/** Live activity of a running worker, read once on its host (`botHome`, #140). */
export interface BotWorkerLive {
	usageTotal?: number;
	tokensPerSecond?: number;
	estimatedRate?: boolean;
	/** The tool its running turn calls now, else the last it called; absent before the first. */
	tool?: string;
	/** What that call works on, in a few words. */
	detail?: string;
	/** Current turn phase (`thinking`, `responding`, `tool_running`, `compacting`, `awaiting_approval`, `rate_limited`, `starting`, `cancelling`). */
	phase?: string;
	/** What the worker runs on: `provider/id`. */
	model?: string;
	/** Active serving tier, omitted for standard speed and by older hosts. */
	speed?: SpeedMode;
	/** Plan progress (`"done/total"`) from the worker's `todoPhases`. */
	progress?: string;
	/** How long its turn has run (ms, by its host's clock). */
	elapsed?: number;
}

/** Mirrors WorkerOrigin in agentctl/journal/bots.rs. */
export const BOT_WORKER_ORIGINS = ["opened", "handed", "observed"] as const;
export const WORKER_STARTS = ["starting", "queued"] as const;
export type WorkerStartup = (typeof WORKER_STARTS)[number];

/** One session linked to a bot's chat and what its tab does now. */
export interface BotWorker {
	/** Its session file, else its tab id until it has one. */
	session: string;
	device?: string;
	/** Missing from older records. Observing a parent link does not prove who created the session. */
	origin?: (typeof BOT_WORKER_ORIGINS)[number];
	/** The opening chat's saved file on the bot's host; absent from older records. */
	openedBySession?: string;
	title: string;
	cwd: string;
	/** Its worktree's branch. */
	branch: string | null;
	/** Its worktree's path on the bot's host, when running in a worktree. */
	worktree?: string | null;
	/** When the bot was first seen with it (ISO). */
	since: string;
	state: "working" | "idle" | "closed";
	startup?: WorkerStartup;
	/** The tab holding it on the bot's host, while one does. */
	tabId?: string;
	/** The host opened this tab for a one-off lookup. Older hosts omit it. */
	throwaway?: boolean;
	/** The newest bot item linked to this worker, resolved on the bot's host. */
	itemId?: string;
	itemNumber?: number;
	itemTitle?: string;
	/** That item's reservation is this worker's: the item is its work, whoever else the item links. Absent from older hosts. */
	holdsItem?: true;
	/** The assignment itself is a review. */
	reviewer?: true;
	/** Live turn activity while running, populated by `botHome`. */
	live?: BotWorkerLive;
}

/** One worker among a bot's: the same session path on another computer is another session. */
export function workerKey(worker: Pick<BotWorker, "session" | "device">): string {
	return worker.device ? `${worker.device}\0${worker.session}` : worker.session;
}

/**
 * The workers an item's session link means. A link names a tab, which is one worker's, or a path and no computer. Of
 * two computers' sessions at one path it means the one that holds the item (any item, when `item` is left out), else
 * the one on the bot's own computer; when neither says, it means nobody's, since a guess would give one computer's
 * work to the other's row. The host reads a link the same way (`bot_session_items`).
 */
export function linkedWorkerIndex<W extends BotWorker>(workers: readonly W[]) {
	const byPath = new Map<string, W[]>();
	const byTab = new Map<string, W>();
	for (const worker of workers) {
		const known = byPath.get(worker.session);
		if (known) known.push(worker);
		else byPath.set(worker.session, [worker]);
		if (worker.tabId) byTab.set(worker.tabId, worker);
	}
	return (ref: string, item?: string): readonly W[] => {
		const tab = byTab.get(ref);
		if (tab) return [tab];
		const found = byPath.get(ref) ?? [];
		if (found.every(worker => worker.device === found[0].device)) return found;
		const holder = found.find(worker => worker.holdsItem && (item === undefined || worker.itemId === item));
		return found.filter(worker => worker.device === holder?.device);
	};
}

/** The longest purpose a new bot is given (Orca's `BOT_PURPOSE_MAX_LENGTH`; the core refuses a longer one). */
export const BOT_PURPOSE_MAX = 200;
/** Prefix for a host refusal after its durable lookup confirmed there is no bot for this create. */
export const BOT_CREATE_REFUSED = "[bot_create_refused] ";
export const ITEM_STATUSES = ["planned", "working", "waiting", "needs_you", "done", "canceled"] as const;
export const ITEM_STAGES = ["review", "merge"] as const;
export const ITEM_LANDINGS = ["pending", "unpublished", "published", "merged", "none", "unknown"] as const;
export const ITEM_WORKER_PRESENCE = ["idle", "missing", "notStarted"] as const;
/** `waiting`: on something outside the bot and its owner; `needs_you`: on the owner's answer. */
export type ItemStatus = (typeof ITEM_STATUSES)[number];
export const ITEM_OPEN_STATUSES: readonly ItemStatus[] = ["planned", "working", "waiting", "needs_you"];

/** A picture shown with a question: its file's name and the copy its bot's computer keeps (`momo-image:<sha256>`). */
export interface ItemImage {
	name: string;
	url: string;
}

export interface ItemDecision {
	question: string;
	options: string[];
	recommended?: number;
	/** The owner may pick several of its options. */
	multi?: boolean;
	images?: ItemImage[];
}

export interface ItemQuestion {
	/** The bot's words: the question itself, or with `decisions` the words around them. */
	text: string;
	/** Quick answers the owner can pick (may be empty: then only a written answer). */
	options: string[];
	/** Index into `options` the bot recommends. */
	recommended?: number;
	/** The event that asked it: an answer names it, so one to a question the bot has since replaced is refused. */
	id?: number;
	/** Several questions asked at once (at most `ITEM_DECISIONS_MAX`), answered together. */
	decisions?: ItemDecision[];
	/** Pictures shown with `text`. */
	images?: ItemImage[];
}

/** Questions one ask holds, at most. */
export const ITEM_DECISIONS_MAX = 5;
/** What a Waiting item waits on, at most: one line. */
export const ITEM_WAIT_MAX = 200;
/** A comment or an answer, at most. */
export const ITEM_TEXT_MAX = 8_000;

export const ITEM_LINK_KINDS = ["session", "pr", "url", "file", "schedule"] as const;
export type ItemLinkKind = (typeof ITEM_LINK_KINDS)[number];
export const ITEM_LINK_STATES = ["working", "waiting", "done", "failed", "stopped", "gone"] as const;
/** Sessions one `itemsLinked` request may name. */
export const ITEMS_LINKED_MAX = 128;

export interface ItemLink {
	kind: ItemLinkKind;
	/** A session file, a URL, an absolute path or a schedule id. */
	ref: string;
	title?: string;
	/** A linked session's state as read now (sessions only). */
	state?: (typeof ITEM_LINK_STATES)[number];
}

export const ITEM_EVIDENCE_SOURCES = ["worker", "review", "check"] as const;
export const ITEM_EVIDENCE_STATUSES = ["passed", "failed", "unknown", "stale"] as const;

/** Status is the host's current verdict. The original report can still say passed after its inputs changed. */
export interface ItemEvidence {
	report: string;
	source: (typeof ITEM_EVIDENCE_SOURCES)[number];
	command: string;
	status: (typeof ITEM_EVIDENCE_STATUSES)[number];
	generation: number;
	passed?: boolean;
	fingerprint?: string;
	doneMeans?: string;
	run?: string;
}

export const ITEM_EVENT_ACTORS = ["bot", "owner"] as const;
export const ITEM_EVENT_KINDS = [
	"made",
	"edited",
	"status",
	"commented",
	"asked",
	"answered",
	"withdrawn",
	"self_decided",
	"linked",
	"snoozed",
	"unsnoozed",
	"worker",
] as const;

export interface ItemEvent {
	/** Counted across all items: what an item's question, an answer and a bot's seen mark name. */
	id: number;
	at: string;
	actor: (typeof ITEM_EVENT_ACTORS)[number];
	kind: (typeof ITEM_EVENT_KINDS)[number];
	/** A comment's, an ask's or an answer's words; a status's new status; a link's ref; a snooze's time; `made`: its status. */
	text?: string;
	/** `status`: the status it left, and why (what it waits on, a close note). */
	from?: string;
	note?: string;
	/** `edited`: the field and its words before and after. */
	field?: "title" | "description" | "doneMeans";
	before?: string;
	after?: string;
	/** An owner comment's or answer's request id: the same request again changes nothing. */
	request?: string;
	/** The original ask for an owner answer, withdrawal, or bot decision. */
	question?: number;
	/** `unsnoozed`: a question or a close ended it before its time. */
	early?: boolean;
	/** `worker`: the report ID linking this event to the item's checks. */
	report?: string;
	/** The linked session and how it ended (`done`, `blocked`). `text` is the report's first line. */
	link?: string;
	state?: string;
}

/** Older hosts send review evidence only on full items. The last verdict supersedes earlier passes. */
export function reviewPassed(item: { reviewPassed?: true; evidence?: ItemEvidence[] }): boolean {
	return item.reviewPassed ?? item.evidence?.findLast(row => row.source === "review")?.status === "passed";
}

export interface Item {
	/** On a detail, the host's current assignment. Null means none. Older hosts omit it. */
	holderSession?: string | null;
	/** Activity across all workers, including sessions omitted from the header. */
	live?: true;
	workerDone?: true;
	/** Host observations for display. Omitted counts are unknown, never zero. */
	landing?: (typeof ITEM_LANDINGS)[number];
	activeWorkers?: number;
	workerPresence?: (typeof ITEM_WORKER_PRESENCE)[number];
	/** Last recorded total across the item's linked worker sessions. */
	usageTotal?: number;
	startup?: WorkerStartup;
	reviewPassed?: true;
	/** Explicit bot choice. Older boards see a working item and ignore this field. */
	stage?: (typeof ITEM_STAGES)[number];
	id: string;
	bot: string;
	/** Per bot, from 1. */
	number: number;
	/** The bot chat it belongs to (a session file): the owner's changes are mailed there. */
	session: string;
	title: string;
	description?: string;
	/** What "done" means for it. */
	doneMeans?: string;
	evidence?: ItemEvidence[];
	status: ItemStatus;
	/** Set while `status` is `needs_you`. */
	question?: ItemQuestion;
	/** What a `waiting` item waits on, and until when if known. */
	wait?: { text: string; until?: string; at?: string };
	links: ItemLink[];
	/** Hidden from the board until then. */
	snoozedUntil?: string;
	/** The item of the same bot this one waits for (its id): its worker starts once that one is done. */
	after?: string;
	/** That item's number, when it is on the board. */
	afterNumber?: number;
	createdAt: string;
	updatedAt: string;
	closedAt?: string;
	closeNote?: string;
	/** Newest last, capped. */
	events: ItemEvent[];
	/** Raised by every change; a change's mail is named by it, so a repeat is delivered once. */
	version: number;
	/** Read-time: open and untouched for its bot's `staleDays`. */
	stale?: boolean;
	/** Read-time: every live session it links waits for a usage limit; the earliest reset (ISO). */
	limitUntil?: string;
	/** Read-time: the project its work runs in, by the name the sidebar shows; absent without one. */
	project?: string;
	/** That project's folder and the paired computer that has it (absent: the item's own), for its picture. */
	projectFolder?: string;
	projectDevice?: string;
	/** A paired host's item (its device id), as this computer's views list it; absent = this computer's own. */
	device?: string;
}

/** A native owner's exact choice. Keys and values are bot ids, never display names. */
export interface RoomTransferPlan {
	/** These local bots keep their IDs and move with the group. */
	moveBots?: string[];
	projects?: Record<string, string | null>;
	/** Source id to existing target member id. Both ids remain distinct in history. */
	roles?: Record<string, string>;
	/** Refuse if any of these exact members is no longer paused. */
	paused: string[];
	id: string;
	target: string;
	mapping: Record<string, string>;
	leader: string;
	/** Destination groups allowed to release just the mapped members. */
	release: string[];
}

export type RoomTransferRequest =
	| { action: "roomTransfer"; step: "status" | "approval" }
	| { action: "roomTransfer"; step: "approve" | "deny"; token: string }
	| { action: "roomTransfer"; step: "archive"; id: string }
	| ({ action: "roomTransfer"; step: "preview" | "commit" | "resume" | "abort"; token?: string } & RoomTransferPlan);

export interface RoomTransferResult {
	projects?: string[];
	schedules?: { bot: string; id: string; nextMs: number | null }[];
	conversations?: {
		homeReason?: "notSet" | "unverified" | null;
		bot: string;
		name: string;
		chats: {
			key: string;
			kind: "home" | "room" | "other";
			provider: string | null;
			open: boolean;
			unavailable: boolean;
		}[];
	}[];
	phase: "preview" | "pending" | "moved" | "aborted";
	token: string;
	warnings: string[];
	blockers: string[];
}

/** A source-desktop decision. The agent may request it but never submit the owner's answer. */
export interface RoomApproval extends RoomTransferPlan {
	source: "local";
	name: string;
	token: string;
	ready: boolean;
	expiresAt: number;
	moveBots: string[];
	moving: { id: string; name: string }[];
	remoteMembers: { id: string; name: string; device: string }[];
	workers: {
		bot: string;
		item: string;
		number: number;
		device: string | null;
		generation: number;
		version: number;
		review: boolean;
	}[];
	warnings: string[];
	blockers: string[];
	schedules: NonNullable<RoomTransferResult["schedules"]>;
}

export interface BotsState {
	bots: Bot[];
	/** Open items, and closed ones for `ITEM_CLOSED_KEPT_DAYS`. */
	items: Item[];
	/** The bot groups and their rooms (absent in a state read before groups). */
	rooms?: Room[];
	/** `roomCreate`'s reply only: the group made, on whichever computer it was. */
	madeRoom?: Pick<Room, "id" | "device">;
	/** Only present on a reply to the native owner's transfer command. */
	roomTransfer?: RoomTransferResult;
	roomApproval?: RoomApproval;
	roomArchive?: {
		source: string;
		mapping: Record<string, string>;
		boards: {
			sourceBot: string;
			targetBot: string;
			paused: boolean;
			targetPaused?: boolean;
			items: {
				sourceItem: string;
				number: number;
				title: string;
				status: string;
				description?: string | null;
				doneMeans?: string | null;
				handoff?: "paused" | "askAgain" | "reviewWait" | "newAssignment" | null;
				after?: string | null;
				wait?: string | null;
				question?: string | null;
				links?: { kind: string; title: string | null }[];
				events: Record<string, unknown>[];
			}[];
			chats: {
				kind: "home" | "room" | "other";
				messages: { role: "user" | "assistant" | "report"; text: string; at: number | null }[];
			}[];
		}[];
		questions: Record<string, unknown>[];
	};
	roomTransfers?: (RoomTransferPlan & { name: string; token: string; sealed?: boolean })[];
	/** `roomModel`'s reply only: the members that did not take the model, and why. */
	roomModelNotSet?: { bot: string; name: string; reason: "offline" | "old" | "missing" | "failed" }[];
	/** The owner's answer named a question the bot has since replaced: nothing was written. */
	refused?: "question_changed";
	/** Command reply only: the stored outcome, not the items' current versions in this snapshot. */
	itemBatchResult?: { ids: string[]; changed: { id: string; version: number }[]; refused: string | null };
	/** This delete needs a new confirmation. Only the command reply carries it. */
	deleteChanged?: BotDeletePreview;
	/** A completed delete's reply only: exactly the chats it removed, the one list the owner's views drop. */
	deleted?: BotDeletedSession[];
	/** The paired hosts' bots as this computer last heard them (absent while none is held). */
	remote?: RemoteBots[];
}

/**
 * A paired host's bots and items (orca-bots-remote): a bot lives and runs on the computer that made it; every
 * computer paired to it lists it from this copy and sends its changes to that host, which makes them. The copy stays
 * while the host is offline (`online` false), and nothing of it is written on this computer.
 */
export interface RemoteBots {
	device: string;
	/** The host's name when its copy last came. */
	name: string;
	online: boolean;
	bots: Bot[];
	items: Item[];
}

/** A computer's bots and items as its paired devices get them, at one version (`epoch.n`, a new epoch each run). */
export interface SharedBots {
	version: string;
	state: Pick<BotsState, "bots" | "items">;
	refused?: BotsState["refused"];
	itemBatchResult?: BotsState["itemBatchResult"];
	deleteChanged?: BotDeletePreview;
	deleted?: BotDeletedSession[];
}

/** What changed of a computer's shared bots from `base` to `version`: rows new or different, and ids gone. */
export interface SharedBotsDelta {
	base: string;
	version: string;
	set: { bots: Bot[]; items: Item[] };
	remove: { bots: string[]; items: string[] };
}

/** One member asked to reply to a room post: `failed` says why in `error` (a bot with no chat yet). */
export interface RoomTurn {
	bot: string;
	/** Its name when it was asked. */
	name: string;
	/** `passed`: it had nothing to add. */
	state: "asked" | "replied" | "passed" | "stopped" | "failed";
	at: string;
	error?: string;
	/** The question reached its chat. */
	delivered?: boolean;
	/** The owning host verified this member's turn failed before it could start. */
	retryable?: boolean;
}

/** A file of a post, kept on the group's computer as long as the post. */
export interface RoomFile {
	name: string;
	/** Its place among the groups' files: `window.omp.fs` reads it with the tab `ROOM_FILES_TAB`. */
	path: string;
	mimeType: string;
	size: number;
}

/** Files one post carries, at most (core `journal/rooms.rs` `FILES_MAX`). */
export const ROOM_FILES_MAX = 20;

export interface RoomMessage {
	id: string;
	seq: number;
	at: string;
	/** `owner`, or the bot's id. */
	author: string;
	/** The bot's name when it posted; empty for the owner. */
	name: string;
	text: string;
	/** The bot turn's accepted momo_ui messages, replayed in order within this post. */
	uiMessages?: unknown[];
	/** One UTF-16 offset in text per uiMessages entry. Older posts put all cards after the text. */
	uiOffsets?: number[];
	/** Image components use copies kept on the group's computer. Other files stay with the author. */
	uiInRoom?: true;
	/** An explicit message between this member and a bot outside the group. */
	relay?: { direction: "incoming" | "outgoing"; peer: string };
	/** The files the owner attached. */
	attachments?: RoomFile[];
	/** The members it asked to reply. */
	turns: RoomTurn[];
	/** Hand-offs from the owner's post to this one. */
	hops: number;
	/** The `seq` of the post its chain began with (its own for that one). */
	root?: number;
}

/**
 * Who answers a post of the owner's that mentions nobody: everyone, nobody, or one bot (the group's leader). A post with
 * mentions asks exactly those (core `rules/rooms.rs`).
 */
export type RoomReplyMode = "all" | "mentions" | `bot:${string}`;

/** A bot group and its room (Orca's bot groups): its members answer there, each in a chat of its own for the room. */
export interface Room {
	id: string;
	/** The paired computer that keeps it; absent: this one. Another computer's group can have the same id and name. */
	device?: string;
	name: string;
	/** Its bots' ids. */
	members: string[];
	/** The members by name and computer as the reader sees them, also those no list of the reader has. */
	roster?: RoomMember[];
	replyMode: RoomReplyMode;
	createdAt: string;
	/** The newest posts, oldest first. */
	messages: RoomMessage[];
	lastSeq: number;
	/** Per member, the newest post it was shown. */
	seen: Record<string, number>;
	/** Per member that was asked, the session of its chat for the room, on the computer the bot is on. */
	threads: Record<string, string>;
	/** The newest post the owner has read, on whichever device. Absent from an older Momo. */
	ownerSeen?: number;
}

/** A member as its group names it: `device` is the computer it is on, absent for this one. */
export type RoomMember = Pick<Bot, "id" | "name" | "device">;

/** The `@` addresses of every member (core `rules/rooms.rs` `EVERYONE`). */
export const ROOM_EVERYONE = ["all", "전체"] as const;

/** What the owner sets of a group's rules; a new group without them starts with its first bot as leader. */
export type RoomRules = Partial<Pick<Room, "replyMode">>;

/** One member at work, as its room is shown it live. */
export interface RoomLiveMember {
	bot: string;
	/** The tab its chat for the room runs in. */
	tabId: string;
	phase: "thinking" | "tool" | "writing";
	/** The tool running, in phase `tool`. */
	tool?: string;
	/** Where `text` starts in the message it writes, in UTF-16 units: everything before it was sent already. */
	at: number;
	text: string;
}

/** `bots:roomLive`: what changed of a watched room's working members. */
export interface RoomLive {
	/** The host's single result for the completed post, or null when disabled. */
	suggestion?: { seq: number; candidates: string[] } | null;
	room: string;
	/** The paired computer whose group it is; absent: this one's. */
	device?: string;
	/** `live` is every working member, whole. */
	reset?: true;
	live?: RoomLiveMember[];
	/** Members whose turn ended. */
	ended?: string[];
}

/** A group's name, at most; one post, at most. */
export const ROOM_NAME_MAX = 80;
export const ROOM_POST_MAX = 20_000;

/** A skill a new bot starts with: written once as `skills/<name>/SKILL.md` in its folder (core `paths::bot_skills_dir`). */
export interface BotSeedSkill {
	/** a-z, 0-9 and `-`. */
	name: string;
	content: string;
}

export interface BotTemplateRoutine {
	label: string;
	frequency: Extract<ScheduleFrequency, { kind: "daily" | "interval" }>;
}

/**
 * One chat a bot's delete removed (core `bot_delete.rs` `DeletePlan::deleted`): its session path or native session id,
 * or a tab-only chat's tab id, and the paired computer it was on (absent: the bot's own computer).
 */
export interface BotDeletedSession {
	path: string;
	device?: string;
}

export interface BotDeletePreview {
	chats: number;
	workers: number;
	kept: number;
	/** Supplied only by the owner host when this confirmation includes permanent folder deletion. */
	deleteFolder?: string;
	/** SHA-256 binds the sessions, deletion decisions and the managed directory's identity. */
	digest: string;
}

export type ItemBatchChange = { status: ItemStatus; note?: string; wait?: string } | { snoozeUntil: string | null };

/** Older viewers sent only the id. A current viewer pins the host, including null for this computer. */
type BotTarget = { id: string; device?: string | null };

export const toBot = (bot: Pick<Bot, "id" | "device">) => ({ id: bot.id, device: bot.device ?? null });

export type BotsRequest =
	| RoomTransferRequest
	| { action: "get" }
	| ({
			action: "create";
			/** The preview was automatic. The host can reassign it if another create took it first. */
			avatarAuto?: true;
			name: string;
			model?: string | null;
			/** What it is for, `BOT_PURPOSE_MAX` characters at most: its SOUL.md's first paragraph unless `soul` is given. */
			purpose?: string;
			/** Its whole SOUL.md (a template's seed). A file already in the folder is kept. */
			soul?: string;
			skills?: BotSeedSkill[];
			routines?: readonly BotTemplateRoutine[];
			/** The first message Momo sends its home chat in place of the plain kickoff (a template's, an import's). */
			kickoff?: string;
	  } & Partial<BotAppearance> &
			({ device: string; folder?: never } | { device?: undefined; folder?: string }))
	| ({
			action: "update";
			name?: string;
			paused?: boolean;
			model?: string | null;
			autoApprove?: boolean;
			reach?: string[];
			staleDays?: number | null;
			/** The approval mode its chats start in; null starts them as any chat. */
			chatApproval?: ApprovalMode | null;
			/** Project folders whose skills its chats load (absolute, `BOT_SKILL_PROJECTS_MAX` at most). */
			skillProjects?: string[];
			/** The host MCP servers its chats may use (`BOT_HOST_MCP_MAX` at most); null = every one. */
			hostMcp?: string[] | null;
			/** Compatibility for hosts that designate an existing session as Home. */
			home?: string;
	  } & BotTarget &
			Partial<BotAppearance>)
	| ({ action: "delete"; expected: BotDeletePreview } & BotTarget)
	/** The owner's change to an item (`id`), or one move of several (`ids`): each chat is mailed once. */
	| {
			action: "item";
			/** When present, route only to this host (null pins this computer). */
			device?: string | null;
			id?: string;
			ids?: string[];
			status?: ItemStatus;
			/** Why it moved (a close note); with `wait`, what a Waiting item waits on. */
			note?: string;
			wait?: string;
			/** An answer to its question: one of its options, or written; `question` names the question it answers. */
			answer?: { choice?: number; text?: string; question?: number };
			comment?: string;
			/** The caller's request id. Legacy hosts deduplicate comments and answers only. */
			requestId?: string;
			snoozeUntil?: string | null;
	  }
	| ({ action: "itemBatch"; ids: string[]; device: string | null; requestId: string } & ItemBatchChange)
	/** The owner opened the bot's Items tab: its items as they are now are seen. */
	| { action: "itemsOpened"; id: string; device?: string | null }
	/** Its page opened (the kickoff's one retry, `asked` false) or the owner's Try again (`asked`): sent again only
	 *  when its turn ended without a word and the owner wrote nothing there. */
	| { action: "kickoff"; id: string; asked?: boolean }
	/** Made on the paired computer every one of `bots` is on, when it is connected and shares its groups; else here. */
	| ({ action: "roomCreate"; name: string; bots: string[] } & RoomRules)
	/** A new bot from a package file (`BOT_PACKAGE_SUFFIX`) on `device` (absent: here); its name is made unique. */
	| { action: "importPackage"; selectionId: string; device?: string }
	/** A group's changes: `device` is the paired computer that keeps it, which makes them. */
	| ({ action: "roomUpdate"; id: string; device?: string; name?: string; bots?: string[] } & RoomRules)
	| { action: "roomDelete"; id: string; device?: string }
	/** Every member runs on `model` from now on, on whichever computer it is; its home chat stays as it is. */
	| { action: "roomModel"; id: string; device?: string; model: BotRuns & { backend: IpcAgentBackendId } }
	/** The owner's post; `messageId` makes a resend post once. `attachments`: finished uploads of this page's device. */
	| {
			action: "roomPost";
			/** Completed desktop previews bound to this post. */
			folders?: { selectionId: string }[];
			id: string;
			device?: string;
			text: string;
			messageId: string;
			attachments?: { path: string }[];
	  }
	/** Ends every ask still open, or `bot`'s; its chat at work is stopped. */
	| { action: "roomStop"; id: string; device?: string; bot?: string; seq?: number }
	| { action: "roomRetry"; id: string; device?: string; bot: string; seq: number }
	/** The owner has read the group up to the post `seq`. */
	| { action: "roomSeen"; id: string; device?: string; seq: number }
	/** Hand a session to a bot: the bot's home chat becomes its opener and gets `text` as mail. */
	| { action: "handTo"; id: string; session: string; text: string }
	/**
	 * A connector of the bot (`shared/bot-connectors.ts`): its routine waking the bot's home chat, saved new or, with
	 * `schedule`, that routine of the bot changed in place (its id, so a Slack app's request URL, stays).
	 */
	| { action: "connect"; id: string; on: ScheduleEvent; schedule?: string }
	| { action: "disconnect"; id: string; schedule: string }
	/** Stops a running worker of `id` on the bot's host (local or paired peer, #140). */
	| { action: "stopWorker"; id: string; session: string; device?: string };

type Unrouted<T> = T extends unknown ? Omit<T, "device"> : never;
export type ItemChangeRequest = Unrouted<Extract<BotsRequest, { action: "item" | "itemBatch" | "itemsOpened" }>>;
export type ItemChangeResult = Pick<BotsState, "refused" | "itemBatchResult">;

/**
 * One of a bot's own files (`SOUL.md`, `MEMORY.md`, `memory/<name>.md`, `memory/history/<name>.md`): read, or written
 * when `content` is given. A write names the `expectedMtimeMs` it read; a file changed since is kept (`changed`).
 */
export interface BotFileRequest extends BotTarget {
	action: "file";
	file: string;
	content?: string;
	expectedMtimeMs?: number;
	force?: boolean;
}

export interface BotFile {
	exists: boolean;
	content: string;
	mtimeMs: number;
	/** The `.md` files in its `memory/` folder (topic files and the archive). */
	topics: string[];
	/** The `.md` files in `memory/history/` (memory upkeep's copies and change lists), oldest first. */
	history: string[];
	/** A write found the file changed on disk since `expectedMtimeMs`: nothing was written; this is what is there. */
	changed?: true;
}

/** A bot of another app on this computer an import can bring over (Orca's `bot-import-sources.ts`). */
export interface BotImportSource {
	app: "openclaw" | "hermes" | "openbot";
	name: string;
	folder: string;
}

/** The bot as one package file at `file` (an absolute path the owner picked), answered with that path. */
export interface BotExportRequest {
	action: "export";
	id: string;
	file: string;
}

/** Who changed a bot's MEMORY.md, as the core's memory journal keeps it (`work/bot_memory.rs`). */
export interface BotMemoryAuthor {
	kind: "owner" | "chat" | "tidy" | "guard" | "outside";
	/** A chat's session file. */
	session?: string;
	/** Where that turn's words came from when the owner did not type them; absent for the owner's own. */
	source?: string;
	/** A tidy-up's stamp: when it ran, `YYYY-MM-DD-HHMMSS` UTC. */
	stamp?: string;
}

/** One change of a bot's MEMORY.md: its lines put in and taken out, newest first (`memoryHistory`). */
export interface BotMemoryRow {
	at: number;
	by: BotMemoryAuthor;
	added: string[];
	removed: string[];
	/** For each removed line, the line it followed ("" when it was first): where an Undo puts it back. */
	anchors?: string[];
	/** A tidy-up's change list (`Merged:`, `Replaced:`, `Filed:`, `Archived:`). */
	notes?: string[];
	/** False when a line looked like a secret and is kept masked: no Undo. */
	undoable?: false;
}

// Older paired hosts return the summary without editable version metadata.
export type BotSkill = (
	| HubSkill
	| {
			version?: never;
			name: string;
			digest: string;
			generated: boolean;
			enabled: boolean;
			uses: number;
			successRate: number | null;
	  }
) & { unavailable?: false };

export type BotLearningRequest =
	| { op: "skillHub"; params: SkillHubParams }
	| { op: "skills" }
	| { op: "memory" | "curate" }
	| { op: "preview"; name: string; digest: string }
	| { op: "delete"; name: string; digest: string }
	| { op: "toggle"; name: string; digest: string; enabled: boolean };

export type BotSkillPreview = Pick<SkillPreview, "content" | "patches">;

export type BotLearningMemory = {
	count: number;
	lines: number;
	lineBudget: number;
	archived: number | null;
	recent: { date: string; text: string }[];
	recall: string | null;
};

type LearningAnswer<R extends BotLearningRequest> = R extends { op: "skillHub"; params: infer P extends SkillHubParams }
	? SkillHubAnswer<P>
	: R extends { op: "skills" }
		? { skills: (BotSkill | { name: string; unavailable: true })[] }
		: R extends { op: "memory" | "curate" }
			? BotLearningMemory
			: R extends { op: "preview" }
				? BotSkillPreview
				: null;

export type BotMemoryHistoryRequest = { action: "memoryHistory" } & BotTarget;

/**
 * A result artifact the owner fetched from an item's worker on a paired computer (core
 * `agentctl/service/paired_artifacts.rs`): its SHA-256 and size as both computers checked them, the computer, dispatch
 * and generation it came from, the paired devices it is shared with, and when it was revoked.
 */
export interface ItemArtifact {
	id: string;
	/** Its path in the worker's worktree on that computer. */
	name: string;
	sha256: string;
	size: number;
	device: string;
	dispatch: string;
	item: string;
	generation: number;
	scope: string[];
	revoked: number | null;
	at: number;
	/** Whether the dispatch it came from still holds the item. */
	dispatchState?: "active" | "cancelled" | { superseded: number } | null;
}

/** The owner's artifact actions on this computer's own items; a paired device never sends them. */
export type ItemArtifactsCall =
	| { action: "artifacts"; id: string }
	| { action: "artifactRecall"; id: string; path: string }
	| { action: "artifactPreview"; artifact: string }
	| { action: "artifactShare"; artifact: string; device: string }
	| { action: "artifactRevoke"; artifact: string };
export type ItemArtifactsAnswer<C extends ItemArtifactsCall> = C extends { action: "artifacts" }
	? {
			artifacts: ItemArtifact[];
			/** The item's worker when it runs on a paired computer: where a fetch reads from. */
			holder: { device: string; generation: number; dispatch: string } | null;
		}
	: C extends { action: "artifactPreview" }
		? { artifact: ItemArtifact; text: string | null; truncated: boolean }
		: { artifact: ItemArtifact };

/** What a paired host's bot settings read on its own computer; the row this computer keeps of it carries none of it. */
export interface BotAccess {
	/** The first device grant for this bot must be set on the owning computer. */
	undecided: boolean;
	skillProjects: string[];
	/** Null = every MCP server of that computer. */
	hostMcp: string[] | null;
	chatApproval?: ApprovalMode | null;
	/** The devices paired with that computer, whom `reach` names. */
	peers: { deviceId: string; name: string; online: boolean }[];
}

export type BotHomeChat = {
	path: string;
	cwd: string;
	resumeHandle?: { backend: IpcAgentBackendId; nativeId: string } | null;
};
export type BotCreateFolder = { action: "createFolder"; name: string; device?: string };
export type BotCreateModels = { action: "createModels"; device?: string; callerTabId: string };
type BotFolderPreview = { folder: string; peerCreate?: true };
type DecisionTraceRequest = { action: "decisionTrace"; after?: number } | { action: "startDecisionTrace" };
export type BotsCall =
	| DecisionTraceRequest
	| BotsRequest
	| ({ action: "deletePreview" } & BotTarget)
	| ({ action: "access" } & BotTarget)
	| BotFileRequest
	| { action: "importSources"; device?: string }
	| BotExportRequest
	| { action: "homeChat"; id: string; session?: string; device?: string }
	| BotCreateFolder
	| BotCreateModels
	| { action: "learning"; id: string; device: string | null; request: BotLearningRequest }
	| BotMemoryHistoryRequest;
export type BotsAnswer<C extends BotsCall> = C extends {
	action: "learning";
	request: infer R extends BotLearningRequest;
}
	? LearningAnswer<R>
	: C extends { action: "homeChat" }
		? BotHomeChat
		: C extends BotFileRequest
			? BotFile
			: C extends BotMemoryHistoryRequest
				? { history: BotMemoryRow[] }
				: C extends { action: "importSources" }
					? { sources: BotImportSource[] }
					: C extends BotExportRequest
						? { file: string }
						: C extends BotCreateFolder
							? BotFolderPreview
							: C extends BotCreateModels
								? ModelRolesResult
								: C extends DecisionTraceRequest
									? BotDecisionTrace
									: C extends { action: "deletePreview" }
										? BotDeletePreview
										: C extends { action: "access" }
											? BotAccess
											: BotsState;

export interface BotsApi {
	folders: BotFoldersApi;
	/** Native owner only. Reads never opt in. Starting is idempotent for the life of this profile's service. */
	decisionTrace(after?: number): Promise<BotDecisionTrace>;
	startDecisionTrace(): Promise<BotDecisionTrace>;
	itemsV2<R extends ItemsV2Request>(device: string | null, request: R, notice?: string): Promise<ItemsV2Reply<R>>;
	itemChange(device: string | null, request: ItemChangeRequest): Promise<ItemChangeResult>;
	onItemsV2Changed(callback: (change: ItemsV2Change) => void): () => void;
	/** Which group's room this view shows (null: none): `onRoomLive` hears its working members, whole at first. */
	watchRoom(id: string | null, device?: string): Promise<void>;
	onRoomLive(callback: (change: RoomLive) => void): () => void;
	/** Opt in only after a host advertises read receipts in its seed. A downgraded host may return its state. */
	roomSeen(
		request: Extract<BotsRequest, { action: "roomSeen" }>,
	): Promise<{ roomSeen: { id: string; seq: number } } | BotsState>;
	command(request: BotsRequest): Promise<BotsState>;
	createFolder(name: string, device?: string): Promise<BotFolderPreview>;
	createModels(device?: string): Promise<ModelRolesResult>;
	deletePreview(request: BotTarget): Promise<BotDeletePreview>;
	/** Permissions and resources for a bot on its own computer. */
	access(id: string, device?: string): Promise<BotAccess>;
	artifacts<C extends ItemArtifactsCall>(request: C): Promise<ItemArtifactsAnswer<C>>;
	file(request: Omit<BotFileRequest, "action">): Promise<BotFile>;
	learning<R extends BotLearningRequest>(id: string, device: string | null, request: R): Promise<LearningAnswer<R>>;
	/** The bot's memory journal, newest first (90 days, 1,000 rows at most). */
	memoryHistory(id: string, device?: string | null): Promise<{ history: BotMemoryRow[] }>;
	/** On paired computer `device`; absent, this one. */
	importSources(device?: string): Promise<{ sources: BotImportSource[] }>;
	pickPackage(typeLabel: string): Promise<string | null>;
	exportPackage(request: Omit<BotExportRequest, "action">): Promise<{ file: string }>;
	onState(callback: (state: BotsState) => void): () => void;
}

/** The open items a bot chat's owner has to answer (Needs you), unsnoozed at `now`. */
export function itemsNeedingYou<T extends Pick<Item, "status" | "session" | "snoozedUntil">>(
	items: readonly T[],
	session: string | null,
	now: number,
): T[] {
	return items.filter(
		item =>
			item.status === "needs_you" &&
			(session === null || item.session === session) &&
			!(item.snoozedUntil && Date.parse(item.snoozedUntil) > now),
	);
}
