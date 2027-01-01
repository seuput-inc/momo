/**
 * Bot cards in a transcript (Orca's native-chat bot cards, MIT, re-implemented over Momo's tools and mail):
 *
 * - Item note (FC73, `bot-items/NativeChatBotItemNoteRow.tsx:1-360`): the owner's item changes mailed to a bot's
 *   chat, and the bot's own `momo_item` changes, as one row per item headed by its chip (status glyph, #n, title)
 *   that opens the item; a comment or an answer shows under its row; a move of several items shows three, then
 *   "+N more".
 * - New bot offer (FC70, `NativeChatBotCreateOfferCard.tsx:1-322`): `momo_bot {action:"offer"}` as a card with its
 *   name and purpose; Create bot opens New bot filled in (nothing is made before), and the card reads Created once a
 *   bot of that name exists.
 * - Bot request (FC71, `NativeChatBotRequestCard.tsx:1-186`, `NativeChatClientAskRequestCard.tsx:1-133`): a send or a
 *   report to `bot:<name>[@device]`, as "Asked <bot>" (or "Reported to", "Not sent to") with its subject; the bot's
 *   name opens it on this computer.
 * - Tool added (FC76, `NativeChatToolAddedCard.tsx:1-121`): a reviewed skill or an MCP server with the
 *   sign-in, connection test and removal actions applicable to the receipt.
 * - A bot chat's turn that ended in NO_REPLY folds to one quiet line that opens to its words.
 * - Run result (Orca's `bot-automation-result-note.ts`): a bot's own automation that ran on its own answers in the
 *   bot's home chat as a note; it draws as "<name> finished" with its first line, opening to the whole answer.
 *
 * Each has Hide (FC20, `NativeChatCardHideButton.tsx`): that kind leaves every chat (`hidden-cards.ts`).
 */

import { CalendarClock, EyeOff, ListTodo, Moon, Send, Wrench } from "lucide-react";
import { type ReactNode, useEffect, useState } from "react";
import type { Bot } from "../../../../shared/bots";
import type { AgentMessage } from "../../../../shared/rpc-types";
import { parseScheduleResultNote } from "../../../../shared/schedule-result-note";
import {
	answerSurface,
	type ConnectionState,
	itemSurface,
	moreItemsSurface,
	offerSurface,
	requestFailure,
	requestSurface,
	toolSurface,
} from "../../../lib/a2ui/bot-card-surfaces";
import { cx, resultBodyText, resultDetails } from "../../../lib/format";
import { useT } from "../../../lib/i18n";
import { momoActivityCall } from "../../../lib/learning-activity";
import { MarkdownRenderer } from "../../../lib/markdown";
import { useMinuteTick } from "../../../lib/now-tick";
import { useTabRpc } from "../../../lib/tab-rpc";
import { asRecord } from "../../../lib/wire-value";
import {
	botNamed,
	botOfFolder,
	botOfSession,
	ensureBots,
	listedItemByNumber,
	useBotsStore,
} from "../../../stores/bots";
import { useMcpSignIns } from "../../../stores/mcp-sign-in";
import { useRuntimeTabId, useWorkspaceAccess } from "../../../stores/session-runtime-context";
import { useTabsStore } from "../../../stores/tabs";
import { toastError } from "../../../stores/toast";
import { BotAvatar } from "../../bots/BotAvatar";
import { openBotDialog, openBotHome } from "../../bots/bot-launch";
import { itemWorkerIndex } from "../../bots/bot-view";
import { ItemStatusIcon, itemIndicator } from "../../bots/items/ItemStatusIcon";
import { showBotItemInPanel } from "../../bots/items/item-place";
import { type BoardStatus, isBoardStatus, isSnoozed, statusName } from "../../bots/items/item-status";
import { Chip, DisclosureButton, IconButton, Spinner } from "../../common";
import { A2uiSurface } from "../../common/A2uiSurface";
import { MailNote } from "../CustomMessageCard";
import { CardFrame } from "../cards/CardFrame";
import type { BotCardKind } from "./bot-card-kind";
import { botTarget, itemAsksOwner, useCardHidden } from "./bot-card-kind";
import { ensureHiddenCards, hideCardKind } from "./hidden-cards";
import { InstallSummary, parseInstall, parseObject } from "./InstallSummary";
import { withoutNoReplyTail } from "./quiet-turns";

