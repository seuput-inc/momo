import { History } from "lucide-react";
import { lazy, Suspense, useState } from "react";
import type { Bot } from "../../../shared/bots";
import type { SessionInfo } from "../../../shared/ipc-types";
import { normalizeSessionPathKey, sameSessionPath } from "../../../shared/session-path-match";
import { replacementChat } from "../../lib/bot-session";
import { useT } from "../../lib/i18n";
import { sessionDisplayTitle } from "../../lib/session-title";
import { sessionPathOptionsForDevice } from "../../stores/remote";
import { sessionListFeed } from "../../stores/session-list";
import { type ContextMenuItem, ListRow, Sheet, TimeAgo } from "../common";

const SessionPeekSheet = lazy(() => import("../board/SessionPeekSheet").then(m => ({ default: m.SessionPeekSheet })));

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

// The feed groups reopen IDs. Stored transcript reads take the catalog's path,
// never the current tab, a live lane's sessionRef or the replacement ID.
export function previousChats(bot: Bot, sessions: readonly SessionInfo[]): PreviousChat[] {
	if (!bot.sessionAliases) return [];
	const options = sessionPathOptionsForDevice(bot.device);
	const keys = Object.keys(bot.sessionAliases);
	if (!keys.length) return [];
	const byKey = new Map<string, SessionInfo>();
	const key = (value: string) => normalizeSessionPathKey(value, options);
	for (const row of sessions) {
		if (row.device && row.device !== bot.device) continue;
		byKey.set(key(row.path), row);
		if (row.viewPath) byKey.set(key(row.viewPath), row);
	}
	const chats = new Map<string, PreviousChat>();
	for (const old of keys) {
		const current = replacementChat(bot, old, options);
		if (!current) continue;
		const row = byKey.get(key(old));
		const stored = row?.path ?? old;
		// A journal-shaped alias alone does not grant access to a bot-owned journal.
		const listedJournal = row?.catalogHistory && !row.botChatId && stored.startsWith("momo-journal:");
		if (!stored.endsWith(".jsonl") && !listedJournal) continue;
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
	const menuItems = (bot: Bot, path: string | null, history?: PreviousChat[]): ContextMenuItem[] => {
		if (!path || !bot.sessionAliases) return [];
		const options = sessionPathOptionsForDevice(bot.device);
		const chats = (
			history ?? previousChats(bot, sessionListFeed("global", bot.device).store.getState().sessions)
		).filter(chat => sameSessionPath(chat.current, path, options));
		return chats.length ? [{ id: "previous", label, icon: History, onSelect: () => setChoices(chats) }] : [];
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
	const matches = (history: PreviousChat[], needle: string) =>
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
							leading={<History aria-hidden className="size-(--sc-icon-sm)" />}
							title={chat.title || label}
							size="sm"
							onClick={() => setChoices([chat])}
						/>
					));
	return { menuItems, overlay, matches };
}
