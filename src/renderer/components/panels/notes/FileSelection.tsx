/** Selection actions in the Files viewer: "Add to chat" and, in Markdown/code views, "Add note". */
import { MessageSquarePlus } from "lucide-react";
import { type RefObject, useState } from "react";
import { useT } from "../../../lib/i18n";
import { quoteExcerpt } from "../../../lib/review-notes";
import { type NoteLines, useReviewNotesStore } from "../../../stores/review-notes";
import { useTabsStore } from "../../../stores/tabs";
import { Modal, type SelectionAction, SelectionActions, useCopySelectionAction } from "../../common";
import { workspaceRelativePath } from "../FilesPanel";
import { useAddToChat } from "./AddToChat";
import { NoteEditor, useNotesOwner } from "./ReviewNotes";

function lineOf(node: Node): number | null {
	const el = node instanceof Element ? node : node.parentElement;
	const value = el?.closest<HTMLElement>("[data-line]")?.dataset.line;
	return value ? Number(value) : null;
}

export function selectedLines(range: Range): NoteLines | null {
	const start = lineOf(range.startContainer);
	let end = lineOf(range.endContainer);
	if (start === null || end === null) return null;
	if (end > start && range.endOffset === 0) end -= 1;
	return { start: Math.min(start, end), end: Math.max(start, end) };
}

export function FileSelectionActions({
	rootRef,
	path,
	notes,
}: {
	rootRef: RefObject<HTMLElement | null>;
	path: string;
	notes?: { markdown: boolean };
}) {
	const t = useT();
	const { tabId, owner } = useNotesOwner();
	const cwd = useTabsStore(state => state.tabs.find(tab => tab.id === tabId)?.cwd ?? "");
	const addToChat = useAddToChat(tabId);
	const copy = useCopySelectionAction();
	const [noting, setNoting] = useState<{ excerpt: string; lines: NoteLines | null } | null>(null);
	const actions: SelectionAction[] = [addToChat.action, copy];
	if (notes && owner) {
		actions.unshift({
			id: "note",
			label: t("reviewNotes.addNote"),
			icon: <MessageSquarePlus />,
			run: (excerpt, _button, range) => setNoting({ excerpt, lines: selectedLines(range) }),
		});
	}
	return (
		<>
			<SelectionActions actions={actions} rootRef={rootRef} />
			{addToChat.menu}
			<Modal
				bodyClassName="p-0"
				onClose={() => setNoting(null)}
				open={noting !== null}
				title={t("reviewNotes.noteOnSelection")}
			>
				{noting && notes && owner && (
					<NoteEditor
						context={
							<blockquote className="max-h-32 overflow-y-auto whitespace-pre-wrap border-l-2 border-(--sc-line-strong) pl-2 text-sc-sm text-(--sc-text-muted)">
								{quoteExcerpt(noting.excerpt).replace(/^> ?/gm, "")}
							</blockquote>
						}
						label={t("reviewNotes.noteOnSelection")}
						onCancel={() => setNoting(null)}
						onSave={body => {
							useReviewNotesStore.getState().add({
								owner,
								anchor: {
									kind: "text",
									path: workspaceRelativePath(path, cwd) || path,
									markdown: notes.markdown,
									lines: noting.lines,
									excerpt: noting.excerpt,
								},
								body,
							});
							setNoting(null);
						}}
					/>
				)}
			</Modal>
		</>
	);
}
