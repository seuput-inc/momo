/**
 * Brings a find match into view inside the scroll boxes around it, from the innermost out to the transcript (Orca's
 * `native-chat-find-visibility.ts`, MIT, see THIRD_PARTY_NOTICES.txt): a match in a code block's hidden lines is
 * scrolled into the block's view before the transcript brings the block mid-view.
 */
export function revealInNestedBoxes(range: Range, transcript: HTMLElement): void {
	const box = range.getBoundingClientRect();
	for (
		let element = range.startContainer.parentElement;
		element && element !== transcript;
		element = element.parentElement
	) {
		const style = getComputedStyle(element);
		const scrollsY =
			(style.overflowY === "auto" || style.overflowY === "scroll") && element.scrollHeight > element.clientHeight;
		const scrollsX =
			(style.overflowX === "auto" || style.overflowX === "scroll") && element.scrollWidth > element.clientWidth;
		if (!scrollsY && !scrollsX) continue;
		const outer = element.getBoundingClientRect();
		if (scrollsY && (box.top < outer.top || box.bottom > outer.bottom))
			element.scrollTop += box.top - outer.top - (outer.height - box.height) / 2;
		if (scrollsX && (box.left < outer.left || box.right > outer.right))
			element.scrollLeft += box.left - outer.left - (outer.width - box.width) / 2;
	}
}
