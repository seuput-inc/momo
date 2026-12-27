/**
 * Subagent transcript renderer using the main chat's MessageBubble, ProcessGroup, and
 * ReadGroupCard components inside private tools/messages/session stores so owning-tab
 * streams never bleed into the subagent view.
 */

import { FileWarning, RefreshCw } from "lucide-react";
import { memo, type ReactNode, useCallback, useLayoutEffect, useMemo, useRef, useState } from "react";
import type { StoreApi } from "zustand/vanilla";
import type { AgentMessage } from "../../../shared/rpc-types";
import { errorDetail } from "../../lib/error-detail";
import { basename, extractResultImages, resultDetails } from "../../lib/format";
import { useT } from "../../lib/i18n";
import { pointerFocusMark } from "../../lib/pointer-focus";
import { createExtensionUiStore } from "../../stores/extension-ui";
import { createMessagesStore, type MessagesStore } from "../../stores/messages";
import { createSessionStore, type SessionStore } from "../../stores/session";
import {
	addRuntimeStore,
	type RuntimeStoreKey,
	replacedSessionResponse,
	type SessionRuntime,
	SessionRuntimeProvider,
	useRuntimeTabId,
	useSessionRuntime,
	useTabCommand,
} from "../../stores/session-runtime-context";
import { createSubagentsStore } from "../../stores/subagents";
import { createToolsStore, type ToolsStore } from "../../stores/tools";
import { useUiStore } from "../../stores/ui";
import { withoutBareNoReply } from "../chat/bots/quiet-turns";
import type { HistoryRow, WorkTurnRow } from "../chat/chat-stream-utils";
import type * as TranscriptViews from "../chat/subagent-transcript-views";
import { FirstTranscriptRows } from "../chat/TranscriptSlot";
import { useViewChunk, viewChunk } from "../chat/view-chunk";
import { Banner, Button, EmptyState, JumpToLatest, SkeletonRows } from "../common";
import { toggleSetItem } from "./panel-hooks";
import { useStickToBottom } from "./use-stick-to-bottom";
import type { SubagentTranscriptState } from "./use-subagent-transcript";

const PICTURE_CLASS = "max-h-48 max-w-64 rounded-(--sc-radius-md) border border-(--sc-line) object-contain";
const NO_KEYS: ReadonlySet<string> = new Set();
const LOADING_WIDTHS = [62, 88, 74, 45, 80, 58] as const;
const transcriptViews = viewChunk(() => import("../chat/subagent-transcript-views"));

interface PrivateStores {
	tools: StoreApi<ToolsStore>;
	messages: StoreApi<MessagesStore>;
	session: StoreApi<SessionStore>;
}

function hydrate(stores: PrivateStores, messages: AgentMessage[], live: boolean): void {
	stores.tools.getState().hydrateMessages(messages, { turnIsLive: live });
	stores.messages.setState({ messages });
}

function useSubagentRuntime({ messages, subagent }: SubagentTranscriptState, live: boolean): SessionRuntime {
	const owner = useSessionRuntime();
	const parent = subagent ? owner : null;
	const fallbackTabId = useRuntimeTabId();
	const command = useTabCommand();
	const [stores] = useState<PrivateStores>(() => {
		const created: PrivateStores = {
			tools: createToolsStore(),
			messages: createMessagesStore(),
			session: createSessionStore(),
		};
		const cwd = (parent?.stores.get("session") as StoreApi<SessionStore> | undefined)?.getState().cwd;
		if (cwd) created.session.setState({ cwd });
		hydrate(created, messages, live);
		return created;
	});
	const hydrated = useRef({ messages, live });
	useLayoutEffect(() => {
		if (hydrated.current.messages === messages && hydrated.current.live === live) return;
		hydrated.current = { messages, live };
		hydrate(stores, messages, live);
	}, [messages, live, stores]);
	return useMemo(() => {
		const all = new Map<RuntimeStoreKey, StoreApi<unknown>>(parent?.stores);
		all.set("tools", stores.tools as StoreApi<unknown>);
		all.set("messages", stores.messages as StoreApi<unknown>);
		all.set("session", stores.session as StoreApi<unknown>);
		if (subagent)
			return { tabId: parent?.tabId ?? fallbackTabId ?? "", command, stores: all, recovering: parent?.recovering };
		// A journal has no owner tab. An empty ID also prevents pane hooks falling back to the active tab.
		// Isolate pending forms and task replays even when tool IDs match the open conversation.
		const runtime: SessionRuntime = {
			readOnly: true,
			tabId: "",
			command: async request => replacedSessionResponse(request),
			stores: all,
		};
		addRuntimeStore(runtime, "extensionUi", createExtensionUiStore());
		addRuntimeStore(runtime, "subagents", createSubagentsStore(runtime.command));
		return runtime;
	}, [subagent, parent, fallbackTabId, command, stores]);
}

