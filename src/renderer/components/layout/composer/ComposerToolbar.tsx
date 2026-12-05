/**
 * The composer's toolbar row: + (attach, photos, history, expand, goal, skills), the Run chip (modes, thinking,
 * approval, delegation) and its conditional extras, the `!`/`$` and queue badges, then the send cluster: the
 * model chip (`Model · Thinking`), the context ring, mic, and ONE action button. Send and Stop share that button
 * (`send-slot.ts`): Stop while a turn runs with an empty draft, Send otherwise; nothing is reserved beside it, and a
 * state change swaps its icon and name in the same box. While a turn runs and the button is Send, a long press (touch)
 * or right click opens a one-item menu whose Stop keeps the draft, and a small ■ on the button says so; Esc still stops
 * from the keyboard (double Esc with a draft). Label levels fold by the toolbar's own width (components.css
 * `omp-toolbar` container), never by the window's.
 *
 * On a phone the composer is always open: the field is a full-width row and this toolbar is one compact row under it,
 * inside the box, with every control the tablet has (+, the Run chip for mode, thinking, approval and delegation, the
 * model chip, the context ring, Send/Stop), labels folded to icons by the toolbar's width and any overflow scrolling
 * sideways inside the row (mobile.css); nothing folds the composer away. The idle, empty button is the mic while
 * dictation is on (while Stop holds the button the mic moves into the row). Touch controls keep focus in the field
 * (`keepFocus`: a cancelled `mousedown`, never `pointerdown`). Memoised: its props are scalars and stable callbacks,
 * so a keystroke in the field re-renders it only when what it shows changes.
 */
import {
	ArrowUp,
	Check,
	ChevronDown,
	Cpu,
	History,
	KeyRound,
	Mic,
	MicOff,
	Paperclip,
	Plus,
	Sparkles,
	Square,
	Workflow,
	Zap,
} from "lucide-react";
import {
	type ChangeEvent,
	type MouseEvent,
	memo,
	type ReactNode,
	type RefObject,
	Suspense,
	useEffect,
	useId,
	useMemo,
	useRef,
	useState,
} from "react";
import { ipcBackendDisplayName, ipcBackendKey, ipcBackendProviderMarkId } from "../../../../shared/account-channels";
import { accountDisplayIdentity, findAccountModel } from "../../../../shared/accounts";
import { useShellMode } from "../../../hooks/use-shell-mode";
import { lazyChunk } from "../../../lib/chunk-load";
import { useT } from "../../../lib/i18n";
import type { ComposerInputMode } from "../../../lib/input-modes";
import { actionKbd } from "../../../lib/keymap";
import { modelProviderGroup } from "../../../lib/model-provider-group";
import { hasAccountsApi, useAccountsStore } from "../../../stores/accounts";
import { useComposerStore } from "../../../stores/composer";
import { useFirstRunStore } from "../../../stores/first-run";
import { chosenModelOf, useModelStore } from "../../../stores/model";
import { useOrchestrationStore } from "../../../stores/orchestration";
import { useSessionStore } from "../../../stores/session";
import { useRuntimeTabId } from "../../../stores/session-runtime-context";
import { useSettingsStore } from "../../../stores/settings";
import { useTabsStore } from "../../../stores/tabs";
import { useUiStore } from "../../../stores/ui";
import {
	anchorFromEvent,
	Badge,
	BrandMark,
	Button,
	ContextMenu,
	type ContextMenuAnchor,
	IconButton,
	MenuButton,
	Tooltip,
} from "../../common";
import { ProviderMark } from "../../settings/providers/ProviderMark";
import { chipModelName } from "../../settings/providers/provider-marks";
import { ComposerSend } from "./ComposerLive";
import { ComposerModeExtras } from "./ComposerModes";
import { ContextUsagePopover } from "./ContextUsagePopover";
import type { DictationPhase } from "./DictationOverlay";
import { keepFocus } from "./keep-focus";
import { RunChip } from "./RunChip";
import { sendSlot } from "./send-slot";
import { useThinkingName, useThinkingSelector } from "./ThinkingControl";

const OrchestrationPopover = lazyChunk(() => import("./ComposerOrchestrationPopover"));

/** Settings row of the stock `stt.enabled` switch; the + menu's Dictation item opens it while dictation is off (stock owns the setting, nothing here writes it). */
const STT_SETTING_TARGET = "agent:setting-stt.enabled";