const text = (value: unknown): string => (typeof value === "string" ? value.trim() : "");
const firstLine = (value: string): string =>
	value
		.split("\n")
		.find(line => line.trim())
		?.trim() ?? "";

/** The computer the chat's tab runs on (absent = this computer): its bots are the ones a transcript names. */
function useTabDevice(): string | undefined {
	const tabId = useRuntimeTabId();
	return useTabsStore(s => s.tabs.find(tab => tab.id === tabId)?.device);
}

/**
 * The bot this chat is: one of its recorded chats (kept after a folder rename), else the bot whose folder it runs in,
 * on the computer the tab runs on; the rule the panel (`useInspectorBot`) and `useBotChat` read.
 */
function useChatBot(): Bot | undefined {
	const tabId = useRuntimeTabId();
	const workspace = useWorkspaceAccess();
	const tab = useTabsStore(s => s.tabs.find(entry => entry.id === tabId));
	useEffect(() => {
		if (workspace) ensureBots();
	}, [workspace]);
	return useBotsStore(s =>
		workspace && tab
			? (botOfSession(s.state.bots, tab.sessionPath ?? tab.pendingSessionPath, tab.device) ??
				botOfFolder(s.state.bots, tab.cwd, tab.device))
			: undefined,
	);
}

// Keep a single transcript frame. Only its lightweight Column and action row come from the catalog.
const PLAIN = "[&_code]:[all:unset]!";
const FRAME_CONTENT = cx(
	PLAIN,
	"[&_[data-a2ui-row]:first-child]:pe-8 [&_[data-a2ui-surface]>div]:gap-1 [&_hr]:my-1",
	"[&_[data-a2ui-row]:last-child>button]:min-h-8 [&_[data-a2ui-row]:last-child>button]:text-sc-sm @max-[420px]/card:[&_[data-a2ui-row]:last-child>button]:flex-1",
	"[&_[data-a2ui-surface]>div>:nth-child(2)]:font-semibold [&_[data-a2ui-surface]>div>:nth-child(2)]:**:text-(--sc-text)!",
);
// layout.css gives standalone touch buttons the full row minimum outside Tailwind's layers.
// Inline actions keep their compact box, with the shared ::after extending the touch target.
const TOUCH_REACH = "[&_[data-a2ui-surface]]:[--hit-gap-y:calc(36px_-_100%)]!";
const INLINE_ACTION = cx(
	TOUCH_REACH,
	"[&_button]:min-h-6! [&_button]:min-w-0! [&_button]:p-0 [&_button]:text-sc-sm [&_button]:text-inherit [&_button]:whitespace-nowrap! [&_button]:justify-start [&_button>*]:min-w-0 [&_button>*]:truncate [&_[data-a2ui-row]]:overflow-x-clip",
);

function HideButton({ kind }: { kind: BotCardKind }) {
	const t = useT();
	useEffect(() => {
		void ensureHiddenCards().catch(() => {});
	}, []);
	return (
		<IconButton
			className="opacity-0 group-hover/bot-card:opacity-100 group-has-[:focus-visible]/bot-card:opacity-100 [@media(hover:none)]:opacity-100"
			icon={<EyeOff />}
			label={t("chat.botCards.hide", { kind: t(`chat.botCards.kind.${kind}`) })}
			onClick={() => hideCardKind(kind)}
			size="sm"
		/>
	);
}

