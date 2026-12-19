/**
 * Subagent transcript hook backed by the owning tab's held transcripts (`subagent-transcripts.ts`):
 * shows held pages immediately, follows running agents while visible, and registers `task` tool calls.
 */

import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import type { AgentMessage, SubagentSnapshot } from "../../../shared/rpc-types";
import { pollWhileVisible } from "../../lib/visible-poll";
import { useRuntimeTabId, withSessionRuntime } from "../../stores/session-runtime-context";
import type { HeldTranscript } from "../../stores/subagent-transcripts";
import { settledMark, useSubagentsStore } from "../../stores/subagents";
import { causeMessage } from "./panel-hooks";
import { isLiveSubagentStatus, registerTranscriptToolCalls } from "./subagent-graph";

const FOLLOW_INTERVAL_MS = 4000;

export interface SubagentTranscriptState {
	/** Only a real subagent can borrow its owner's runtime. */
	subagent?: true;
	loading: boolean;
	busy: boolean;
	messages: AgentMessage[];
	error: string | null;
	hasMore: boolean;
	loadMore: () => void;
	reload: () => void;
}

type PageState = Omit<SubagentTranscriptState, "loadMore" | "reload">;
type ReadKind = "follow" | "more" | "restart";

const INITIAL: PageState = { loading: true, busy: false, messages: [], hasMore: true, error: null };
const heldPage = (held: HeldTranscript | undefined): PageState =>
	held ? { loading: false, busy: false, messages: held.messages, hasMore: true, error: null } : INITIAL;

export function useSubagentTranscript(agent: SubagentSnapshot): SubagentTranscriptState {
	const transcripts = useSubagentsStore(state => state.transcripts);
	const tabId = useRuntimeTabId();
	const live = isLiveSubagentStatus(agent.status);
	const settled = settledMark(agent);
	const generation = useRef(0);
	const loadingRef = useRef(false);
	const [state, setState] = useState<PageState>(() => heldPage(transcripts.held(agent.id)));

	const registerCalls = useCallback(
		(messages: AgentMessage[]) => {
			if (tabId) withSessionRuntime(tabId, () => registerTranscriptToolCalls(agent.id, messages));
			else registerTranscriptToolCalls(agent.id, messages);
		},
		[agent.id, tabId],
	);

	const load = useCallback(
		async (kind: ReadKind) => {
			if (loadingRef.current) return;
			loadingRef.current = true;
			const version = generation.current;
			if (kind !== "follow") setState(prev => ({ ...prev, busy: true, error: null }));
			try {
				const read = await transcripts.read(agent.id, {
					sessionFile: agent.sessionFile,
					settled: kind === "follow" ? settled : undefined,
					restart: kind === "restart",
				});
				if (version !== generation.current) return;
				registerCalls(read.incoming);
				setState(prev => {
					const hasMore = read.incoming.length > 0;
					if (
						read.messages === prev.messages &&
						hasMore === prev.hasMore &&
						!prev.loading &&
						!prev.busy &&
						prev.error === null
					)
						return prev;
					return { loading: false, busy: false, messages: read.messages, hasMore, error: null };
				});
			} catch (cause) {
				if (version === generation.current)
					setState(prev => ({ ...prev, loading: false, busy: false, hasMore: false, error: causeMessage(cause) }));
			} finally {
				if (version === generation.current) loadingRef.current = false;
			}
		},
		[agent.id, agent.sessionFile, settled, transcripts, registerCalls],
	);

	useEffect(() => {
		generation.current++;
		loadingRef.current = false;
		const held = transcripts.held(agent.id);
		setState(heldPage(held));
		if (held) registerCalls(held.messages);
		return () => {
			generation.current++;
		};
	}, [agent.id, transcripts, registerCalls]);

	const progressMark = `${agent.status}:${agent.lastUpdate}:${agent.progress?.requests ?? 0}:${agent.progress?.toolCount ?? 0}`;
	// biome-ignore lint/correctness/useExhaustiveDependencies: progressMark is the trigger, not a value read.
	useEffect(() => {
		void load("follow");
	}, [progressMark, load]);
	useEffect(() => (live ? pollWhileVisible(() => void load("follow"), FOLLOW_INTERVAL_MS) : undefined), [live, load]);

	return useMemo(
		() => ({
			...state,
			subagent: true as const,
			hasMore: state.hasMore && !live,
			loadMore: () => void load("more"),
			reload: () => void load("restart"),
		}),
		[state, live, load],
	);
}
