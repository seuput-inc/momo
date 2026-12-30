/**
 * Attaching files to the composer: the + menu's file chooser, drops on the session pane and clipboard files all
 * go through {@link ComposerAttach.attachFiles} (composer-files.ts decides what each file becomes).
 */
import type { ChangeEvent, RefObject } from "react";
import { useCallback, useRef, useState } from "react";
import { useFileDrop } from "../../../hooks/use-file-drop";
import { trackFilePick } from "../../../lib/file-pick";
import { useT } from "../../../lib/i18n";
import { botOfTab, useBotsStore } from "../../../stores/bots";
import { useComposerStore } from "../../../stores/composer";
import { useHostView } from "../../../stores/remote";
import { tabChipLabel, useTabsStore } from "../../../stores/tabs";
import { toast } from "../../../stores/toast";
import { useFolderAttach } from "../../attachments/use-folder-attach";
import { loadFileIntake } from "./composer-files";

/** A file on its way to the computer, shown as a chip until it lands. */
export interface SendingFile {
	id: number;
	name: string;
	/** How much of it has landed, 0 to 1; absent for one that goes whole. */
	share?: number;
	/** Stops it. A web page's upload to its own host has none. */
	cancel?: () => void;
}

export interface ComposerAttach {
	folders: ReturnType<typeof useFolderAttach>;
	/** The hidden `<input type="file">` the chooser opens. */
	fileInputRef: RefObject<HTMLInputElement | null>;
	/** The hidden input's `onChange`: its pick goes in, and the tracked pick ends once it landed. */
	onFilesPicked: (event: ChangeEvent<HTMLInputElement>) => void;
	/** Open the browser's file chooser (`accept`: what it offers; none = any file), its pick tracked until it lands. */
	openFilePicker: (accept?: string) => void;
	attachFiles: (files: readonly File[], options?: { directories?: ReadonlySet<File> }) => Promise<void>;
	sendingFiles: readonly SendingFile[];
	/** Files were handed over and have not all landed in the draft: a send waits for them. */
	attaching: boolean;
	/** How many files so far did not make it: a send that waited for one of them does not go. */
	attachFailures: number;
	/** Files are dragged over the session pane: the composer shows its drop overlay. */
	dragActive: boolean;
}