/** One muted row: its glyph, its words (which share the line), and Hide. */
function Row({
	kind,
	icon,
	children,
	below,
}: {
	kind: BotCardKind;
	icon: ReactNode;
	children: ReactNode;
	below?: ReactNode;
}) {
	return (
		<div className="group/bot-card flex min-w-0 flex-col py-0.5 text-sc-sm" data-bot-card={kind}>
			<div className="flex min-h-7 min-w-0 items-center gap-1.5 text-(--sc-text-muted)">
				<span className="flex size-4 shrink-0 items-center justify-center [&_svg]:size-(--sc-icon-sm)">{icon}</span>
				<div className="flex min-w-0 flex-1 items-center gap-1.5">{children}</div>
				<HideButton kind={kind} />
			</div>
			{below}
		</div>
	);
}

// ---- Items (FC73) ------------------------------------------------------------------------------------------------

/**
 * An item named in a line: the live one when this chat's bot still has it. A press opens it in the side panel beside
 * this chat (Orca's `NativeChatBotItemNoteRow` chip opening `BotItemPane`), the panel opening first when it was closed,
 * so its question is answered there, never in a card over the composer.
 */
function ItemChip({ bot, number, title, status }: { bot?: Bot; number: number; title: string; status?: BoardStatus }) {
	const t = useT();
	const item = useBotsStore(s => (bot ? listedItemByNumber(s.state, bot.device, bot.id, number) : undefined));
	const workers = item && bot?.workers?.length ? itemWorkerIndex(bot.workers)(item) : undefined;
	const now = Date.now();
	useMinuteTick(item?.status === "working" && isSnoozed(item, now));
	const current = item && itemIndicator(item, workers, t, now, bot?.paused);
	const shown = current?.status ?? status;
	const name = item?.title ?? title;
	const label = `#${number} ${name}`;
	const open = bot && number > 0 ? () => showBotItemInPanel(bot, item?.id ?? number) : undefined;
	const icon =
		shown && shown !== "canceled" ? (
			<ItemStatusIcon status={shown} />
		) : (
			<ListTodo aria-hidden className="size-(--sc-icon-sm)" />
		);
	const state = current?.label ?? (status && statusName(status, t));
	const tooltip = state ? [label, state, current?.reason, item?.wait?.text].filter(Boolean).join(", ") : label;
	// Anchor ::after to the whole chip, including its glyph. mobile.css extends it vertically to the row edges.
	return (
		<Chip
			className="relative max-w-64 shrink focus-within:ring-2 focus-within:ring-(--sc-focus-ring)"
			data-bot-card-item={number}
			icon={icon}
			tooltip={tooltip}
		>
			<A2uiSurface
				className={cx(
					PLAIN,
					TOUCH_REACH,
					"[&_button]:block [&_button]:truncate! [&_button]:static! [&_button]:min-h-0! [&_button]:min-w-0! [&_button]:p-0 [&_button]:text-sc-xs [&_button]:text-inherit [&_button]:after:absolute [&_button]:after:inset-x-0 [html:not([data-input=touch])_&_button]:after:inset-y-0 [&_p]:truncate [&_p]:text-sc-xs [&_p]:text-(--sc-text-secondary)",
				)}
				fallback={<span>{label}</span>}
				messages={itemSurface(label, !!open)}
				onAction={action => {
					if (action.name === "openItem") open?.();
				}}
			/>
		</Chip>
	);
}

/** One item's change as the core mails it: `Item #N “title” [status]: The owner …`. */
interface MailedChange {
	number: number;
	title: string;
	status?: BoardStatus;
	said: string;
}

const MAILED = /^Item #(\d+) “(.*)” \[([a-z_]+)\]: (.*)$/;

export function parseItemMail(body: string): MailedChange[] {
	const changes: MailedChange[] = [];
	for (const line of body.split("\n")) {
		const match = MAILED.exec(line);
		if (match) {
			const [, number, title, status, said] = match;
			changes.push({ number: Number(number), title, status: isBoardStatus(status) ? status : undefined, said });
		} else if (changes.length > 0) {
			// A comment's own line breaks.
			changes[changes.length - 1].said += `\n${line}`;
		}
	}
	return changes;
}

