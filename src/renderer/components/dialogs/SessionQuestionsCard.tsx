/**
 * Inline Question Card for pending bot item questions and connector access requests belonging to this chat.
 * Renders directly inside the active chat's AskDockSlot above the composer so the user never has to detour into the
 * Question Inbox just to read or answer a question from the current chat.
 *
 * Yields while a blocking turn-level `ExtensionDialog` request (approval / ask / form) is open in the same tab so
 * only one prompt card occupies the dock at a time. The body chunk loads lazily only once this chat actually has a
 * pending question, keeping the first-screen bundle unchanged.
 */
import { Suspense } from "react";
import { useSessionInlineQuestions } from "../../hooks/use-question-inbox";
import { lazyChunk } from "../../lib/chunk-load";
import { useExtensionUiStore } from "../../stores/extension-ui";
import { useAskDock } from "./ask-dock";
import { isDialogRequest } from "./ExtensionDialog";

const SessionQuestionsCardBody = lazyChunk(() =>
	import("./SessionQuestionsCardBody").then(m => ({ default: m.SessionQuestionsCardBody })),
);

export function SessionQuestionsCard({ tabId }: { tabId: string }) {
	const dock = useAskDock();
	const ownBlockingCard = useExtensionUiStore(state =>
		state.pendingRequests.some(req => isDialogRequest(req) && !Object.hasOwn(state.loginRequestIds, req.id)),
	);
	const rows = useSessionInlineQuestions(tabId);
	if (!dock || ownBlockingCard || rows.length === 0) return null;
	return (
		<Suspense fallback={null}>
			<SessionQuestionsCardBody dock={dock} rows={rows} tabId={tabId} />
		</Suspense>
	);
}
