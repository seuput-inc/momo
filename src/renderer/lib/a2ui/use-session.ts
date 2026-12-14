/**
 * The A2UI session of the tab a component renders in: one `A2uiSession` per tab runtime, synced with that tab's
 * transcript (committed and live messages) and the `a2ui` calls whose arguments still stream (docs/design/a2ui.md §2).
 */

import { useContext, useLayoutEffect } from "react";
import { a2uiToolArgs } from "../../../../resources/gui-bridge/modes/a2ui-contracts";
import { type MessagesStore, useMessagesStore } from "../../stores/messages";
import { SessionRuntimeContext } from "../../stores/session-runtime-context";
import { callIdOfEntryKey, type ToolsStore, useToolsStore } from "../../stores/tools";
import { uiLocale } from "../format";
import { A2uiSession, a2uiCalls } from "./session";

interface Replay {
	session: A2uiSession;
	// Do not keep the tab's history or tool results alive after it dehydrates.
	last?: {
		messages: WeakRef<MessagesStore["messages"]>;
		liveMessages: WeakRef<MessagesStore["liveMessages"]>;
		liveTools: WeakRef<ToolsStore["liveTools"]>;
	};
}

const sessions = new WeakMap<object, Replay>();
/** Tests and the start-up race render outside a tab runtime: they share one session. */
const NO_RUNTIME = {};

export function useA2uiSession(): A2uiSession {
	const owner = useContext(SessionRuntimeContext) ?? NO_RUNTIME;
	const known = sessions.get(owner);
	const replay: Replay = known ?? { session: new A2uiSession(uiLocale()) };
	if (!known) sessions.set(owner, replay);
	const messages = useMessagesStore(s => s.messages);
	const liveMessages = useMessagesStore(s => s.liveMessages);
	const liveTools = useToolsStore(s => s.liveTools);
	// Virtualization can mount several cards together. Walk and fold this store snapshot
	// only once, in the commit (an abandoned render must not advance the session).
	useLayoutEffect(() => {
		const last = replay.last;
		if (
			last?.messages.deref() === messages &&
			last.liveMessages.deref() === liveMessages &&
			last.liveTools.deref() === liveTools
		)
			return;
		const streaming = [...liveTools].flatMap(([key, entry]) => {
			const args = entry.status === "pending" && a2uiToolArgs(entry.toolName, entry.args);
			return args ? [{ id: callIdOfEntryKey(key), key, args }] : [];
		});
		replay.session.sync(a2uiCalls([...messages, ...liveMessages], streaming));
		replay.last = {
			messages: new WeakRef(messages),
			liveMessages: new WeakRef(liveMessages),
			liveTools: new WeakRef(liveTools),
		};
	}, [replay, messages, liveMessages, liveTools]);
	return replay.session;
}
