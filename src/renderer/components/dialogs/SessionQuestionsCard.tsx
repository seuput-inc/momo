/**
 * Inline Question Card for pending bot item questions and connector access requests belonging to this chat.
 * Renders directly inside the active chat's AskDockSlot above the composer so the user never has to detour into the
 * Question Inbox just to read or answer a question from the current chat.
 *
 * Yields while a blocking turn-level `ExtensionDialog` request (approval / ask / form) is open in the same tab so
 * only one prompt card occupies the dock at a time. The body chunk loads lazily via `loadDeferredChunk` only once
 * this chat actually has a pending question, keeping the first-screen bundle unchanged and surfacing an inline Retry
 * notice (plus WorkBoard fallback) if the chunk fails to load.
 */
import { type ComponentType, useEffect, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { type SessionInlineQuestionRow, useSessionInlineQuestions } from "../../hooks/use-question-inbox";
import { loadDeferredChunk } from "../../lib/deferred-chunk";
import { useT } from "../../lib/i18n";
import { useExtensionUiStore } from "../../stores/extension-ui";
import {
	setInlineQuestionsCollapsed,
	setInlineQuestionsLoadFailed,
	useInlineQuestionsUi,
} from "../../stores/inline-questions";
import { Button, InlineNotice } from "../common";
import { useAskDock } from "./ask-dock";
import { isDialogRequest } from "./ExtensionDialog";

type BodyProps = {
	tabId: string;
	dock: HTMLElement;
	rows: readonly SessionInlineQuestionRow[];
};
type BodyComponent = ComponentType<BodyProps>;

const defaultLoadBody = (): Promise<BodyComponent> =>
	import("./SessionQuestionsCardBody").then(m => m.SessionQuestionsCardBody);

let loadedBody: BodyComponent | null = null;

/** Identifies one specific question revision so replacements on the same item trigger auto-expand. */
export function questionRevision(row: SessionInlineQuestionRow): string {
	if (row.source === "item") {
		return `${row.key}#${row.item.question.id ?? ""}:${row.item.question.text}`;
	}
	return `${row.key}#${row.askedAt ?? ""}`;
}

export function SessionQuestionsCard({
	tabId,
	loadBody,
}: {
	tabId: string;
	/** Test hook to override the deferred chunk loader. */
	loadBody?: () => Promise<BodyComponent>;
}) {
	const t = useT();
	const dock = useAskDock();
	const ownBlockingCard = useExtensionUiStore(state =>
		state.pendingRequests.some(req => isDialogRequest(req) && !Object.hasOwn(state.loginRequestIds, req.id)),
	);
	const rows = useSessionInlineQuestions(tabId);
	const seenRevisionsRef = useRef<Set<string>>(new Set());
	const [Body, setBody] = useState<BodyComponent | null>(() => (loadBody ? null : loadedBody));
	const [retry, setRetry] = useState<(() => void) | null>(null);

	// Track question revisions across the tab's lifetime (even across empty -> non-empty transitions):
	// auto-expand whenever a new question arrives, an existing item gets a revised question, or the queue refills.
	useEffect(() => {
		if (rows.length === 0) {
			seenRevisionsRef.current = new Set();
			if (useInlineQuestionsUi.getState().collapsedByTab[tabId]) {
				setInlineQuestionsCollapsed(tabId, false);
			}
			return;
		}
		const nextRevisions = new Set(rows.map(questionRevision));
		let arrived = false;
		for (const revision of nextRevisions) {
			if (!seenRevisionsRef.current.has(revision)) {
				arrived = true;
				break;
			}
		}
		seenRevisionsRef.current = nextRevisions;
		if (arrived && useInlineQuestionsUi.getState().collapsedByTab[tabId]) {
			setInlineQuestionsCollapsed(tabId, false);
		}
	}, [rows, tabId]);

	const active = Boolean(dock && !ownBlockingCard && rows.length > 0);
	useEffect(() => {
		if (!active) {
			setInlineQuestionsLoadFailed(tabId, false);
			return;
		}
		if (Body) {
			setInlineQuestionsLoadFailed(tabId, false);
			return;
		}
		const loader = loadBody ?? defaultLoadBody;
		return loadDeferredChunk({
			load: loader,
			onLoaded: component => {
				if (!loadBody) loadedBody = component;
				setRetry(null);
				setInlineQuestionsLoadFailed(tabId, false);
				setBody(() => component);
			},
			onFailed: again => {
				setInlineQuestionsLoadFailed(tabId, true);
				setRetry(() => again);
			},
			canRetryOnInteraction: () => false,
			start: "now",
		});
	}, [active, Body, loadBody, tabId]);

	if (!active || !dock) return null;
	if (Body) return <Body dock={dock} rows={rows} tabId={tabId} />;
	if (retry) {
		return createPortal(
			<div className="mb-2" data-session-question-load-error>
				<InlineNotice
					action={
						<Button
							data-inline-question-retry
							onClick={() => {
								setRetry(null);
								retry();
							}}
							size="sm"
						>
							{t("common.retry")}
						</Button>
					}
					live
					title={t("common.loadFailed")}
					tone="danger"
				/>
			</div>,
			dock,
		);
	}
	return null;
}
