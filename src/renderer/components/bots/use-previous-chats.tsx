import { History } from "lucide-react";
import { Suspense, useState } from "react";
import type { Bot } from "../../../shared/bots";
import type { SessionInfo } from "../../../shared/ipc-types";
import { normalizeSessionPathKey, type SessionPathMatchOptions } from "../../../shared/session-path-match";
import { replacementChat } from "../../lib/bot-session";
import { lazyChunk } from "../../lib/chunk-load";
import { useT } from "../../lib/i18n";
import { sessionDisplayTitle } from "../../lib/session-title";
import { sessionPathOptionsForDevice } from "../../stores/remote";
import { sessionListFeed } from "../../stores/session-list";
import { type ContextMenuItem, ListRow, Sheet, TimeAgo } from "../common";

const SessionPeekSheet = lazyChunk(() =>
	import("../board/SessionPeekSheet").then(m => ({ default: m.SessionPeekSheet })),
);

interface PreviousChat {
	path: string;
	device?: string;
	title: string;
	modified?: string;
	current: string;
	session?: SessionInfo;
}

export function PreviousChatPeek({
	chat,
	onClose,
}: {
	chat: Pick<PreviousChat, "path" | "title" | "device">;
	onClose: () => void;
}) {
	return (
		<Suspense fallback={null}>
			<SessionPeekSheet card={{ sessionPath: chat.path, device: chat.device }} title={chat} onClose={onClose} />
		</Suspense>
	);
}

// The sidebar searches every bot on each keystroke. The feed replaces the
// array on change, so all bots on one host can share its path index.
const indexes = new WeakMap<
	readonly SessionInfo[],
	{ device?: string; windows?: boolean; rows: Map<string, SessionInfo> }
>();

function historyIndex(sessions: readonly SessionInfo[], device?: string, options?: SessionPathMatchOptions) {
	const cached = indexes.get(sessions);
	if (cached && cached.device === device && cached.windows === options?.windows) return cached.rows;
	const rows = new Map<string, SessionInfo>();
	for (const row of sessions) {
		if (row.device && row.device !== device) continue;
		rows.set(normalizeSessionPathKey(row.path, options), row);
		if (row.viewPath) rows.set(normalizeSessionPathKey(row.viewPath, options), row);
	}
	indexes.set(sessions, { device, windows: options?.windows, rows });
	return rows;
}

// The feed groups reopen IDs. Stored transcript reads take the catalog's path,
// never the current tab, a live lane's sessionRef or the replacement ID.
export function previousChats(
	bot: Bot,
	sessions: readonly SessionInfo[],
	options = sessionPathOptionsForDevice(bot.device),
): PreviousChat[] {
	if (!bot.sessionAliases) return [];
	const keys = Object.keys(bot.sessionAliases);
	if (!keys.length) return [];
	const byKey = historyIndex(sessions, bot.device, options);
	const key = (value: string) => normalizeSessionPathKey(value, options);
	const chats = new Map<string, PreviousChat>();
	for (const old of keys) {
		const current = replacementChat(bot, old, options);
		if (!current) continue;
		const row = byKey.get(key(old));
		const stored = row?.path ?? old;
		// A journal-shaped alias alone does not grant access to a bot-owned journal.
		const listedJournal = row?.catalogHistory && !row.botChatId && stored.startsWith("momo-journal:");
		if (!/\.jsonl$/i.test(stored) && !listedJournal) continue;
		chats.set(key(stored), {
			current,
			session: row,
			path: stored,
			device: bot.device,
			title: row ? sessionDisplayTitle(row, "") : "",
			modified: row?.modified,
		});
	}
	return [...chats.values()];
}

export function usePreviousChats() {
	const t = useT();
	const [choices, setChoices] = useState<PreviousChat[]>([]);
	const label = t("bots.chats.previous");
	const menusFor = (bot: Bot, history?: PreviousChat[]) => {
		const options = sessionPathOptionsForDevice(bot.device);
		const key = (path: string) => normalizeSessionPathKey(path, options);
		const rows =
			history ??
			(bot.sessionAliases
				? previousChats(bot, sessionListFeed("global", bot.device).store.getState().sessions)
				: []);
		const byCurrent = new Map<string, PreviousChat[]>();
		for (const chat of rows) {
			const id = key(chat.current);
			const list = byCurrent.get(id);
			if (list) list.push(chat);
			else byCurrent.set(id, [chat]);
		}
		return (path: string | null): ContextMenuItem[] => {
			const chats = path && byCurrent.get(key(path));
			return chats ? [{ id: "previous", label, icon: History, onSelect: () => setChoices(chats) }] : [];
		};
	};
	const close = () => setChoices([]);
	const [first] = choices;
	const overlay =
		first && choices.length === 1 ? (
			<PreviousChatPeek chat={{ ...first, title: first.title || label }} onClose={close} />
		) : choices.length > 1 ? (
			<Sheet open onClose={close} title={label} size="sm">
				{choices.map((chat, index) => (
					<ListRow
						key={chat.path}
						leading={index + 1}
						title={chat.title || t("bots.chats.untitled")}
						meta={chat.modified && <TimeAgo iso={chat.modified} />}
						onClick={() => setChoices([chat])}
					/>
				))}
			</Sheet>
		) : null;
	const matches = (history: PreviousChat[], needle: string, sidebar = false) =>
		!needle
			? []
			: history
					.filter(chat =>
						[chat.title, chat.session?.autoTitle, chat.session?.firstMessage].some(text =>
							text?.toLocaleLowerCase().includes(needle),
						),
					)
					.map(chat => (
						<ListRow
							key={chat.path}
							rowProps={{ "data-previous-chat": true }}
							buttonProps={{
								"aria-label": chat.title ? `${label} · ${chat.title}` : label,
								...(sidebar && {
									"data-roving-item": `session:previous:${chat.device ?? ""}:${chat.path}`,
									tabIndex: -1,
								}),
							}}
							leading={<History aria-hidden className="size-(--sc-icon-sm)" />}
							title={chat.title || label}
							meta={chat.title && label}
							size="sm"
							onClick={() => setChoices([chat])}
						/>
					));
	return { menusFor, overlay, matches };
}
