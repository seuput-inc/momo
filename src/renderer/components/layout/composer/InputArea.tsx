import { Paperclip } from "lucide-react";
import { useCallback, useEffect, useId, useMemo, useRef, useState } from "react";
import { useInlineCompletion } from "../../../hooks/use-inline-completion";
import { useOverlayPresence } from "../../../hooks/use-overlay-presence";
import { useShellInput } from "../../../hooks/use-shell-mode";
import type { ComposerWindowAction } from "../../../lib/composer-actions";
import { COMPOSER_BLOCKED_PLACEHOLDER, useComposerBlockedBy } from "../../../lib/composer-blocked";
import { useDisplayPreference } from "../../../lib/display-preferences";
import { cx } from "../../../lib/format";
import { composerEnterNewline } from "../../../lib/hardware-keyboard";
import { useT } from "../../../lib/i18n";
import { parseComposerMode } from "../../../lib/input-modes";
import { abortActiveTurn } from "../../../lib/messages";
import { useSendsHeld } from "../../../lib/outbox-delivery";
import { parseQueueShorthand, splitQueuedMessages } from "../../../lib/queue-input";
import { useTabRpc } from "../../../lib/tab-rpc";
import { type ComposerStore, useComposerStore } from "../../../stores/composer";
import { useFirstRunStore } from "../../../stores/first-run";
import { useMessagesStore } from "../../../stores/messages";
import { isSendableSuggestion, useNextPromptStore } from "../../../stores/next-prompt";
import { useSessionStore } from "../../../stores/session";
import { sessionRuntimeStore, useRuntimeTabId } from "../../../stores/session-runtime-context";
import { useActiveTabKind, useTabsStore } from "../../../stores/tabs";
import { useUiStore } from "../../../stores/ui";
import { Banner, Button } from "../../common";
import { AskDockSlot, BelowEditorDockSlot } from "../../dialogs/prompt/ask-dock";
import { useFirstRunActive } from "../../onboarding/FirstRunSlot";
import { WorkRail } from "../work-rail/WorkRail";
import { CompletionList, CompletionStatus } from "./CompletionList";
import { ComposerAttachments } from "./ComposerAttachments";
import { ComposerExpandedHeader, useExternalEditor } from "./ComposerExpandedHeader";
import { ComposerField, ComposerFieldHint } from "./ComposerField";
import { ComposerParticles } from "./ComposerLive";
import { ComposerOutbox } from "./ComposerOutbox";
import { ComposerPickers } from "./ComposerPickers";
import { ComposerQueue, ComposerQueueLive } from "./ComposerQueue";
import { ComposerEditBanner, useComposerQueueEdit } from "./ComposerQueueEdit";
import { ComposerRestoredQueue } from "./ComposerRestoredQueue";
import { ComposerToolbar } from "./ComposerToolbar";
import { ComposerUnderField } from "./ComposerUnderField";
import { NextPromptChips, type NextPromptChipsHandle } from "./NextPromptChips";
import { PasteMenu } from "./PasteMenu";
import { useComposerAttach } from "./use-composer-attach";
import { useComposerCommands } from "./use-composer-commands";
import { useComposerDictation } from "./use-composer-dictation";
import { useComposerDraft } from "./use-composer-draft";
import { useComposerActionEvents, useComposerEvents } from "./use-composer-events";
import { useComposerField } from "./use-composer-field";
import { useComposerHistory } from "./use-composer-history";
import { useComposerKeys } from "./use-composer-keys";
import { useComposerMenu } from "./use-composer-menu";
import { useComposerPaste } from "./use-composer-paste";
import { useComposerSubmit } from "./use-composer-submit";
import { useComposerSuggestions } from "./use-composer-suggestions";
import { usePromptRewrite } from "./use-prompt-rewrite";
import { useStableCallback } from "./use-stable-callback";

/**
 * Composer: auto-growing textarea, Enter to send / Shift+Enter for newline,
 * image paste, @file mentions, /command completion,
 * and an abort button while the agent streams.
 */
