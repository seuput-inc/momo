/**
 * Which reader inputs may take the transcript off its tail, adapted from Orca's `native-chat-reader-scroll-input.ts`
 * (MIT, see THIRD_PARTY_NOTICES.txt): input owns departure from following, and only input that can move the
 * transcript counts. A nested scroll area (a code block, a tool's output, reasoning) owns a gesture while it can still
 * move that way, and one that does not chain (overscroll contained) owns it always; a zoom (ctrl+wheel) scrolls
 * nothing; a key typed in a field, or pressed with a modifier, moves a caret or runs a shortcut, not the view.
 */

/** Whether a gesture `direction` (-1 up, 1 down, 0 either) from `target` would reach the transcript. */
export function gestureReachesTranscript(
	target: EventTarget | null,
	transcript: HTMLElement,
	direction: -1 | 0 | 1,
): boolean {
	if (!(target instanceof Element) || !transcript.contains(target)) return true;
	for (let element: Element | null = target; element && element !== transcript; element = element.parentElement) {
		const style = getComputedStyle(element);
		if (style.overflowY !== "auto" && style.overflowY !== "scroll") continue;
		if (element.scrollHeight <= element.clientHeight) continue;
		const canMove =
			direction < 0
				? element.scrollTop > 0
				: direction > 0
					? element.scrollTop < element.scrollHeight - element.clientHeight
					: true;
		if (canMove || style.overscrollBehaviorY === "contain" || style.overscrollBehaviorY === "none") return false;
	}
	return true;
}

/** A key the transcript scrolls by: never one typed in a field, pressed with a modifier or while composing. */
export function scrollKeyReachesTranscript(event: {
	key: string;
	target: EventTarget | null;
	altKey: boolean;
	ctrlKey: boolean;
	metaKey: boolean;
	shiftKey: boolean;
	nativeEvent?: { isComposing?: boolean };
}): boolean {
	const target = event.target;
	if (target instanceof HTMLElement && (target.isContentEditable || target.closest("input, textarea, select")))
		return false;
	if (event.nativeEvent?.isComposing) return false;
	return !(event.altKey || event.ctrlKey || event.metaKey || (event.shiftKey && event.key !== " "));
}