/**
 * The mic's press (`lib/dictation-press.ts`): a pointer press goes down and up (a tap toggles, a held press records
 * until release, its pointer captured so a release off the button still counts) and the click it makes is ignored; a
 * click no pointer press made (Enter or Space) toggles.
 */
function useMicPress(onMic: () => void, onDown: () => void, onUp: () => void) {
	const latest = useRef({ onMic, onDown, onUp });
	latest.current = { onMic, onDown, onUp };
	return useMemo(() => {
		let pressed = false;
		const release = () => latest.current.onUp();
		/** The click a pointer press made is the press's, not a click of its own. */
		const pressClick = () => {
			const was = pressed;
			pressed = false;
			return was;
		};
		return {
			props: {
				onPointerDown: (event: { button: number; pointerId: number; currentTarget: Element }) => {
					if (event.button !== 0) return;
					pressed = true;
					event.currentTarget.setPointerCapture?.(event.pointerId);
					latest.current.onDown();
				},
				onPointerUp: release,
				onPointerCancel: release,
				onClick: () => {
					if (!pressClick()) latest.current.onMic();
				},
			},
			/**
			 * For the Send slot's stop-and-send, which takes the mic's place under a finger still on it (one button node):
			 * that press's release ends a held take, and its click never sends.
			 */
			slotProps: (onSend: () => void) => ({
				onPointerUp: release,
				onPointerCancel: release,
				onClick: () => {
					if (!pressClick()) onSend();
				},
			}),
		};
	}, []);
}

export interface ComposerToolbarProps {
	/** The tab's route exists: without it the row is inert and busy. */
	routeReady: boolean;
	/** Touch input: no shortcut hints, and the + menu keeps the field's focus. */
	touchInput: boolean;
	/** Open the file chooser for any file (a phone's chooser also offers its photo library and camera). */
	onOpenFilePicker: () => void;
	fileInputRef: RefObject<HTMLInputElement | null>;
	onFilesPicked: (event: ChangeEvent<HTMLInputElement>) => void;
	onOpenHistory: () => void;
	onOpenSkills: () => void;
	/** The draft's `!` (bash) / `$` (python) mode, if any. */
	composerMode: ComposerInputMode | undefined;
	/** The draft is a `->` / `=>` queue shorthand; `queueSplitCount` > 1 when it splits into that many messages. */
	queued: boolean;
	queueSplitCount: number;
	/** The `!!` / `$$` form: kept out of the model context. */
	composerExcluded?: boolean;
	dictationPhase: DictationPhase;
	/** The mic's click from the keyboard: start a take, or end the one in flight. */
	onMic: () => void;
	/** The mic pressed and released: a tap toggles, a press held 300 ms records until release. */
	onMicDown: () => void;
	onMicUp: () => void;
	onStopAndSend: () => void;
	/** Something Stop ends: the run, or a prompt not yet sent. */
	stoppable: boolean;
	/** The draft holds text or a picture: while a turn runs the button is Send, else Stop. */
	hasDraft: boolean;
	sendDisabled: boolean;
	/** Which control stopped: the button itself, or its right-click / long-press menu. */
	onStop: (surface: "stop-button" | "send-menu") => void;
	onSend: () => void;
	/** The queue pill (QueueImpl): rendered before the action button; `null` when nothing is queued, so it reserves no width. */
	queueSlot?: ReactNode;
	/** A queued message is being edited: Send saves it (a check) (QueueImpl). */
	editingQueued?: boolean;
}