export function InputArea() {
	const isStreaming = useSessionStore(s => s.isStreaming);
	const t = useT();
	const rpc = useTabRpc();
	const contextTabId = useRuntimeTabId();
	const activeTabId = useTabsStore(state => state.activeTabId);
	const runtimeTabId = contextTabId ?? activeTabId;
	const historyDevice = useTabsStore(state => state.tabs.find(tab => tab.id === runtimeTabId)?.device);
	const routeReady = runtimeTabId !== null;
	/** A chat tab only differs in wording: it has no project to work in. */
	const isChat = useActiveTabKind() === "chat";
	const status = useSessionStore(s => s.status);
	// Another omp still holds the session: the tab opens it by itself, so a message waits for it as for a start. A tab
	// whose computer is out of reach takes a message too: it waits in the outbox until the link is back.
	const sendsHeld = useSendsHeld(runtimeTabId);
	const sendStatus = useSessionStore(s =>
		sendsHeld ? "ready" : s.status === "error" && s.sidecarHeld ? "starting" : s.status,
	);
	const sessionId = useSessionStore(s => s.sessionId);
	const queuedMessageCount = useSessionStore(s => s.queuedMessageCount);
	const cwd = useSessionStore(s => s.cwd);
	const settingUp = useFirstRunStore(s => s.phase !== "idle");
	// Before any provider is connected the small model is missing; the hint would only add noise to the setup.
	const firstRunActive = useFirstRunActive();
	/** Agent `emojiAutocomplete` setting: emoji popup/inline/submit expansion. */
	const emojiAutocomplete = useDisplayPreference("emojiAutocomplete");
	const sessionFile = useSessionStore(s => s.sessionFile);
	const touchInput = useShellInput() === "touch";
	/** "Enter sends on mobile": a touch device's Enter sends instead of adding a line. */
	const enterSends = useUiStore(state => state.displayPreferences.mobileEnterSends === true);
	const enterNewline = composerEnterNewline(touchInput, enterSends);

	// Draft lives in the composer store (not local state) so session-tab
	// switches snapshot/restore it per tab. Value + updater-form setter are
	// drop-in for the old useState pair.
	const text = useComposerStore(s => s.draft);
	const setText = useComposerStore(s => s.setDraft);
	const images = useComposerStore(s => s.images);
	const setImages = useComposerStore(s => s.setImages);
	/** Every picture of the draft in order, restored ones still being checked or missing included. */
	const pictureSlots = useComposerStore(s => s.pictureSlots);
	const setPictureSlots = useComposerStore(s => s.setPictureSlots);
	/** A queued message is being edited in the field (ComposerQueueEdit.tsx): the saved draft is the one it replaced. */
	const editingQueued = useComposerStore(s => s.editingQueued);
	/** ⌃G: the composer expands in place to fill the session pane. */
	const [expanded, setExpanded] = useState(false);
	const { textareaRef, ownEdit, placeDraft, continueListAtCaret, insertAtCaret, fieldNarrow } = useComposerField({
		text,
		setText,
		expanded,
	});
	const {
		view: nextPromptView,
		key: nextPromptKey,
		placeholderPrompt,
		chips: chipList,
	} = useComposerSuggestions({ isStreaming, sessionFile, sessionId, touchInput, narrow: fieldNarrow });
	const commands = useComposerCommands({ rpc, status, sessionId, runtimeTabId });
	const {
		menu,
		setMenu,
		dismiss: dismissMenu,
		insert: insertCompletion,
		argHint,
		empty: menuEmpty,
	} = useComposerMenu({ text, textareaRef, placeDraft, commands, emojiAutocomplete, cwd, routeReady, runtimeTabId });
	const sending = useComposerStore(state => state.sending);
	const setSending = useComposerStore(state => state.setSending);
	const submissionUncertain = useComposerStore(state => state.submissionUncertain);
	const setSubmissionUncertain = useComposerStore(state => state.setSubmissionUncertain);
	/** A manual /compact or handoff runs: Esc is its cancel (the status row says so), not the draft's double Esc. */
	const manualMaintenance = useSessionStore(s => s.compactionInfo?.reason === "manual");
	const [historySearchOpen, setHistorySearchOpen] = useState(false);
	const [skillPickerOpen, setSkillPickerOpen] = useState(false);
	const isEmptySession = useMessagesStore(s => s.messages.length === 0);
	const focusedPane = contextTabId === null || contextTabId === activeTabId;

	// The unsent draft outlives a reload and a relaunch (draft-persistence.ts): the session's saved
	// text comes back into an empty field once the session is known, and every change is saved.
	useComposerDraft({
		// While a queued message is edited the field holds it, not the draft: the saved draft stays the one it replaced.
		text: editingQueued ? editingQueued.snapshot.draft : text,
		pictures: editingQueued ? editingQueued.snapshot.pictureSlots : pictureSlots,
		runtimeTabId,
		device: historyDevice,
		sessionFile,
		sessionId,
		cwd,
		empty: isEmptySession,
	});

	/** False once the composer unmounted: uploads, dictation and the $EDITOR round trip check it before writing. */
	const mountedRef = useRef(true);
	const regionRef = useRef<HTMLDivElement>(null);
	const { fileInputRef, onFilesPicked, openFilePicker, attachFiles, sendingFiles, dragActive } = useComposerAttach({
		cwd,
		historyDevice,
		runtimeTabId,
		mountedRef,
		insertAtCaret,
		textareaRef,
		regionRef,
	});
	// The drop overlay leaves with a fade: a drag that ends (dropped or cancelled) is not a cut.
	const drop = useOverlayPresence(dragActive, "fast");
	const paste = useComposerPaste({ text, textareaRef, placeDraft, attachFiles, runtimeTabId });
	const pasteMenu = paste.pending;
	const chipsRef = useRef<NextPromptChipsHandle>(null);
	/** Runner-up suggestions: only over an empty, idle composer with nothing else open. */
	/** The suggestion row's place is kept while a draft is typed (its chips hide): the transcript never resizes on a keystroke. */
	const chipRow = chipList.length > 0 && status === "ready" && !isStreaming;
	const chipsShown = chipRow && text === "" && !menu && !pasteMenu;
	const pickChip = useCallback(
		(chip: string) => {
			textareaRef.current?.focus();
			placeDraft(chip, chip.length);
			nextPromptView.accepted();
		},
		[placeDraft, nextPromptView, textareaRef],
	);
	const blockedBy = useComposerBlockedBy();
	/** Ghost text after the caret while the user types (slash / `@` menus, IME, `!` `$` `/` drafts: never). */
	const inline = useInlineCompletion({
		enabled: nextPromptView.inline && !touchInput && status === "ready" && !isStreaming && routeReady,
		text,
		menuOpen: menu !== null || pasteMenu !== null,
		textareaRef,
		complete: nextPromptView.completeInline,
	});
	const canUsePromptActions =
		routeReady &&
		!inline.composing &&
		status === "ready" &&
		!isStreaming &&
		!sendsHeld &&
		!sending &&
		!submissionUncertain &&
		!menu &&
		!pasteMenu &&
		!editingQueued &&
		!blockedBy;
	const rewrite = usePromptRewrite({
		text,
		automatic: nextPromptView.builtin && focusedPane,
		dropInline: inline.drop,
		owner: `${runtimeTabId}:${sessionId}:${sessionFile}`,
		enabled: canUsePromptActions,
		textareaRef,
		placeDraft,
	});
	// New and empty sessions start with the caret in the composer, unless
	// something else (a dialog, another field) already holds focus. The end of
	// first-run setup counts as a new start: its button unmounted with focus on it.
	// biome-ignore lint/correctness/useExhaustiveDependencies: setup ending re-runs the check
	useEffect(() => {
		if (!routeReady || !focusedPane || !isEmptySession || !sessionId) return;
		const active = document.activeElement;
		if (active && active !== document.body) return;
		textareaRef.current?.focus();
	}, [routeReady, focusedPane, isEmptySession, sessionId, settingUp]);

	useEffect(() => {
		mountedRef.current = true;
		return () => {
			mountedRef.current = false;
		};
	}, []);

	const history = useComposerHistory({
		rpc,
		ready: status === "ready",
		cwd,
		owner: `${runtimeTabId}:${sessionId}`,
		device: historyDevice,
		pictureSlots,
		setPictureSlots,
		placeDraft,
	});

	// `!` → bash / `$` → python composer mode (TUI parity): drives the toolbar
	// badge and reroutes sending. Detected from the prefix alone so the badge
	// appears while the user is still typing.
	const composerMode = useMemo(() => parseComposerMode(text), [text]);

	// `->` / `=>` yield-queue shorthand (TUI queue-input.ts parity). The badge
	// preview and the send-path dispatch share this one parser so the "splits
	// into N" promise always matches what actually gets queued.
	const queueBody = useMemo(() => parseQueueShorthand(text), [text]);
	const queueSplitCount = useMemo(() => {
		if (queueBody === undefined || queueBody.length === 0) return 0;
		const items = splitQueuedMessages(queueBody);
		return items.length > 1 ? items.length : 0;
	}, [queueBody]);

	useComposerEvents({ runtimeTabId, textareaRef, setText, setImages, placeDraft });

	const queueEdit = useComposerQueueEdit();
	const stopArmed = useComposerStore(state => state.stopArmedAt !== null);
	/** The suggestion shows as the placeholder only while nothing more urgent owns it. */
	const shownPrompt = blockedBy === null && queueEdit.editing === null ? placeholderPrompt : undefined;
	const focusField = useCallback(() => textareaRef.current?.focus(), [textareaRef]);
	/** Cancel or Esc: the draft and pictures the edit took over come back exactly, and typing goes on in the field. */
	const cancelQueueEdit = useCallback(() => {
		queueEdit.cancel();
		textareaRef.current?.focus();
	}, [queueEdit.cancel, textareaRef]);
	const dispatchSend = useComposerSubmit({
		text,
		images,
		sending,
		status: sendStatus,
		isStreaming,
		queuedMessageCount,
		commands,
		emojiAutocomplete,
		routeReady,
		setText,
		setImages,
		setMenu,
		setSending,
	});
	/**
	 * Send the draft; true when it went out (the draft emptied), which also makes this session's
	 * suggestion stale. False when nothing left: empty, still sending or connecting, delivery unknown.
	 */
	const send = useCallback(
		(overrideText?: string): boolean => {
			const composer = sessionRuntimeStore<ComposerStore>(runtimeTabId, "composer") ?? useComposerStore;
			// Edit queued: Send saves the message back into the queue instead of sending the field.
			if (composer.getState().editingQueued) return queueEdit.save(composer.getState().draft);
			// A restored picture still being checked, or one to attach again, is never left out of a send silently.
			if (composer.getState().pictureSlots.length !== composer.getState().images.length) return false;
			const hadContent = (overrideText ?? composer.getState().draft).trim() !== "" || images.length > 0;
			dispatchSend(overrideText);
			const after = composer.getState();
			const sent = hadContent && after.draft === "" && after.images.length === 0;
			if (sent) useNextPromptStore.getState().clear(nextPromptKey);
			return sent;
		},
		[dispatchSend, queueEdit.save, runtimeTabId, images.length, nextPromptKey],
	);
	// The separate Send now action never dispatches a command, overwrites a
	// draft, or picks up pictures attached while the suggestion was visible.
	const directSend = canUsePromptActions && nextPromptView.builtin && !pictureSlots.length;
	const sendChip = useStableCallback((chip: string) => {
		const composer = (sessionRuntimeStore<ComposerStore>(runtimeTabId, "composer") ?? useComposerStore).getState();
		if (
			!directSend ||
			textareaRef.current?.value !== "" ||
			composer.draft ||
			composer.pictureSlots.length ||
			composer.sending ||
			composer.editingQueued ||
			composer.submissionUncertain ||
			!nextPromptKey ||
			!useNextPromptStore.getState().suggestions[nextPromptKey]?.candidates.includes(chip) ||
			!(shownPrompt === chip || (chipsShown && chipList.includes(chip))) ||
			!isSendableSuggestion(chip)
		)
			return;
		send(chip);
		focusField();
	});
	/** The send of the latest render: a take transcribed later sends what the composer holds then (pictures, mode, run). */
	const sendRef = useRef(send);
	useEffect(() => {
		sendRef.current = send;
	}, [send]);

	const dictation = useComposerDictation({ textareaRef, placeDraft, sendRef, mountedRef, runtimeTabId });

	/**
	 * Expanded composer (TUI app.editor.external parity, GUI-native form): ⌃G
	 * or the + menu grows the composer in place to fill the session pane for
	 * long drafts — the same field, so completion, paste markers, IME and
	 * history keep working. Enter adds a line there; ⌘↵ sends; Esc collapses.
	 */
	const toggleExpanded = useCallback(
		(next?: boolean) => {
			setExpanded(current => next ?? !current);
			requestAnimationFrame(() => textareaRef.current?.focus());
		},
		[textareaRef],
	);

	const externalEditor = useExternalEditor({ text, placeDraft, mountedRef });

	const keys = useComposerKeys({
		rpc,
		text,
		images: pictureSlots,
		setImages,
		textareaRef,
		placeDraft,
		continueListAtCaret,
		paste,
		inline,
		chips: { shown: chipsShown, list: chipList, pick: pickChip, ref: chipsRef },
		placeholderPrompt: shownPrompt,
		acceptSuggestion: nextPromptView.accepted,
		menu: { menu, setMenu, dismiss: dismissMenu, insert: insertCompletion },
		history,
		expanded,
		toggleExpanded,
		collapse: () => setExpanded(false),
		toggleHistorySearch: () => setHistorySearchOpen(open => !open),
		runActive: isStreaming || manualMaintenance,
		touchInput,
		enterSends,
		queueEdit: queueEdit.editing ? { cancel: cancelQueueEdit } : null,
		send,
	});
	const sendDisabled =
		!routeReady ||
		(sendStatus !== "ready" && sendStatus !== "starting") ||
		sending ||
		submissionUncertain ||
		pictureSlots.length !== images.length ||
		(!text.trim() && images.length === 0);
	// The toolbar is memoised: its handlers keep their identity while the draft changes.
	const sendFromToolbar = useStableCallback(() => {
		// The expanded composer collapses only once the draft went out.
		if (send() && expanded) setExpanded(false);
		// The button disables itself once the draft clears; a disabled
		// focused control swallows keystrokes (⌘, and friends), so keep
		// typing focus in the composer like Enter does.
		textareaRef.current?.focus();
	});
	const stopFromToolbar = useStableCallback((surface: "stop-button" | "send-menu") => {
		void abortActiveTurn(rpc, runtimeTabId, surface);
		// The button leaves with the run: typing goes on in the field, never on <body>.
		textareaRef.current?.focus();
	});
	const filesPicked = useStableCallback(onFilesPicked);
	const openHistorySearch = useCallback(() => setHistorySearchOpen(true), []);
	const openSkillPicker = useCallback(() => setSkillPickerOpen(true), []);
	const toggleExpandedFromMenu = useCallback(() => toggleExpanded(), [toggleExpanded]);
	// The palette's History / Expand / Attach rows reach this composer through one window event.
	const onPaletteAction = useStableCallback((action: ComposerWindowAction) => {
		if (action === "history") openHistorySearch();
		else if (action === "expand") toggleExpandedFromMenu();
		else openFilePicker();
	});
	useComposerActionEvents(runtimeTabId, onPaletteAction);
	// What the field's placeholder says, first match wins (RA-20): a question, approval or plan waits on the user, a queued
	// message is being edited, the suggestion the user can take, then that a turn runs (Enter steers the turn), then idle.
	const placeholder =
		status !== "ready" && status !== "starting"
			? t("input.placeholder.connecting")
			: blockedBy !== null
				? t(COMPOSER_BLOCKED_PLACEHOLDER[blockedBy])
				: queueEdit.editing
					? t("composerQueue.editPlaceholder")
					: shownPrompt !== undefined
						? shownPrompt
						: isStreaming
							? t("input.placeholder.streaming")
							: isChat || fieldNarrow
								? t("input.placeholder.chat")
								: t("input.placeholder.idle");
	/** Tab-accept hint chip: only while the suggestion is the visible placeholder. */
	const showSuggestionHint = shownPrompt !== undefined && text === "";
	const menuId = useId();
	/** While a turn runs, an empty draft makes the action button Stop (send-slot.ts). */
	const hasDraft = text.trim() !== "" || pictureSlots.length > 0;

	return (
		<div
			data-composer-region
			ref={regionRef}
			className={cx(
				"omp-composer-region relative shrink-0 bg-transparent pb-3",
				expanded && "omp-composer-region--expanded",
			)}
		>
			<div className="omp-composer-shell relative w-full">
				<AskDockSlot />
				<ComposerQueueLive />
				<ComposerQueue onSettled={focusField} />

				{/* Anchoring context for completion/history overlays: they sit directly
				    above the input box instead of the surrounding composer region. */}
				<div className="omp-composer-anchor relative">
					<PasteMenu
						active={paste.active}
						menuRef={paste.menuRef}
						onCancel={() => {
							paste.cancel();
							textareaRef.current?.focus();
						}}
						onInline={paste.chooseInline}
						onSaveFile={paste.chooseSaveFile}
						onWrap={paste.chooseWrapped}
						paste={pasteMenu}
					/>
					<CompletionList
						menu={menu}
						menuId={menuId}
						onHover={index => menu && setMenu({ ...menu, index })}
						onPick={insertCompletion}
					/>
					<CompletionStatus count={menu?.items.length ?? 0} empty={menuEmpty} />

					<ComposerPickers
						closeHistory={() => setHistorySearchOpen(false)}
						closeSkills={() => setSkillPickerOpen(false)}
						commands={commands}
						cwd={cwd}
						historyOpen={historySearchOpen}
						// A pick replaces the draft the way ↑ does.
						onPickHistory={prompt => history.pick(prompt, text)}
						onPickSkill={name => insertAtCaret(`/skill:${name}`)}
						skillsOpen={skillPickerOpen}
						textareaRef={textareaRef}
					/>
					{chipRow && (
						<NextPromptChips
							away={!chipsShown}
							chips={chipList}
							handleRef={chipsRef}
							onPick={pickChip}
							onSend={directSend ? sendChip : undefined}
							touch={touchInput}
							onReturn={() => textareaRef.current?.focus()}
						/>
					)}
					{/* Focus and drag paint live in components.css (.omp-composer-box): the
					    field state follows the TEXT field, not any focused descendant, so a
					    focused toolbar control draws its own ring, never a ring in a ring. */}
					<div
						className="omp-composer-box relative flex flex-col rounded-(--sc-radius-xl) border border-(--sc-line) bg-(--sc-surface-elevated) shadow-(--sc-shadow-sm) transition-[border-color,box-shadow] duration-(--sc-duration-fast)"
						data-composer-mode={composerMode?.mode}
						data-composer-draft={text !== "" || undefined}
						data-drag-active={dragActive || undefined}
					>
						<ComposerParticles />
						{!expanded && <WorkRail />}
						{drop.mounted && (
							<div
								aria-hidden
								className={cx("omp-composer-drop", drop.closing ? "omp-fade-out" : "omp-fade-in")}
							>
								<Paperclip aria-hidden className="size-(--sc-icon-md)" />
								{t("input.dropFiles")}
							</div>
						)}
						{expanded && (
							<ComposerExpandedHeader editor={externalEditor} onCollapse={() => toggleExpanded(false)} />
						)}
						{submissionUncertain && (
							<Banner
								actions={
									<Button onClick={() => setSubmissionUncertain(false)} size="sm">
										{t("input.allowResend")}
									</Button>
								}
								className="m-2 mb-0"
								live
								variant="warning"
							>
								{t("input.deliveryUnknown")}
							</Banner>
						)}
						{rewrite.banner}
						<ComposerEditBanner onCancel={cancelQueueEdit} />
						<ComposerRestoredQueue onSettled={focusField} />
						<ComposerOutbox onSettled={focusField} />
						<ComposerAttachments
							onAttachAgain={openFilePicker}
							pictureSlots={pictureSlots}
							placeDraft={placeDraft}
							sendingFiles={sendingFiles}
							setText={setText}
							text={text}
							textareaRef={textareaRef}
							touch={touchInput}
						/>
						<ComposerField
							activeOption={menu?.index}
							emojiAutocomplete={emojiAutocomplete}
							expanded={expanded}
							inline={inline}
							listboxId={menuId}
							monospace={composerMode !== null}
							enterKeyHint={enterNewline ? "enter" : undefined}
							onFieldClick={() => setMenu(null)}
							onKeyDown={keys.onKeyDown}
							onPaste={paste.onPaste}
							ownEdit={ownEdit}
							placeDraft={placeDraft}
							placeholder={placeholder}
							setText={setText}
							suggestionHint={showSuggestionHint}
							onSendSuggestion={directSend ? sendChip : undefined}
							text={text}
							textareaRef={textareaRef}
						/>
						<ComposerFieldHint
							argHint={menu ? "" : argHint}
							escHint={keys.escHint}
							stopArmed={stopArmed}
							unavailable={status === "ready" && !firstRunActive ? nextPromptView.unavailable : undefined}
						/>
						<ComposerUnderField dictation={dictation} />

						<ComposerToolbar
							composerMode={composerMode?.mode}
							composerExcluded={composerMode?.excluded}
							dictationPhase={dictation.phase}
							editingQueued={editingQueued !== null}
							fileInputRef={fileInputRef}
							onFilesPicked={filesPicked}
							onMic={dictation.toggle}
							onMicDown={dictation.pressDown}
							onMicUp={dictation.pressUp}
							onOpenFilePicker={openFilePicker}
							onOpenHistory={openHistorySearch}
							onOpenSkills={openSkillPicker}
							onRewrite={rewrite.start}
							rewriteOpen={!!rewrite.banner}
							onSend={sendFromToolbar}
							onStop={stopFromToolbar}
							onStopAndSend={dictation.stopAndSend}
							queueSplitCount={queueSplitCount}
							queued={queueBody !== undefined}
							routeReady={routeReady}
							sendDisabled={sendDisabled}
							hasDraft={hasDraft}
							stoppable={isStreaming}
							touchInput={touchInput}
						/>
					</div>
				</div>
				<BelowEditorDockSlot />
			</div>
		</div>
	);
}