/** What the owner did, in the UI's words: the moves on the row, a comment or an answer under it. */
function saidParts(said: string, t: (key: string, params?: Record<string, string>) => string) {
	let line = "";
	let words = "";
	for (const part of said.split(/ (?=The owner )/)) {
		const answered = /^The owner answered: ([\s\S]*)$/.exec(part);
		const commented = /^The owner commented: ([\s\S]*)$/.exec(part);
		const waiting = /^The owner set it to waiting on: ([\s\S]*?)\.?$/.exec(part);
		const noted = /^The owner set it to ([a-z_]+): ([\s\S]*)$/.exec(part);
		const moved = /^The owner set it to ([a-z_]+)\.$/.exec(part);
		const status = noted?.[1] ?? moved?.[1];
		if (answered) {
			line ||= t("chat.botCards.item.answered");
			words = answered[1];
		} else if (commented) {
			line ||= t("chat.botCards.item.commented");
			words = words ? `${words}\n\n${commented[1]}` : commented[1];
		} else if (waiting) line = t("chat.botCards.item.waiting", { wait: waiting[1] });
		else if (status === "canceled") line = [t("chat.botCards.item.canceled"), noted?.[2]].filter(Boolean).join(" · ");
		else if (status && isBoardStatus(status))
			line = noted
				? t("chat.botCards.item.movedNote", { status: statusName(status, t), note: noted[2] })
				: t("chat.botCards.item.moved", { status: statusName(status, t) });
		else line ||= part;
	}
	return { line, words };
}

/** Lines a several-item note shows before "+N more". */
const CHANGES_SHOWN = 3;

/** The owner's item changes mailed into this bot chat (`details.id` `item-…`). */
export function ItemNote({ message }: { message: AgentMessage }) {
	const t = useT();
	const bot = useChatBot();
	const [all, setAll] = useState(false);
	const details = resultDetails(message);
	const changes = parseItemMail(text(details?.text));
	if (changes.length === 0) return null;
	const shown = all ? changes : changes.slice(0, CHANGES_SHOWN);
	const more =
		changes.length > shown.length
			? t("chat.botCards.item.more", { count: String(changes.length - shown.length) })
			: "";
	return (
		<div className="flex flex-col ps-(--sc-editorial-inset) pe-(--sc-editorial-edge)" data-bot-item-note>
			{shown.map(change => {
				const { line, words } = saidParts(change.said, t);
				return (
					<Row
						below={
							words ? (
								<div className="ms-5.5 line-clamp-4 border-s-2 border-(--sc-line) ps-2 text-(--sc-text-secondary)">
									<MarkdownRenderer content={words} userText />
								</div>
							) : null
						}
						icon={<ListTodo />}
						key={change.number}
						kind="itemNotes"
					>
						<span className="shrink-0">{t("chat.botCards.item.you")}</span>
						<ItemChip bot={bot} number={change.number} status={change.status} title={change.title} />
						<span className="min-w-0 truncate" title={line}>
							{line}
						</span>
					</Row>
				);
			})}
			{more && (
				<A2uiSurface
					className={cx(
						"ms-5.5 self-start text-(--sc-text-muted) min-h-(--sc-row-touch) justify-center",
						INLINE_ACTION,
					)}
					fallback={<span className="ms-5.5 truncate text-sc-sm text-(--sc-text-muted)">{more}</span>}
					messages={moreItemsSurface(more)}
					onAction={action => {
						if (action.name === "more") setAll(true);
					}}
				/>
			)}
		</div>
	);
}

