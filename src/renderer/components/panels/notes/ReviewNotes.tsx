/** Review notes UI (`stores/review-notes.ts`): note editor, note card, send menu, and Changes notes shelf. */
import { MessageSquareText, MoreHorizontal, Pencil, Send, Trash2 } from "lucide-react";
import { type ReactNode, useMemo, useState } from "react";
import { handToComposer } from "../../../lib/composer-handoff";
import { useT } from "../../../lib/i18n";
import { isImeKeyEvent } from "../../../lib/ime";
import { formatFileNote, noteLabel, reviewNotesMessage } from "../../../lib/review-notes";
import { notesOf, notesOwner, type ReviewNote, useReviewNotesStore } from "../../../stores/review-notes";
import { useRuntimeTabId } from "../../../stores/session-runtime-context";
import { useTabsStore } from "../../../stores/tabs";
import { toast } from "../../../stores/toast";
import {
	Badge,
	Button,
	Collapse,
	ConfirmDialog,
	CopyButton,
	DisclosureButton,
	IconButton,
	LinkButton,
	MenuButton,
	TextArea,
} from "../../common";
import { useComposerTargetItems } from "./composer-targets";

export function useNotesOwner(explicitTabId?: string | null): { tabId: string | null; owner: string | null } {
	const runtimeTabId = useRuntimeTabId();
	const tabId = explicitTabId === undefined ? runtimeTabId : explicitTabId;
	const tab = useTabsStore(state => state.tabs.find(entry => entry.id === tabId));
	return { tabId, owner: tab ? notesOwner(tab) : null };
}

export function useSessionNotes(owner: string | null): ReviewNote[] {
	const notes = useReviewNotesStore(state => state.notes);
	return useMemo(() => (owner ? notesOf(notes, owner) : []), [notes, owner]);
}

export function NoteEditor({
	initial = "",
	label,
	context,
	onSave,
	onCancel,
	onChange,
}: {
	initial?: string;
	label: string;
	context?: ReactNode;
	onSave: (body: string) => void;
	onCancel: () => void;
	onChange?: (body: string) => void;
}) {
	const t = useT();
	const [body, setBody] = useState(initial);
	const save = () => body.trim() && onSave(body.trim());
	return (
		<div className="flex flex-col gap-2 p-2" data-note-editor>
			{context}
			<TextArea
				aria-label={label}
				autoFocus
				autoGrow
				onChange={event => {
					setBody(event.target.value);
					onChange?.(event.target.value);
				}}
				onKeyDown={event => {
					if (isImeKeyEvent(event)) return;
					if (event.key === "Enter" && (event.metaKey || event.ctrlKey)) {
						event.preventDefault();
						save();
					} else if (event.key === "Escape") {
						event.preventDefault();
						event.stopPropagation();
						onCancel();
					}
				}}
				placeholder={t("reviewNotes.placeholder")}
				rows={2}
				value={body}
			/>
			<div className="flex justify-end gap-2">
				<Button onClick={onCancel} size="sm" variant="ghost">
					{t("common.cancel")}
				</Button>
				<Button disabled={!body.trim()} onClick={save} size="sm" variant="primary">
					{t("reviewNotes.save")}
				</Button>
			</div>
		</div>
	);
}

export function NoteCard({ note, onOpen, compact }: { note: ReviewNote; onOpen?: () => void; compact?: boolean }) {
	const t = useT();
	const [editing, setEditing] = useState(false);
	const store = useReviewNotesStore.getState;
	const label = noteLabel(t, note.anchor);
	if (editing) {
		return (
			<NoteEditor
				initial={note.body}
				label={t("reviewNotes.editLabel", { place: label })}
				onCancel={() => setEditing(false)}
				onSave={body => {
					store().update(note.id, { body });
					setEditing(false);
				}}
			/>
		);
	}
	return (
		<div
			className="group flex items-start gap-1.5 rounded-(--sc-radius-sm) px-1.5 py-1 hover:bg-(--sc-hover)"
			data-review-note={note.id}
		>
			<MessageSquareText aria-hidden className="mt-0.5 size-(--sc-icon-sm) shrink-0 text-(--sc-text-muted)" />
			<div className="min-w-0 flex-1">
				{!compact && (
					<div className="flex min-w-0 items-center gap-1.5 text-sc-2xs text-(--sc-text-muted)">
						{onOpen ? (
							<LinkButton className="tabular-nums" onClick={onOpen} tone="muted">
								{label}
							</LinkButton>
						) : (
							<span className="tabular-nums">{label}</span>
						)}
						{note.anchor.kind === "text" && note.anchor.markdown && <Badge size="xs">MD</Badge>}
					</div>
				)}
				{note.anchor.kind === "text" && !compact && (
					<p className="truncate text-sc-xs text-(--sc-text-subtle)">“{note.anchor.excerpt.trim()}”</p>
				)}
				<p className="whitespace-pre-wrap break-words text-sc-sm text-(--sc-text)">{note.body}</p>
			</div>
			<div className="flex shrink-0 items-center opacity-0 group-focus-within:opacity-100 group-hover:opacity-100 [@media(hover:none)]:opacity-100">
				{note.anchor.kind !== "preview" && (
					<CopyButton label={t("reviewNotes.copyOne")} text={formatFileNote(note.anchor, note.body)} />
				)}
				<IconButton icon={<Pencil />} label={t("reviewNotes.edit")} onClick={() => setEditing(true)} size="sm" />
				<IconButton
					icon={<Trash2 />}
					label={t("reviewNotes.delete")}
					onClick={() => store().remove([note.id])}
					size="sm"
				/>
			</div>
		</div>
	);
}

