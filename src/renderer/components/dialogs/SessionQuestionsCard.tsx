/**
 * Inline card host for connector access requests above the chat composer,
 * yielding to blocking prompts and lazy-loading its body chunk on first demand.
 */
import { type ComponentType, useEffect, useMemo, useState } from "react";
import { createPortal } from "react-dom";
import { useSessionQuestions } from "../../hooks/use-question-inbox";
import { loadDeferredChunk } from "../../lib/deferred-chunk";
import { useT } from "../../lib/i18n";
import type { QuestionRow } from "../../lib/question-inbox";
import { useExtensionUiStore } from "../../stores/extension-ui";
import { useInlineQuestionsUi } from "../../stores/inline-questions";
import { Button, InlineNotice } from "../common";
import { useChildAsking } from "./ChildAsks";
import { isDialogRequest } from "./ExtensionDialog";
import { useAskDock } from "./prompt/ask-dock";

export type SessionInlineQuestionRow = Extract<QuestionRow, { source: "access" }>;
type BodyComponent = ComponentType<{ tabId: string; dock: HTMLElement; rows: readonly SessionInlineQuestionRow[] }>;

const defaultLoadBody = (): Promise<BodyComponent> =>
	import("./SessionQuestionsCardBody").then(m => m.SessionQuestionsCardBody);
let loadedBody: BodyComponent | null = null;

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

export const questionRevision = (row: SessionInlineQuestionRow): string => `${row.key}#${row.askedAt ?? ""}`;

export function SessionQuestionsCard({ tabId, loadBody }: { tabId: string; loadBody?: () => Promise<BodyComponent> }) {
	const t = useT();
	const dock = useAskDock();
	const ownBlockingCard = useExtensionUiStore(state =>
		state.pendingRequests.some(req => isDialogRequest(req) && !Object.hasOwn(state.loginRequestIds, req.id)),
	);
	const childAsking = useChildAsking(tabId);
	const sessionRows = useSessionQuestions(tabId);
	const rows = useMemo(
		() => sessionRows.filter((row): row is SessionInlineQuestionRow => row.source === "access"),
		[sessionRows],
	);
	const [Body, setBody] = useState<BodyComponent | null>(() => (loadBody ? null : loadedBody));
	const [retry, setRetry] = useState<(() => void) | null>(null);

	useEffect(() => {
		syncRevisions(tabId, rows.map(questionRevision));
	}, [rows, tabId]);

	const active = Boolean(dock && !ownBlockingCard && !childAsking && rows.length > 0);
	useEffect(() => {
		if (!active || Body) {
			setTabLoadFailed(tabId, false);
			return;
		}
		return loadDeferredChunk({
			load: loadBody ?? defaultLoadBody,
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
	if (!retry) return null;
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