function SubagentToolMedia({
	row,
	results,
	views: { ToolImage, ToolResultMedia },
}: {
	row: Extract<HistoryRow, { kind: "process" }>;
	results: ReadonlyMap<string, { call: Record<string, unknown>; result: AgentMessage }>;
	views: typeof TranscriptViews;
}): ReactNode {
	const parts: ReactNode[] = [];
	for (const message of row.messages) {
		if (!Array.isArray(message.content)) continue;
		for (const block of message.content) {
			if (block.type !== "toolCall") continue;
			const found = results.get(block.id);
			if (!found || found.result.isError) continue;
			const mediaPath = resultDetails(found.result)?.mediaPath;
			const path = typeof mediaPath === "string" ? mediaPath : "";
			for (const image of extractResultImages(found.result)) {
				parts.push(
					<ToolImage
						className={PICTURE_CLASS}
						key={`${block.id}-${image.key}`}
						label={basename(path) || undefined}
						path={path}
						src={image.src}
					/>,
				);
			}
			parts.push(
				<ToolResultMedia
					args={found.call}
					key={`${block.id}-media`}
					result={found.result}
					toolName={found.result.toolName ?? block.name}
				/>,
			);
		}
	}
	return parts.length ? (
		<div className="omp-subagent-media ps-(--sc-editorial-inset) pe-(--sc-editorial-edge)">{parts}</div>
	) : null;
}

function pairResults(
	messages: readonly AgentMessage[],
): Map<string, { call: Record<string, unknown>; result: AgentMessage }> {
	const queued = new Map<string, AgentMessage[]>();
	for (const message of messages) {
		if (message.role !== "toolResult" || !message.toolCallId) continue;
		const list = queued.get(message.toolCallId);
		if (list) list.push(message);
		else queued.set(message.toolCallId, [message]);
	}
	const paired = new Map<string, { call: Record<string, unknown>; result: AgentMessage }>();
	for (const message of messages) {
		if (message.role !== "assistant" || !Array.isArray(message.content)) continue;
		for (const block of message.content) {
			if (block.type !== "toolCall") continue;
			const result = queued.get(block.id)?.shift();
			if (result) paired.set(block.id, { call: block.arguments, result });
		}
	}
	return paired;
}