const groupKey = (note: ReviewNote): string =>
	note.anchor.kind === "preview" ? `preview:${note.anchor.page}` : `file:${note.anchor.path}`;

export function NotesSendMenu({
	notes,
	tabId,
	label,
}: {
	notes: readonly ReviewNote[];
	tabId: string | null;
	label?: string;
}) {
	const t = useT();
	const items = useComposerTargetItems(tabId, target => {
		const ids = notes.map(note => note.id);
		void handToComposer(target, { ...reviewNotesMessage(t, notes), mode: "prepend" })
			.then(handed => {
				if (!handed) return;
				useReviewNotesStore.getState().remove(ids);
				toast({ variant: "success", message: t("reviewNotes.sent", { count: ids.length }) });
			})
			.catch(() => toast({ variant: "error", message: t("composerTarget.failed") }));
	});
	return (
		<MenuButton
			disabled={notes.length === 0}
			icon={label ? undefined : <Send />}
			items={items}
			label={t("reviewNotes.send")}
			size="sm"
			variant={label ? "primary" : undefined}
		>
			{label}
		</MenuButton>
	);
}

export function NotesShelf({ onOpen }: { onOpen?: (note: ReviewNote) => void }) {
	const t = useT();
	const { tabId, owner } = useNotesOwner();
	const notes = useSessionNotes(owner);
	const [open, setOpen] = useState(false);
	const [clearing, setClearing] = useState(false);
	const groups = useMemo(() => {
		const byPlace = new Map<string, ReviewNote[]>();
		for (const note of notes) {
			const key = groupKey(note);
			byPlace.set(key, [...(byPlace.get(key) ?? []), note]);
		}
		return [...byPlace.values()];
	}, [notes]);
	if (notes.length === 0) return null;
	return (
		<section aria-label={t("reviewNotes.title")} className="border-b border-(--sc-line)" data-notes-shelf>
			<div className="flex min-w-0 items-center gap-1 px-3 py-1">
				<DisclosureButton
					className="flex min-w-0 flex-1 items-center gap-1.5 text-left text-sc-xs text-(--sc-text-muted)"
					onToggle={() => setOpen(v => !v)}
					open={open}
				>
					<span>{t("reviewNotes.title")}</span>
					<Badge size="xs">{notes.length}</Badge>
				</DisclosureButton>
				<NotesSendMenu label={t("reviewNotes.send")} notes={notes} tabId={tabId} />
				<CopyButton label={t("reviewNotes.copyAll")} text={reviewNotesMessage(t, notes).text} />
				<MenuButton
					icon={<MoreHorizontal />}
					items={[
						{
							id: "clear",
							label: t("reviewNotes.clearAll"),
							icon: Trash2,
							danger: true,
							onSelect: () => setClearing(true),
						},
					]}
					label={t("reviewNotes.more")}
					size="sm"
				/>
			</div>
			<Collapse open={open}>
				<div className="flex max-h-72 flex-col gap-2 overflow-y-auto px-3 pb-2" data-notes-list>
					{groups.map(group => {
						const first = group[0];
						if (!first) return null;
						const { anchor } = first;
						return (
							<div key={groupKey(first)}>
								<p
									className="truncate text-sc-2xs font-medium text-(--sc-text-secondary)"
									title={anchor.kind === "preview" ? anchor.url : anchor.path}
								>
									{anchor.kind === "preview"
										? t("reviewNotes.previewPage", { page: anchor.title || anchor.url })
										: anchor.path}
								</p>
								{group.map(note => (
									<NoteCard
										key={note.id}
										note={note}
										onOpen={note.anchor.kind === "diff" && onOpen ? () => onOpen(note) : undefined}
									/>
								))}
							</div>
						);
					})}
				</div>
			</Collapse>
			<ConfirmDialog
				confirmLabel={t("reviewNotes.clearConfirm")}
				consequence={t("reviewNotes.clearBody", { count: notes.length })}
				onCancel={() => setClearing(false)}
				onConfirm={() => {
					setClearing(false);
					useReviewNotesStore.getState().remove(notes.map(note => note.id));
				}}
				open={clearing}
				title={t("reviewNotes.clearTitle")}
			/>
		</section>
	);
}