/** The bot's own `momo_item` change: what it did and to which item. */
function ItemToolCard({ args, result }: { args: Record<string, unknown>; result: unknown }) {
	const t = useT();
	const bot = useChatBot();
	const answer = firstLine(resultBodyText(result));
	// "Added item #3 “Title” (planned)." or "Item #3 [needs_you] Title — asks: … [question 4]" (the core's item line:
	// what follows the title after " — " is its question, wait or snooze, never part of the title).
	const match = /#(\d+)\s+(?:“(.*?)”\s+\(([a-z_]+)\)|\[([a-z_]+)\]\s+(.*?)(?:\s+—\s.*)?$)/.exec(answer);
	const number = match ? Number(match[1]) : Number(text(args.item).replace(/^#/, "")) || 0;
	const title = match?.[2] ?? match?.[5] ?? text(args.title);
	const rawStatus = match?.[3] ?? match?.[4] ?? "";
	const action = text(args.action);
	// A `set` with `ask`/`asks` put a question to the owner on the item: "Asked on #3", answered in the panel.
	const asked = itemAsksOwner(args);
	const verb = t(
		action === "add"
			? "chat.botCards.item.added"
			: action === "comment"
				? "chat.botCards.item.botCommented"
				: asked
					? "chat.botCards.item.asked"
					: "chat.botCards.item.changed",
	);
	return (
		<Row
			below={
				action === "comment" && text(args.text) ? (
					<div className="ms-5.5 line-clamp-4 border-s-2 border-(--sc-line) ps-2 text-(--sc-text-secondary)">
						<MarkdownRenderer content={text(args.text)} />
					</div>
				) : null
			}
			icon={<ListTodo />}
			kind="itemNotes"
		>
			<span className="shrink-0">{verb}</span>
			{number > 0 ? (
				<ItemChip
					bot={bot}
					number={number}
					status={isBoardStatus(rawStatus) ? rawStatus : undefined}
					title={title}
				/>
			) : (
				<A2uiSurface
					className={cx(PLAIN, "[&_p]:truncate")}
					fallback={<span className="min-w-0 truncate">{title}</span>}
					messages={itemSurface(title, false)}
				/>
			)}
		</Row>
	);
}

// ---- A new bot (FC70) --------------------------------------------------------------------------------------------

function OfferCard({ args }: { args: Record<string, unknown> }) {
	const t = useT();
	const name = text(args.name);
	const purpose = text(args.text);
	const device = useTabDevice();
	const made = useBotsStore(s => botNamed(s.state.bots, name, device));
	useEffect(() => ensureBots(), []);
	return (
		<div className="group/bot-card py-1.5" data-bot-card="botOffers" data-bot-offer={made ? "created" : "open"}>
			<CardFrame
				className="relative"
				data-card-kind="bot-offer"
				label={name}
				avatar={
					<BotAvatar
						bot={made ?? { id: text(args.botId) || (device && `${device}:${name}`), name: name || "?" }}
						size={32}
					/>
				}
			>
				<div className="absolute end-3 top-2">
					<HideButton kind="botOffers" />
				</div>
				<A2uiSurface
					className={FRAME_CONTENT}
					messages={offerSurface(t, name, purpose, made?.name)}
					onAction={action => {
						if (action.name === "open" && made) openBotHome(made);
						if (action.name === "create" && !made)
							openBotDialog({ kind: "new", draft: { name, purpose: purpose || undefined } });
					}}
				/>
			</CardFrame>
		</div>
	);
}

// ---- A request to a bot (FC71) -----------------------------------------------------------------------------------

function RequestCard({
	toolName,
	args,
	result,
	failed,
}: {
	toolName: string;
	args: Record<string, unknown>;
	result: unknown;
	failed: boolean;
}) {
	const t = useT();
	const target = botTarget(toolName, args);
	const device = useTabDevice();
	const bot = useBotsStore(s => (target && !target.device ? botNamed(s.state.bots, target.name, device) : undefined));
	const [open, setOpen] = useState(false);
	if (!target) return null;
	const report = toolName.endsWith("_report");
	const subject = firstLine(text(report ? args.text : args.message));
	const heading = failed
		? t("chat.botCards.request.notSent")
		: report
			? t("chat.botCards.request.reported")
			: t("chat.botCards.request.asked");
	const why = failed ? firstLine(resultBodyText(result)) : "";
	return (
		<Row
			below={
				<>
					{why && (
						<A2uiSurface
							className={cx("ms-5.5", PLAIN)}
							fallback={<p className="ms-5.5 truncate text-sc-xs text-(--sc-danger)">{why}</p>}
							messages={requestFailure(why)}
						/>
					)}
					{open && (
						<div className="ms-5.5 border-s-2 border-(--sc-line) ps-2 text-(--sc-text-secondary)">
							<A2uiSurface
								messages={answerSurface("botRequests", text(report ? args.text : args.message), true)}
							/>
						</div>
					)}
				</>
			}
			icon={<Send />}
			kind="botRequests"
		>
			<span className={cx("shrink-0", failed && "text-(--sc-danger)")}>{heading}</span>
			<BotAvatar
				bot={
					bot ?? {
						id: text(resultDetails(result)?.botId) || `${target.device ?? device ?? ""}:${target.name}`,
						name: target.name,
					}
				}
				size={16}
			/>
			<A2uiSurface
				className={cx(
					"max-w-[40%] shrink-0 font-medium [&_[data-a2ui-row]]:flex-nowrap [&_p]:truncate",
					INLINE_ACTION,
					PLAIN,
				)}
				fallback={<span className="max-w-[40%] shrink-0 truncate">{bot?.name ?? target.name}</span>}
				messages={requestSurface(
					bot?.name ?? target.name,
					target.device ? t("chat.botCards.request.onDevice", { device: target.device }) : "",
					!!bot,
				)}
				onAction={action => {
					if (action.name === "open" && bot) openBotHome(bot);
				}}
			/>
			{subject && (
				<DisclosureButton
					className="min-w-0 text-(--sc-text-muted)"
					inline
					onToggle={() => setOpen(!open)}
					open={open}
				>
					<span className="min-w-0 truncate">· {subject}</span>
				</DisclosureButton>
			)}
		</Row>
	);
}

// ---- A tool the bot added (FC76) ---------------------------------------------------------------------------------

function connectionState(status: unknown, body: string): ConnectionState {
	switch (status) {
		case "signInRequired":
		case "signingIn":
		case "signedIn":
		case "connected":
		case "failed":
		case "installed":
			return status;
		default:
			// Older chats carry only the English server description.
			return /needs (?:a )?sign-in/.test(body) ? "signInRequired" : "installed";
	}
}

function ToolAddedCard({
	toolName,
	args,
	result,
}: {
	toolName: string;
	args: Record<string, unknown>;
	result: unknown;
}) {
	const t = useT();
	const rpc = useTabRpc();
	const tabId = useRuntimeTabId();
	const call = momoActivityCall(toolName, args);
	const skill = call?.tool === "momo_skill";
	const oauth = call?.args.action === "extensions.mcp_sign_in";
	const body = resultBodyText(result).trim();
	const data = parseObject(skill ? body : body.slice(body.lastIndexOf("\n") + 1));
	const info = asRecord(data?.momoInstall);
	const install = parseInstall(skill ? { ...data, kind: "skill", name: data?.installed } : info);
	const server = asRecord(call?.args.args);
	const name = text(server?.name ?? server?.id) || install?.name;
	const status = info?.status;
	const completed = useMcpSignIns(s =>
		status === "signingIn" && tabId
			? s.recent.find(event => event.tabId === tabId && event.name === name && event.requestId === info?.requestId)
			: undefined,
	);
	const [changed, setChanged] = useState<ConnectionState>();
	const [busy, setBusy] = useState<string>();
	if (!name || (install && name !== install.name) || (skill && !install)) return null;
	const state =
		completed?.status === "connected" ? "connected" : (changed ?? completed?.status ?? connectionState(status, body));
	const removed = state === "removed";
	const scope = install?.scope === "project" || install?.scope === "user" ? install.scope : undefined;
	const detail = [
		install?.transport?.toUpperCase(),
		scope && t(`extDialog.scope.${scope}`),
		state === "connected" && t("extDialog.nextTurn"),
	]
		.filter(Boolean)
		.join(" · ");
	async function run(action: string) {
		if (!name || busy || removed || skill || (action === "remove" && oauth)) return;
		const signIn = action === "signIn";
		if (!signIn && action !== "test" && action !== "remove") return;
		setBusy(action);
		try {
			const res = await (signIn
				? rpc.mcpReauth(name)
				: action === "test"
					? rpc.mcpTest({ name })
					: scope
						? rpc.mcpAction(name, "remove", scope)
						: rpc.mcpAction(name, "remove"));
			if (!res.success) throw new Error(res.error);
			const response = asRecord(res.data);
			if (action === "test" && response?.authRequired === true) {
				setChanged("signInRequired");
			} else if (response?.ok === false || (action === "test" && response?.ok !== true)) {
				throw new Error(text(response?.error) || t("mcp.test.unknownError"));
			} else if (action === "remove") {
				setChanged("removed");
			} else if (!signIn || (response?.ok === true && response.connected === true)) {
				setChanged("connected");
			} else {
				setChanged(response?.ok !== true || response.connected === false ? "failed" : "signedIn");
			}
		} catch (error) {
			if (action === "test") setChanged("failed");
			toastError({
				title: t(
					signIn
						? "chat.botCards.tool.signInFailed"
						: action === "test"
							? "mcp.test.failed"
							: "chat.botCards.tool.removeFailed",
				),
				error,
			});
		} finally {
			setBusy(undefined);
		}
	}
	return (
		<div className="group/bot-card py-1" data-bot-card="toolsAdded">
			<CardFrame
				className="relative"
				data-card-kind="tool-added"
				label={name}
				aria-busy={!!busy}
				avatar={
					<span className="flex size-7 items-center justify-center rounded-(--sc-radius-md) border border-(--sc-line) bg-(--sc-surface-popover) text-(--sc-text-muted)">
						<Wrench aria-hidden className="size-(--sc-icon-sm)" />
					</span>
				}
			>
				<div className="absolute end-3 top-2 flex items-center gap-1">
					{busy && <Spinner size="sm" spin />}
					<HideButton kind="toolsAdded" />
				</div>
				{skill && install ? (
					<div className="space-y-1 pe-7">
						<p className="text-sc-sm text-(--sc-text-muted)">{t("extDialog.skillInstalled")}</p>
						<InstallSummary install={install} />
					</div>
				) : (
					<div inert={!!busy} className={busy ? "opacity-60" : undefined}>
						<A2uiSurface
							className={cx(
								FRAME_CONTENT,
								busy && "[&_[data-a2ui-row]:first-child]:pe-12!",
								"[&_[data-a2ui-surface]>div>:nth-child(2)]:font-mono",
								removed &&
									"[&_[data-a2ui-surface]>div>:nth-child(2)]:line-through [&_[data-a2ui-surface]>div>:nth-child(2)]:opacity-60",
							)}
							messages={toolSurface(t, name, state, oauth, detail)}
							onAction={action => run(action.name)}
						/>
					</div>
				)}
				{busy === "signIn" && (
					<p role="status" className="text-sc-sm">
						{t("extDialog.signingIn")}
					</p>
				)}
			</CardFrame>
		</div>
	);
}

/** A tool call drawn as a bot card instead of a tool row. */
export function BotToolCard({
	kind,
	toolName,
	args,
	result,
	failed,
}: {
	kind: BotCardKind;
	toolName: string;
	args: Record<string, unknown>;
	result: unknown;
	failed: boolean;
}) {
	const workspace = useWorkspaceAccess();
	const hidden = useCardHidden(kind);
	if (!workspace || hidden || (failed && kind !== "botRequests")) return null;
	switch (kind) {
		case "itemNotes":
			return (
				<div className="ps-(--sc-editorial-inset) pe-(--sc-editorial-edge)">
					<ItemToolCard args={args} result={result} />
				</div>
			);
		case "botOffers":
			return <OfferCard args={args} />;
		case "botRequests":
			return <RequestCard args={args} failed={failed} result={result} toolName={toolName} />;
		case "toolsAdded":
			return <ToolAddedCard args={args} result={result} toolName={toolName} />;
		default:
			return null;
	}
}

// ---- NO_REPLY ------------------------------------------------------------------------------------------------------

/** A bot chat's turn that had nothing to say: one quiet line that opens to its words. */
export function QuietReply({ text: words }: { text: string }) {
	const t = useT();
	const [open, setOpen] = useState(false);
	const body = withoutNoReplyTail(words).trim();
	return (
		<div className="ps-(--sc-editorial-inset) pe-(--sc-editorial-edge)" data-bot-quiet-reply>
			<Row icon={<Moon />} kind="quietRuns">
				{body ? (
					<DisclosureButton className="min-w-0" inline onToggle={() => setOpen(!open)} open={open}>
						<span className="truncate">{t("chat.botCards.quiet")}</span>
					</DisclosureButton>
				) : (
					<span className="truncate">{t("chat.botCards.quiet")}</span>
				)}
			</Row>
			{open && body && (
				<div className="ms-5.5 border-s-2 border-(--sc-line) ps-2 text-sc-sm text-(--sc-text-secondary)">
					<MarkdownRenderer content={body} />
				</div>
			)}
		</div>
	);
}

// ---- Run results (Orca's `bot-automation-result-note.ts`) -------------------------------------------------------

/**
 * A note the app or a bot mailed: the owner's item changes, a run result as its card, else the saved mail.
 */
export function BotNote({ message }: { message: AgentMessage }) {
	const itemsHidden = useCardHidden("itemNotes");
	const hidden = useCardHidden("runResults");
	const details = resultDetails(message);
	const app = text(details?.from) === "momo";
	if (app && text(details?.id).startsWith("item-")) return itemsHidden ? null : <ItemNote message={message} />;
	const result = app ? parseScheduleResultNote(text(details?.text)) : null;
	if (result) return hidden ? null : <RunResultNote answer={result.answer} name={result.name} />;
	return <MailNote message={message} />;
}

/** One of the bot's automations finished: its name and the first line of its answer, opening to the whole answer. */
function RunResultNote({ name, answer }: { name: string; answer: string }) {
	const t = useT();
	const [open, setOpen] = useState(false);
	const first = firstLine(answer);
	return (
		<div className="ps-(--sc-editorial-inset) pe-(--sc-editorial-edge)" data-bot-run-result>
			<Row icon={<CalendarClock />} kind="runResults">
				<DisclosureButton className="min-w-0" inline onToggle={() => setOpen(!open)} open={open}>
					<span className="truncate">{t("chat.botCards.runResult", { name })}</span>
				</DisclosureButton>
				{!open && first && (
					<div className="min-w-0 truncate text-(--sc-text-subtle) [&_p]:truncate" title={first}>
						<A2uiSurface
							className={PLAIN}
							fallback={<span>{first}</span>}
							messages={answerSurface("runResults", first, false)}
						/>
					</div>
				)}
			</Row>
			{open && (
				<div className="ms-5.5 border-s-2 border-(--sc-line) ps-2 text-sc-sm text-(--sc-text-secondary)">
					<A2uiSurface messages={answerSurface("runResults", answer, true)} />
				</div>
			)}
		</div>
	);
}