export const SubagentTranscript = memo(function SubagentTranscript({
	live,
	transcript,
}: {
	live: boolean;
	transcript: SubagentTranscriptState;
}) {
	const t = useT();
	const { messages, loading, error } = transcript;
	const runtime = useSubagentRuntime(transcript, live);
	const views = useViewChunk(transcriptViews);
	const detail = useUiStore(s => s.transcriptDetail);
	const [expanded, setExpanded] = useState<ReadonlySet<string>>(NO_KEYS);
	const stick = useStickToBottom();

	const built = useRef<ReadonlyMap<string, HistoryRow>>(new Map());
	const { rows, keys } = useMemo(() => {
		if (!views) return { rows: [], keys: [] };
		const rowsNow = views.buildHistoryRows(withoutBareNoReply(messages), detail, NO_KEYS);
		const grouped = detail === "compact" ? rowsNow : (views.groupReadRows(rowsNow) as HistoryRow[]);
		const rowKeys = views.buildHistoryRowKeys(grouped);
		const reused = views.reuseTranscriptRows(built.current, grouped, rowKeys);
		built.current = new Map(reused.map((row, index) => [rowKeys[index] ?? "", row]));
		return { rows: reused, keys: rowKeys };
	}, [messages, detail, views]);

	const results = useMemo(() => pairResults(messages), [messages]);
	const { liveTail, lastWorkRow } = views?.liveWorkTail(rows, live, false) ?? { liveTail: false, lastWorkRow: -1 };
	const currentWork = liveTail ? lastWorkRow : rows.findLastIndex(row => row.kind === "process");
	const turnsRef = useRef<ReadonlyMap<HistoryRow, WorkTurnRow>>(new Map());
	const turnOfRow = useMemo(() => {
		if (views) turnsRef.current = views.workTurns(rows, live, messages, turnsRef.current);
		return turnsRef.current;
	}, [rows, live, messages, views]);

	const setProcessExpanded = useCallback(
		(key: string, open: boolean) =>
			setExpanded(current => (current.has(key) === open ? current : toggleSetItem(new Set(current), key))),
		[],
	);
	const skeleton = (
		<SkeletonRows className="px-3 py-3" label={t("subagent.loadingTranscript")} widths={LOADING_WIDTHS} />
	);

	return (
		<SessionRuntimeProvider runtime={runtime}>
			<div className="omp-transcript-editorial omp-subagent-conversation relative min-h-0 flex-1">
				<div
					aria-label={t("chat.transcript.label")}
					className="omp-transcript-scroll absolute inset-0 overflow-y-auto overscroll-contain"
					ref={stick.scrollerRef}
					role="region"
					tabIndex={0}
					{...stick.scrollerProps}
					{...pointerFocusMark}
				>
					<div className="py-2" ref={stick.contentRef}>
						{loading && messages.length === 0 && skeleton}
						{error &&
							(messages.length === 0 ? (
								<EmptyState
									actions={
										<Button icon={<RefreshCw />} onClick={transcript.reload} size="sm" variant="secondary">
											{t("common.retry")}
										</Button>
									}
									description={<span className="font-mono text-sc-xs select-text">{errorDetail(error)}</span>}
									icon={<FileWarning />}
									size="sm"
									title={t("subagent.transcriptFailed")}
								/>
							) : (
								<div className="px-(--sc-editorial-inset) pb-2">
									<Banner live title={t("subagent.transcriptFailed")} variant="warning">
										<span className="font-mono text-sc-xs select-text">{errorDetail(error)}</span>
									</Banner>
								</div>
							))}
						{!error && messages.length === 0 && (
							<p className="px-(--sc-editorial-inset) py-3 text-sc-sm text-(--sc-text-muted)">
								{t("subagent.noEntries")}
							</p>
						)}
						{!views && messages.length > 0 && <FirstTranscriptRows messages={messages} fallback={skeleton} />}
						{views &&
							rows.map((row, index) => {
								const key = keys[index] ?? String(index);
								return (
									<div
										className="omp-transcript-row w-full"
										data-row-key={key}
										data-transcript-kind={row.kind}
										key={key}
									>
										{row.kind === "message" ? (
											<>
												<views.MessageBubble
													message={row.message}
													reaction={row.reaction}
													runningIndicator="dot"
												/>
												{row.repeats && <views.FoldedReminders repeats={row.repeats} />}
											</>
										) : row.kind === "readGroup" ? (
											<views.ReadGroupCard entries={row.entries} runningIndicator="dot" usage={row.usage} />
										) : row.kind === "process" ? (
											<>
												<views.ProcessGroup
													expanded={expanded.has(key)}
													live={liveTail && index === lastWorkRow}
													onExpandedChange={setProcessExpanded}
													row={row}
													rowKey={key}
													superseded={index < currentWork}
													turn={turnOfRow.get(row)?.turn}
													endsTurn={turnOfRow.get(row)?.last ?? true}
												/>
												{!expanded.has(key) && (
													<SubagentToolMedia results={results} row={row} views={views} />
												)}
											</>
										) : null}
									</div>
								);
							})}
						{transcript.hasMore && (
							<div className="flex justify-center px-(--sc-editorial-inset) py-2">
								<Button
									icon={<RefreshCw />}
									loading={transcript.busy}
									onClick={transcript.loadMore}
									size="sm"
									variant="secondary"
								>
									{t("subagent.loadMore")}
								</Button>
							</div>
						)}
					</div>
				</div>
				<JumpToLatest className="bottom-3" onClick={stick.jumpToLatest} pinned={stick.pinned} />
			</div>
		</SessionRuntimeProvider>
	);
});
