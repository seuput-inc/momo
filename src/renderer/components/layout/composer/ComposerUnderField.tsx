/** The quiet row between the field and the toolbar that never covers the draft: the dictation bar, or the error a take ended in. */
import { useRef } from "react";
import type { DictationTake } from "../../../hooks/use-dictation-take";
import { idleChunk } from "../../../lib/chunk-load";
import { Collapse } from "../../common";

// Drawn only while a take runs or after one failed: off the phone's first screen, loaded at the first idle moment
// so the first take draws its bar at once (scripts/check-main-bundle.ts).
const loadOverlay = () => import("./DictationOverlay");
const overlay = idleChunk(
	() => loadOverlay().then(module => module.DictationOverlay),
	() => null,
);
const failureNotice = idleChunk(
	() => loadOverlay().then(module => module.DictationFailureNotice),
	() => null,
);
const DictationOverlay = overlay.Component;
const DictationFailureNotice = failureNotice.Component;

/** Loads the bar and the failure notice now, as the first idle moment would: the state a take normally starts in. */
export function preloadDictationViews(): Promise<unknown> {
	return Promise.all([overlay.preload(), failureNotice.preload()]);
}

export function ComposerUnderField({
	dictation,
}: {
	dictation: Pick<
		DictationTake,
		"phase" | "levels" | "startedAt" | "preparing" | "words" | "failure" | "dismissFailure"
	>;
}) {
	const bar =
		dictation.phase !== "idle"
			? {
					phase: dictation.phase,
					levels: dictation.levels,
					startedAt: dictation.startedAt,
					preparing: dictation.preparing,
					words: dictation.words,
				}
			: null;
	// The bar folds away with its last content (`Collapse` keeps it mounted for that).
	const held = useRef(bar);
	if (bar) held.current = bar;
	return (
		<>
			<Collapse open={bar !== null}>
				{held.current && (
					<DictationOverlay
						levels={held.current.levels}
						phase={held.current.phase}
						preparing={held.current.preparing}
						startedAt={held.current.startedAt}
						words={held.current.words}
					/>
				)}
			</Collapse>
			{bar === null && dictation.failure && (
				<DictationFailureNotice failure={dictation.failure} onDismiss={dictation.dismissFailure} />
			)}
		</>
	);
}
