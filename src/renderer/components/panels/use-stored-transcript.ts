import { useCallback, useEffect, useRef, useState } from "react";
import { readTranscriptSnapshot } from "../../lib/transcript-snapshot";
import { causeMessage } from "./panel-hooks";
import type { SubagentTranscriptState } from "./use-subagent-transcript";

/**
 * Reads a stored session's transcript from its journal (`sessions.messages`), painting any
 * cached snapshot immediately and replacing it once loaded. Bumping `version` re-reads it.
 */
export function useStoredTranscript(
	sessionPath: string,
	device: string | undefined,
	version?: unknown,
): SubagentTranscriptState {
	const [state, setState] = useState(() => ({
		messages: readTranscriptSnapshot({ sessionPath, ...(device === undefined ? {} : { device }) })?.messages ?? [],
		loading: true,
		error: null as string | null,
	}));
	const generation = useRef(0);
	const load = useCallback(() => {
		const mine = ++generation.current;
		setState(prev => (prev.error === null ? prev : { ...prev, loading: true, error: null }));
		window.omp.sessions.messages(sessionPath, device).then(
			messages => {
				if (mine === generation.current) setState({ messages, loading: false, error: null });
			},
			cause => {
				if (mine === generation.current)
					setState(prev => ({ ...prev, loading: false, error: causeMessage(cause) }));
			},
		);
	}, [sessionPath, device]);
	// biome-ignore lint/correctness/useExhaustiveDependencies: `version` only triggers a re-read.
	useEffect(() => {
		load();
		return () => {
			generation.current++;
		};
	}, [load, version]);
	return { ...state, busy: false, hasMore: false, loadMore: () => undefined, reload: load };
}
