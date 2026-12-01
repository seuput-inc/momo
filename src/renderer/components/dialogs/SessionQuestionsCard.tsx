/**
 * Inline Question Card host for pending bot item questions and connector access requests belonging to this chat.
 * Renders directly inside the active chat's AskDockSlot above the composer so the user never has to detour into the
 * Question Inbox just to read or answer a question from the current chat.
 *
 * Priority: yields to blocking turn-level prompts (`ExtensionDialog` and hidden children's `ChildAsks`) so a blocking
 * approval is never hidden behind a non-blocking item question. Loads its body chunk via one `loadDeferredChunk`
 * boundary only once this chat actually has pending questions, keeping the first-screen bundle lean and surfacing an
 * inline Retry notice (plus WorkBoard fallback via `loadFailedByTab`) if loading fails.
 */
import { type ComponentType, useEffect, useMemo, useState } from "react";
import { createPortal } from "react-dom";
import { useSessionQuestions } from "../../hooks/use-question-inbox";
import { loadDeferredChunk } from "../../lib/deferred-chunk";
import { useT } from "../../lib/i18n";
import type { QuestionRow } from "../../lib/question-inbox";
import { useExtensionUiStore } from "../../stores/extension-ui";

export type SessionInlineQuestionRow = Extract<QuestionRow, { source: "item" | "access" }>;

import { useInlineQuestionsUi } from "../../stores/inline-questions";
import { Button, InlineNotice } from "../common";
import { useChildAsking } from "./ChildAsks";
import { isDialogRequest } from "./ExtensionDialog";
import { useAskDock } from "./prompt/ask-dock";

function setTabLoadFailed(tabId: string, failed: boolean): void {
	useInlineQuestionsUi.setState(s =>
		(s.loadFailedByTab[tabId] ?? false) === failed
			? s
			: { loadFailedByTab: { ...s.loadFailedByTab, [tabId]: failed } },
	);
}

function syncRevisions(tabId: string, revisions: readonly string[]): void {
	useInlineQuestionsUi.setState(s => {
		if (revisions.length === 0) {
			if (!(s.seenRevisionsByTab[tabId]?.length || s.collapsedByTab[tabId])) return s;
			return {
				seenRevisionsByTab: { ...s.seenRevisionsByTab, [tabId]: [] },
				collapsedByTab: { ...s.collapsedByTab, [tabId]: false },
			};
		}
		const prev = s.seenRevisionsByTab[tabId] ?? [];
		const prevSet = new Set(prev);
		const arrived = revisions.some(rev => !prevSet.has(rev));
		if (!arrived && prev.length === revisions.length) return s;
		return {
			seenRevisionsByTab: { ...s.seenRevisionsByTab, [tabId]: [...revisions] },
			...(arrived && s.collapsedByTab[tabId] ? { collapsedByTab: { ...s.collapsedByTab, [tabId]: false } } : {}),
		};
	});
}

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
	const childAsking = useChildAsking(tabId);
	const sessionRows = useSessionQuestions(tabId);
	const rows = useMemo(
		() =>
			sessionRows.filter((row): row is SessionInlineQuestionRow => row.source === "item" || row.source === "access"),
		[sessionRows],
	);
	const [Body, setBody] = useState<BodyComponent | null>(() => (loadBody ? null : loadedBody));
	const [retry, setRetry] = useState<(() => void) | null>(null);

	// Persist seen revisions in the store per tab so switching tabs away and back keeps a collapsed card folded,
	// while a same-item revision or a 0 -> >0 refill auto-expands.
	useEffect(() => {
		syncRevisions(tabId, rows.map(questionRevision));
	}, [rows, tabId]);

	const active = Boolean(dock && !ownBlockingCard && !childAsking && rows.length > 0);
	useEffect(() => {
		if (!active) {
			setTabLoadFailed(tabId, false);
			return;
		}
		if (Body) {
			setTabLoadFailed(tabId, false);
			return;
		}
		const loader = loadBody ?? defaultLoadBody;
		return loadDeferredChunk({
			load: loader,
			onLoaded: component => {
				if (!loadBody) loadedBody = component;
				setRetry(null);
				setTabLoadFailed(tabId, false);
				setBody(() => component);
			},
			onFailed: again => {
				setTabLoadFailed(tabId, true);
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
