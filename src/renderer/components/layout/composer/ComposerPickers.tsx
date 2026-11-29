/**
 * The pickers that open over the composer: the ⌃R prompt-history search and the + menu's skill picker. Each
 * hands focus back to the field when it closes.
 */
import { type RefObject, Suspense } from "react";
import type { AvailableCommand } from "../../../../shared/rpc-types";
import { useOverlayPresence } from "../../../hooks/use-overlay-presence";
import { lazyChunk, loadChunk } from "../../../lib/chunk-load";
import { useUiStore } from "../../../stores/ui";
import type { HistorySearchOverlay as HistorySearchOverlayComponent } from "./HistorySearchOverlay";
import type { SkillPickerOverlay as SkillPickerOverlayComponent } from "./SkillPickerOverlay";

/** The pickers once their chunks loaded (AppShell's preload or first open): drawn directly, never suspended. */
let loadedHistory: typeof HistorySearchOverlayComponent | undefined;
let loadedSkills: typeof SkillPickerOverlayComponent | undefined;

const loadHistory = () =>
	import("./HistorySearchOverlay").then(m => {
		loadedHistory = m.HistorySearchOverlay;
		return { default: m.HistorySearchOverlay };
	});
const loadSkills = () =>
	import("./SkillPickerOverlay").then(m => {
		loadedSkills = m.SkillPickerOverlay;
		return { default: m.SkillPickerOverlay };
	});

const LazyHistorySearchOverlay = lazyChunk(loadHistory);
const LazySkillPickerOverlay = lazyChunk(loadSkills);

/** Loads the composer's history and skill pickers before their first open (AppShell). */
export function preloadComposerPickers(): Promise<void> {
	return Promise.all([loadChunk(loadHistory).catch(() => {}), loadChunk(loadSkills).catch(() => {})]).then(() => {});
}

export function ComposerPickers({
	historyOpen,
	skillsOpen,
	cwd,
	commands,
	textareaRef,
	closeHistory,
	closeSkills,
	onPickHistory,
	onPickSkill,
}: {
	historyOpen: boolean;
	skillsOpen: boolean;
	cwd: string;
	/** The tab's commands; the `skill:` ones are the skills offered. */
	commands: readonly AvailableCommand[];
	textareaRef: RefObject<HTMLTextAreaElement | null>;
	closeHistory: () => void;
	closeSkills: () => void;
	/** A history entry was picked (the picker already closed and focused the field). */
	onPickHistory: (prompt: string) => void;
	/** A skill was picked (the picker already closed and focused the field). */
	onPickSkill: (name: string) => void;
}) {
	const openSettings = useUiStore(s => s.openSettings);
	// Each picker stays mounted for its exit (`omp-pop-out`, the `instant` token); `closing` makes it ignore input.
	const history = useOverlayPresence(historyOpen, "instant");
	const skillsPicker = useOverlayPresence(skillsOpen, "instant");
	const HistoryOverlay = loadedHistory ?? LazyHistorySearchOverlay;
	const SkillOverlay = loadedSkills ?? LazySkillPickerOverlay;
	return (
		<Suspense fallback={null}>
			{history.mounted && (
				<HistoryOverlay
					closing={history.closing}
					cwd={cwd}
					onSelect={prompt => {
						closeHistory();
						textareaRef.current?.focus();
						onPickHistory(prompt);
					}}
					onClose={() => {
						closeHistory();
						requestAnimationFrame(() => textareaRef.current?.focus());
					}}
				/>
			)}
			{skillsPicker.mounted && (
				<SkillOverlay
					closing={skillsPicker.closing}
					skills={commands
						.filter(command => command.name.startsWith("skill:"))
						.map(command => ({
							name: command.name.slice("skill:".length),
							description: command.description ?? "",
						}))
						.sort((a, b) => a.name.localeCompare(b.name))}
					onClose={() => {
						closeSkills();
						requestAnimationFrame(() => textareaRef.current?.focus());
					}}
					onManage={() => {
						closeSkills();
						openSettings("tools:skills");
					}}
					onSelect={name => {
						closeSkills();
						textareaRef.current?.focus();
						onPickSkill(name);
					}}
				/>
			)}
		</Suspense>
	);
}