export function useComposerAttach({
	cwd,
	historyDevice,
	runtimeTabId,
	mountedRef,
	insertAtCaret,
	textareaRef,
	regionRef,
}: {
	cwd: string;
	/** The paired device this tab runs on; undefined on this computer. */
	historyDevice: string | undefined;
	runtimeTabId: string | null;
	mountedRef: RefObject<boolean>;
	/** Splice text in at the caret, space-separated from its neighbours. */
	insertAtCaret: (insert: string) => void;
	/** The field: it takes focus when an attach is done, and keeps its selection. */
	textareaRef: RefObject<HTMLTextAreaElement | null>;
	/** The composer's own region: a drop anywhere in its session pane (the transcript included) lands here. */
	regionRef: RefObject<HTMLElement | null>;
}): ComposerAttach {
	const t = useT();
	const attachDraftFiles = useComposerStore(s => s.attachFiles);
	const draftFiles = useComposerStore(s => s.files);
	const attachImages = useComposerStore(s => s.attachImages);
	const fileInputRef = useRef<HTMLInputElement>(null);
	/** Ends the file pick in flight (lib/file-pick.ts) once its files landed in the composer. */
	const endPickRef = useRef<(() => void) | null>(null);
	const [sendingFiles, setSendingFiles] = useState<SendingFile[]>([]);
	const sendingFileId = useRef(0);
	const [attachingCount, setAttachingCount] = useState(0);
	const [attachFailures, setAttachFailures] = useState(0);
	const hostName = useHostView(historyDevice)?.name ?? historyDevice ?? "";

	// A paired Home can identify the chat by its registered session without a dedicated botChatId.
	const tab = useTabsStore(state => state.tabs.find(tab => tab.id === runtimeTabId));
	const bot = useBotsStore(state => botOfTab(tab, state.state.bots, "chat"));
	const botId = tab?.botChatId ?? bot?.id ?? null;
	const folders = useFolderAttach(
		tab
			? {
					scope: JSON.stringify([tab.id, botId, historyDevice]),
					target: () => ({ tabId: tab.id, botId, device: historyDevice ?? null }),
					label: () =>
						[bot?.name ?? botId ?? tabChipLabel(tab, useTabsStore.getState().tabs), hostName]
							.filter(Boolean)
							.join(" · "),
					previousPaths: () => draftFiles.filter(file => typeof file === "string"),
					onComplete: result => {
						if ("path" in result && result.path) attachDraftFiles([result.path]);
					},
				}
			: null,
		() => textareaRef.current?.focus(),
	);

	/** Shows a file's chip while `send` runs, whatever it ends with. */
	const withSendingChip = <T>(
		name: string,
		send: (onProgress: (share: number) => void) => Promise<T>,
		cancel?: () => void,
	): Promise<T> => {
		const id = ++sendingFileId.current;
		setSendingFiles(previous => [...previous, { id, name, cancel }]);
		const onProgress = (share: number) => {
			if (mountedRef.current)
				setSendingFiles(previous => previous.map(entry => (entry.id === id ? { ...entry, share } : entry)));
		};
		return send(onProgress).finally(() => {
			if (mountedRef.current) setSendingFiles(previous => previous.filter(entry => entry.id !== id));
		});
	};

	/**
	 * Picker, drop and clipboard files (composer-files.ts): images attach, other
	 * files and folders become `@path` mentions stock reads at send time (PDF and
	 * Office through its read tool), and a file this tab's machine cannot reach by
	 * path goes in as its text; the rest are refused with a reason. A file that is
	 * already attached (the same path in the draft, the same picture bytes) is not
	 * added twice. On a web page the path is the file's upload on the computer: a
	 * chip shows each one on its way, and one that failed says why. Settles once
	 * everything has landed, with the field focused.
	 */
	const attachFiles = async (files: readonly File[], options?: { directories?: ReadonlySet<File> }): Promise<void> => {
		if (files.length === 0) return;
		setAttachingCount(count => count + 1);
		try {
			const { attachComposerFiles } = await loadFileIntake();
			if (!mountedRef.current) return;
			await attachComposerFiles(files, {
				runtimeTabId,
				historyDevice,
				hostName,
				t,
				withSendingChip,
				cwd,
				mountedRef,
				attachDraftFiles,
				attachImages,
				insertAtCaret,
				setAttachFailures,
				directories: options?.directories,
			});
		} catch {
			setAttachFailures(count => count + 1);
			toast({ variant: "error", message: t("newTask.fileNotSent", { name: files[0]?.name ?? "" }) });
		} finally {
			if (mountedRef.current) setAttachingCount(count => count - 1);
			// However the files went in, typing goes on in the field (the picker's button kept focus otherwise).
			if (mountedRef.current) textareaRef.current?.focus();
		}
	};

	const openFilePicker = useCallback(() => {
		const input = fileInputRef.current;
		if (!input) return;
		endPickRef.current?.();
		endPickRef.current = trackFilePick(input);
		input.click();
	}, []);

	const onFilesPicked = (event: ChangeEvent<HTMLInputElement>) => {
		const files = Array.from(event.target.files ?? []);
		const endPick = endPickRef.current;
		endPickRef.current = null;
		event.target.value = "";
		void attachFiles(files).finally(() => endPick?.());
	};

	// Files dropped on the session pane (the transcript, the composer's padding and the box alike) go through
	// attachFiles like a paste; a Files tree row attaches by path (C42); a folder becomes its path.
	const dragActive = useFileDrop({
		regionRef,
		pane: ".omp-session-pane",
		onFiles: (files, directories) =>
			folders.drop(files, directories, regular => void attachFiles(regular, { directories })),
		onRow: path => {
			attachDraftFiles([path]);
			textareaRef.current?.focus();
		},
	});

	return {
		folders,
		fileInputRef,
		onFilesPicked,
		openFilePicker,
		attachFiles,
		sendingFiles,
		attaching: attachingCount > 0,
		attachFailures,
		dragActive,
	};
}
