/**
 * The document's own chords: ⌘E goes through reading, editing and both side by side, ⌘S saves now, and Back and
 * Forward (⌘[ ⌘], or what the person set for them) walk the documents. They are heard before the editor, whose own
 * ⌘[ would indent.
 */
import { useEffect, useRef } from "react";
import { exportSessionHtml } from "../../lib/export-session";
import { isImeKeyEvent } from "../../lib/ime";
import { chordFromEvent, compileKeymap, KEYMAP_ACTIONS, platformChord } from "../../lib/keymap";
import { useHomeWords } from "../../locales/home-repo";
import { useHomeRepoStore } from "../../stores/home-repo";
import { toastError } from "../../stores/toast";
import { useUiStore } from "../../stores/ui";

/** The document on screen goes on to its next view; null beside the graph, the inbox and an unconnected page. */
let cycle: (() => void) | null = null;

/** The document pane's side: what ⌘E does while it is on screen. */
export function useViewCycle(next: () => void): void {
	const newest = useRef(next);
	newest.current = next;
	useEffect(() => {
		const mine = () => newest.current();
		cycle = mine;
		return () => {
			if (cycle === mine) cycle = null;
		};
	}, []);
}

/** The page's side: it hears the chords in every view. */
export function useDocumentKeys(): void {
	const words = useHomeWords();
	const failed = useRef(words.failed);
	failed.current = words.failed;
	const overrides = useUiStore(state => state.keymapOverrides);
	useEffect(() => {
		const keymap = compileKeymap(KEYMAP_ACTIONS, overrides);
		const [mode, save] = [platformChord("⌘E"), platformChord("⌘S")];
		/** Whether the command key is down, for a chord the app menu takes before the page. */
		let command = false;
		const onKey = (event: KeyboardEvent) => {
			command = event.metaKey || event.ctrlKey;
			if (
				event.type === "keyup" ||
				event.repeat ||
				isImeKeyEvent(event) ||
				document.querySelector('[role="dialog"]')
			)
				return;
			const chord = chordFromEvent(event);
			const action = chord ? keymap.get(chord) : undefined;
			const { path, step, save: write } = useHomeRepoStore.getState();
			if (chord === mode && cycle) cycle();
			else if (chord === save) {
				if (path) void write(path);
			} else if (action === "nav.back") step("back");
			else if (action === "nav.forward") step("forward");
			else return;
			event.preventDefault();
			event.stopPropagation();
		};
		const released = () => {
			command = false;
		};
		window.addEventListener("keydown", onKey, true);
		window.addEventListener("keyup", onKey, true);
		window.addEventListener("blur", released);
		// The desktop menu owns ⌘E (Export HTML) and sends its action instead of the key. On this page the chord means the
		// document; the item picked with the pointer still exports the session.
		const unsubscribe = window.omp.events?.onMenuAction?.(action => {
			if (action !== "export-html") return;
			if (command && cycle) cycle();
			else exportSessionHtml().catch((error: unknown) => toastError({ title: failed.current, error }));
		});
		return () => {
			window.removeEventListener("keydown", onKey, true);
			window.removeEventListener("keyup", onKey, true);
			window.removeEventListener("blur", released);
			unsubscribe?.();
		};
	}, [overrides]);
}