export const ComposerToolbar = memo(function ComposerToolbar({
	routeReady,
	touchInput,
	onOpenFilePicker,
	fileInputRef,
	onFilesPicked,
	onOpenHistory,
	onOpenSkills,
	composerMode,
	composerExcluded,
	queued,
	queueSplitCount,
	dictationPhase,
	onMic,
	onMicDown,
	onMicUp,
	onStopAndSend,
	stoppable,
	hasDraft,
	sendDisabled,
	onStop,
	onSend,
	queueSlot,
	editingQueued = false,
}: ComposerToolbarProps) {
	const t = useT();
	const isStreaming = useSessionStore(s => s.isStreaming);
	/** The person's model, also while a fallback answers in its place: the chip never shows the stand-in as picked. */
	const model = useModelStore(chosenModelOf);
	/** The model answering in its place while a fallback runs the session (`chosenModel` set); null otherwise. */
	const standIn = useModelStore(s => (s.chosenModel ? s.model : null));
	const settingUp = useFirstRunStore(s => s.phase !== "idle");
	const openModelPicker = useUiStore(s => s.openModelPicker);
	const openAccounts = useUiStore(s => s.openAccounts);
	const accountsApi = hasAccountsApi();
	const orchestrationAnchor = useRef<HTMLButtonElement>(null);
	const [orchestrationOpen, setOrchestrationOpen] = useState(false);
	const accounts = useAccountsStore(s => s.accounts);
	const accountsLoaded = useAccountsStore(s => s.loaded);
	const selectionByTab = useAccountsStore(s => s.selectionByTab);
	const defaultCoordinator = useOrchestrationStore(s => s.config.defaultCoordinator);
	const runtimeTabId = useRuntimeTabId();
	const activeTabId = useTabsStore(s => runtimeTabId ?? s.activeTabId);
	const isRemoteTab = useTabsStore(s => Boolean(s.tabs.find(tab => tab.id === activeTabId)?.device));
	const localAccountsActive = accountsApi && !isRemoteTab;

	useEffect(() => {
		if (!localAccountsActive) return;
		if (!useAccountsStore.getState().loaded) void useAccountsStore.getState().load();
		if (!useOrchestrationStore.getState().loaded) void useOrchestrationStore.getState().load();
	}, [localAccountsActive]);

	const enabledRegistered = useMemo(() => accounts.filter(account => account.enabled), [accounts]);
	const accountsPending = localAccountsActive && !accountsLoaded;
	const noRegisteredAccounts = localAccountsActive && accountsLoaded && enabledRegistered.length === 0;
	const activeCoordinator = useMemo(() => {
		if (!localAccountsActive || !accountsLoaded || enabledRegistered.length === 0) return null;
		const tabRef = activeTabId ? selectionByTab[activeTabId] : undefined;
		const candidateRef = tabRef ?? defaultCoordinator ?? null;
		const matchedAccount =
			(candidateRef ? enabledRegistered.find(account => account.id === candidateRef.accountId) : undefined) ??
			enabledRegistered[0];
		if (!matchedAccount) return null;
		const matchedModel =
			(candidateRef && candidateRef.accountId === matchedAccount.id
				? (findAccountModel(matchedAccount.cachedModels, candidateRef.modelId, candidateRef.subProvider) ??
					findAccountModel(matchedAccount.cachedModels, candidateRef.modelId))
				: undefined) ?? matchedAccount.cachedModels[0];
		const backendKey = ipcBackendKey(matchedAccount.backend);
		const disambiguate =
			enabledRegistered.filter(account => ipcBackendKey(account.backend) === backendKey).length > 1;
		return { account: matchedAccount, model: matchedModel ?? null, disambiguate };
	}, [localAccountsActive, accountsLoaded, enabledRegistered, activeTabId, selectionByTab, defaultCoordinator]);

	/** Agent `stt.enabled` setting: microphone dictation button in the composer. */
	const sttEnabled = useSettingsStore(s => s.sttEnabled);
	/** Phone: model, mode, approval, delegation and context live in the ⋯ sheet inside the box (`ComposerRunMenu`). */
	const phone = useShellMode() === "phone";
	/** Touch presses keep focus in the field: a tap on a control never closes the soft keyboard. */
	const hold = touchInput ? keepFocus : undefined;
	const recording = dictationPhase !== "idle";
	const keymapOverrides = useUiStore(s => s.keymapOverrides);
	const stopping = useComposerStore(s => s.stopping);
	const thinkingName = useThinkingName();
	const micPress = useMicPress(onMic, onMicDown, onMicUp);
	const supportsThinking = useModelStore(s => s.availableThinkingLevels.length > 0);
	// While first-run setup runs or the accounts registry is still loading, never flash a stale
	// host/OMP model; show the neutral prompt until the registry resolves.
	const coordinatorIdentity = activeCoordinator ? accountDisplayIdentity(activeCoordinator.account, accounts, t) : "";
	const modelLabel = accountsPending
		? t("input.chooseModel")
		: activeCoordinator
			? activeCoordinator.model?.name || activeCoordinator.model?.id || coordinatorIdentity
			: model && !settingUp && !localAccountsActive
				? model.name || model.id
				: t("input.chooseModel");
	// A phone's chip has no room for a brand word: an OMP account's chip there draws the provider its model runs on,
	// wearing the OMP mark as its picker tab does, so the word that mark draws goes ("Claude Sonnet 5.5" → "Sonnet 5.5",
	// not "Claude So…" in the 6 em the name has). A desktop chip keeps Momo's own mark and the whole name.
	const ompModel = activeCoordinator?.account.backend.kind === "omp" ? activeCoordinator.model : null;
	const ompVendorId = phone && !accountsPending ? (ompModel?.subProvider ?? ompModel?.provider) : undefined;
	// A numbered Claude API key route (`anthropic-api-key-2`) runs Anthropic's models: it draws that mark and name too.
	const ompVendorKey =
		ompVendorId && modelProviderGroup(ompVendorId) === "anthropic-api-key" ? "anthropic" : ompVendorId;
	const ompVendor = ompVendorKey && ompVendorKey !== "omp" ? { id: ompVendorKey, name: ompVendorKey } : null;
	// The chip beside the provider's mark leaves the brand word out ("Claude Opus 5.5" → "Opus 5.5") and names Auto
	// alone, not the effort Auto picked; the tooltip, the accessible name and the picker keep both in full.
	const chipProvider = accountsPending
		? null
		: activeCoordinator
			? (() => {
					const markId = ipcBackendProviderMarkId(activeCoordinator.account.backend);
					return markId
						? { id: markId, name: ipcBackendDisplayName(activeCoordinator.account.backend) }
						: ompVendor;
				})()
			: model && !settingUp && !localAccountsActive
				? { id: model.provider, name: model.provider }
				: null;
	const apiKeyRoute =
		!activeCoordinator &&
		!localAccountsActive &&
		chipProvider &&
		modelProviderGroup(chipProvider.id) === "anthropic-api-key";
	const rawChipLabel = chipProvider
		? chipModelName(apiKeyRoute ? { id: "anthropic", name: "Claude" } : chipProvider, modelLabel)
		: modelLabel;
	// Show the model name FIRST so long account labels never truncate the active model in the closed pill.
	const chipAccount = activeCoordinator?.disambiguate ? coordinatorIdentity : null;
	const routeLabel = activeCoordinator
		? `${modelLabel} · ${coordinatorIdentity}`
		: apiKeyRoute
			? t("modelPicker.apiModel", { model: modelLabel })
			: modelLabel;
	const hasActiveModel = Boolean(!accountsPending && (activeCoordinator || (model && !settingUp && !accountsApi)));
	const thinking = useThinkingSelector();
	const chipThinking = thinking === "auto" && supportsThinking ? t("input.thinking.name.auto") : thinkingName;
	// The chat's speed tier rides the chip as a glyph and in its tooltip and name: Fast outline, Ultrafast filled.
	const fastModeEnabled = useModelStore(s => s.fastModeEnabled);
	const ultrafastEnabled = useModelStore(s => s.ultrafastEnabled);
	const chipSpeed =
		hasActiveModel && !noRegisteredAccounts && fastModeEnabled ? (ultrafastEnabled ? "ultrafast" : "fast") : null;
	const speedLine = chipSpeed ? t(chipSpeed === "ultrafast" ? "input.ultrafast.on" : "input.fast.on") : null;
	const chipIcon: ReactNode | null = accountsPending ? (
		<Cpu aria-hidden className="size-(--sc-icon-md)" />
	) : noRegisteredAccounts ? (
		<Plus aria-hidden className="size-(--sc-icon-md)" />
	) : activeCoordinator?.account.backend.kind === "omp" ? (
		<span className="omp-model-mark">
			{ompVendor ? (
				<>
					<ProviderMark className="size-(--sc-icon-md)" provider={ompVendor} />
					<span
						className="absolute -right-1 -bottom-1 flex rounded-(--sc-radius-sm) bg-(--sc-surface-popover)"
						data-omp-badge
					>
						<BrandMark size={9} />
					</span>
				</>
			) : (
				<BrandMark size={14} />
			)}
		</span>
	) : chipProvider ? (
		<span className="omp-model-mark">
			{apiKeyRoute ? (
				<KeyRound aria-hidden className="size-(--sc-icon-md)" />
			) : (
				<ProviderMark className="size-(--sc-icon-md)" provider={chipProvider} />
			)}
		</span>
	) : activeCoordinator?.account.backend.kind === "direct_api" ? (
		<span className="omp-model-mark">
			<KeyRound aria-hidden className="size-(--sc-icon-md)" />
		</span>
	) : null;
	/** Said in the chip's tooltip and name while a fallback answers: the turn runs on it, the person's model stays. */
	const standInLine =
		standIn && !settingUp && !accountsPending
			? t(isStreaming ? "input.modelStandIn" : "input.modelStoodIn", {
					model: standIn.name || standIn.id,
					chosen: modelLabel,
				})
			: null;
	const modelTooltipContent = accountsPending
		? t("accounts.loading")
		: noRegisteredAccounts
			? t("accounts.empty.description")
			: activeCoordinator
				? [
						supportsThinking
							? t("input.modelTooltipThinking", {
									name: routeLabel,
									id: activeCoordinator.model?.id ?? activeCoordinator.account.id,
									level: thinkingName,
								})
							: routeLabel,
						standInLine,
					]
						.filter(Boolean)
						.join(" · ")
				: model && !accountsApi
					? settingUp
						? t("input.modelTooltip", { id: model.id })
						: [
								t("input.modelTooltipThinking", { name: routeLabel, id: model.id, level: thinkingName }),
								standInLine,
							]
								.filter(Boolean)
								.join(" · ")
					: t("input.model");
	const slot = sendSlot({
		// From the press on, not from the mic's opening: the finger's own mousedown follows on this button.
		recording: dictationPhase === "starting" || dictationPhase === "recording",
		editingQueued,
		stoppable,
		hasDraft,
		micOffered: phone && sttEnabled && !recording,
	});
	const stopHintId = useId();
	/** The long press / right click menu of the button while a turn runs, at the pointer (a bottom sheet on touch). */
	const [stopMenu, setStopMenu] = useState<ContextMenuAnchor | null>(null);
	const openStopMenu = slot.stopHint
		? (event: MouseEvent<HTMLElement>) => setStopMenu(anchorFromEvent(event))
		: undefined;
	// The menu belongs to this turn: once Stop is not offered (the turn ended, the draft emptied) it is gone for good,
	// never reopening on the next turn's draft.
	if (stopMenu && !slot.stopHint) setStopMenu(null);
	/** What a long press or right click offers while the button is not Stop: the button is named, and wears a small ■. */
	const stopHintProps = slot.stopHint ? { "aria-describedby": stopHintId, onContextMenu: openStopMenu } : {};
	const withStopHint = (glyph: ReactNode) =>
		slot.stopHint ? (
			<>
				{glyph}
				<span aria-hidden className="omp-send-stop-hint" data-send-stop-hint />
			</>
		) : (
			glyph
		);
	// While a turn runs Send steers it, and the button's tooltip says so; on the desktop it also says how to stop
	// without losing the draft.
	const sendTip = !isStreaming
		? t("input.send")
		: slot.stopHint && !touchInput
			? `${t("input.send.tipSteer")} · ${t("input.send.stopHintDesktop")}`
			: t("input.send.tipSteer");
	/** Dictation: the desktop button, or on a phone the empty button's mic (1 tap); while Stop holds the button, the row. */
	const micAtOldSpot = sttEnabled && (!phone || recording || slot.state === "stop");
	const stopState = slot.state === "stop";

	/** The queue pill and the one action button. A phone keeps them outside the row's sideways scroller, so they never move or scroll away. */
	const actions = (
		<div className="omp-composer-actions ml-1 flex items-center gap-1.5">
			{queueSlot}
			<span className="inline-flex items-center" data-slot="send">
				{slot.state === "mic" ? (
					<IconButton
						{...hold}
						className="omp-composer-action omp-composer-mic"
						disabled={!routeReady}
						icon={<Mic />}
						label={t("voice.mic.start")}
						{...micPress.props}
						variant="secondary"
					/>
				) : slot.state === "dictation" ? (
					<IconButton
						{...hold}
						{...stopHintProps}
						className="omp-composer-action relative"
						data-dictation-send
						disabled={!routeReady}
						icon={withStopHint(<ArrowUp />)}
						label={t("voice.dictation.stopAndSend")}
						{...micPress.slotProps(onStopAndSend)}
						variant="primary"
					/>
				) : (
					<ComposerSend
						cue={!stopState}
						label={stopState ? t("input.abort") : slot.state === "save" ? t("composerQueue.editSave") : sendTip}
						shortcut={stopState ? "Esc" : isStreaming || touchInput ? undefined : "↵"}
					>
						<IconButton
							{...hold}
							{...stopHintProps}
							className="omp-composer-action relative"
							data-send-editing={slot.state === "save" || undefined}
							data-send-lane={isStreaming && !stopState ? "steer" : undefined}
							data-send-state={slot.state}
							disabled={stopState ? !routeReady : sendDisabled}
							icon={
								stopState ? (
									<Square className="omp-composer-stop-glyph" fill="currentColor" />
								) : (
									withStopHint(slot.state === "save" ? <Check /> : <ArrowUp />)
								)
							}
							label={
								stopState
									? t("input.abort")
									: slot.state === "save"
										? t("composerQueue.editSave")
										: t("input.send")
							}
							loading={stopState && stopping}
							onClick={stopState ? () => onStop("stop-button") : onSend}
							tooltip={false}
							variant="primary"
						/>
					</ComposerSend>
				)}
			</span>
			{slot.stopHint && (
				<span className="sr-only" id={stopHintId}>
					{touchInput ? t("input.send.stopHintTouch") : t("input.send.stopHintDesktop")}
				</span>
			)}
			{stopMenu && (
				<ContextMenu
					align="end"
					ariaLabel={t("input.stopMenu")}
					items={[
						{
							id: "stop",
							label: t("input.abort"),
							description: t("input.stopKeepsDraft"),
							icon: Square,
							onSelect: () => {
								setStopMenu(null);
								onStop("send-menu");
							},
						},
					]}
					keepFocus={touchInput}
					onClose={() => setStopMenu(null)}
					side="above"
					above={stopMenu.y}
					x={stopMenu.x}
					y={stopMenu.y}
				/>
			)}
		</div>
	);
	/** Everything before Stop/Send: the whole row on the desktop, the sideways scroller on a phone. */
	const lead = (
		<>
			<MenuButton
				className="omp-composer-add"
				keepFocus={touchInput}
				icon={<Plus />}
				items={[
					// One item for every kind of file: with no `accept` filter a phone offers its photo library, camera and files
					// in one chooser.
					{
						id: "attach",
						label: t("input.attach"),
						icon: Paperclip,
						onSelect: () => onOpenFilePicker(),
					},
					{
						id: "history",
						label: t("input.history.title"),
						icon: History,
						shortcut: "⌃R",
						// One line per item: what it does in more words is the hover text.
						tooltip: t("input.history.menuDesc"),
						onSelect: onOpenHistory,
					},
					// Listed only while dictation is off, so the item names its action instead of saying it is off.
					...(sttEnabled
						? []
						: [
								{
									id: "dictation",
									label: t("voice.menu.enable"),
									icon: Mic,
									onSelect: () => useUiStore.getState().openSettings(STT_SETTING_TARGET),
								},
							]),
					{
						id: "skills",
						label: t("input.addMenu.skills"),
						icon: Sparkles,
						separatorBefore: true,
						onSelect: onOpenSkills,
					},
				]}
				label={t("input.addMenu")}
				side="above"
				size={phone ? "md" : "sm"}
			/>
			<input ref={fileInputRef} type="file" multiple className="hidden" onChange={onFilesPicked} />

			<RunChip />
			<IconButton
				{...hold}
				ref={orchestrationAnchor}
				icon={<Workflow />}
				label={t("settings.section.orchestration")}
				aria-haspopup="dialog"
				aria-expanded={orchestrationOpen}
				onClick={() => setOrchestrationOpen(open => !open)}
			/>
			{orchestrationOpen && (
				<Suspense fallback={null}>
					<OrchestrationPopover anchorRef={orchestrationAnchor} onClose={() => setOrchestrationOpen(false)} />
				</Suspense>
			)}
			<ComposerModeExtras />

			{composerMode && (
				<Tooltip content={composerMode === "bash" ? t("input.mode.bash.title") : t("input.mode.python.title")}>
					<span className="omp-composer-badge inline-flex min-w-0">
						<Badge className="min-w-0 shrink!" variant={composerMode === "bash" ? "info" : "warning"}>
							<span className="truncate">
								{composerMode === "bash"
									? t(composerExcluded ? "input.mode.bash.badgeExcluded" : "input.mode.bash.badge")
									: t(composerExcluded ? "input.mode.python.badgeExcluded" : "input.mode.python.badge")}
							</span>
						</Badge>
					</span>
				</Tooltip>
			)}
			{queued && (
				<Tooltip content={t("input.queue.title")}>
					<span className="omp-composer-badge inline-flex min-w-0">
						<Badge className="min-w-0 shrink!" variant="warning">
							<span className="truncate">
								{queueSplitCount > 1
									? t("input.queue.badgeSplit", { count: queueSplitCount })
									: stoppable
										? t("input.queue.badge")
										: t("input.queue.badgeIdle")}
							</span>
						</Badge>
					</span>
				</Tooltip>
			)}

			<div className="omp-composer-spacer flex-1" />

			<div className="omp-composer-send-cluster flex min-w-0 shrink items-center gap-1">
				<Tooltip
					content={speedLine ? `${modelTooltipContent} · ${speedLine}` : modelTooltipContent}
					shortcut={noRegisteredAccounts ? undefined : actionKbd("model.select", keymapOverrides)}
				>
					<Button
						className="omp-composer-chip omp-composer-fold-4 min-w-0 max-w-64 shrink!"
						data-model-chip
						data-model-chip-empty={noRegisteredAccounts ? "true" : undefined}
						data-model-standin={standInLine ? "" : undefined}
						icon={chipIcon ?? <Cpu aria-hidden />}
						onClick={() => (noRegisteredAccounts ? openAccounts("add") : openModelPicker())}
						size="sm"
						trailingIcon={
							noRegisteredAccounts ? undefined : (
								<ChevronDown aria-hidden className="omp-composer-chevron text-(--sc-text-subtle)" />
							)
						}
						variant={noRegisteredAccounts ? "secondary" : "ghost"}
					>
						<span aria-hidden className="omp-composer-model-label truncate">
							{noRegisteredAccounts
								? t("input.connectAccount")
								: apiKeyRoute
									? t("modelPicker.apiModel", { model: rawChipLabel })
									: rawChipLabel}
							{chipAccount && <span className="omp-composer-model-account"> · {chipAccount}</span>}
						</span>
						{!noRegisteredAccounts && hasActiveModel && supportsThinking && (
							<span aria-hidden className="omp-composer-effort shrink-0 font-normal text-(--sc-text-subtle)">
								· {chipThinking}
							</span>
						)}
						{chipSpeed && (
							<Zap
								aria-hidden
								className="omp-composer-speed size-(--sc-icon-sm) shrink-0 text-(--sc-accent)"
								data-model-speed={chipSpeed}
								fill={chipSpeed === "ultrafast" ? "currentColor" : "none"}
							/>
						)}
						<span className="sr-only">
							{noRegisteredAccounts
								? t("input.connectAccount")
								: hasActiveModel
									? [
											supportsThinking
												? t("input.modelLabelThinking", { model: routeLabel, level: thinkingName })
												: t("input.modelLabel", { model: routeLabel }),
											standInLine,
											speedLine,
										]
											.filter(Boolean)
											.join(". ")
									: t("input.modelLabel", { model: modelLabel })}
						</span>
					</Button>
				</Tooltip>
				{!settingUp && <ContextUsagePopover variant={phone ? "sheet" : "ring"} />}
				{micAtOldSpot && (
					<IconButton
						{...hold}
						className="omp-composer-mic"
						data-recording={recording ? "" : undefined}
						icon={
							recording ? (
								// While a turn runs a second filled square would read as another Stop.
								isStreaming ? (
									<MicOff />
								) : (
									<Square className="omp-pulse-dot" fill="currentColor" />
								)
							) : (
								<Mic />
							)
						}
						label={recording ? t("voice.mic.stop") : t("voice.mic.start")}
						{...micPress.props}
						shortcut={touchInput ? undefined : actionKbd("voice.dictate", keymapOverrides)}
						size="sm"
					/>
				)}
				{!phone && actions}
			</div>
		</>
	);

	return (
		<div
			aria-busy={!routeReady}
			aria-label={t("input.toolbar")}
			className="omp-composer-toolbar flex min-h-10 flex-nowrap items-center gap-1 px-2 pb-2"
			data-turn-running={isStreaming || undefined}
			inert={!routeReady}
			role="toolbar"
		>
			{phone ? (
				<>
					<div className="omp-composer-scroll">{lead}</div>
					{actions}
				</>
			) : (
				lead
			)}
		</div>
	);
});
