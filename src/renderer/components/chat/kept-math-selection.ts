/**
 * An equation selected in a streaming reply stays selected when a redraw replaces its element (Orca's
 * `use-kept-math-selection.ts`, MIT, see THIRD_PARTY_NOTICES.txt): the paragraph that holds it moves from the
 * streaming tail into a finished block once it ends, and the typeset equation is drawn again there. The replacement,
 * the same TeX at the same place among the reply's equations with that TeX, is selected instead.
 *
 * Momo's change: an equation is KaTeX's `.katex` element and its source is the TeX KaTeX keeps in its MathML
 * annotation, not Orca's `data-math-source`.
 */
import { type RefObject, useEffect, useLayoutEffect, useRef } from "react";

type MathSelection = { element: Element; source: string; index: number };

const MATH = ".katex";

function mathSource(math: Element): string {
	return math.querySelector("annotation")?.textContent ?? math.textContent ?? "";
}

function equationsWithSource(root: HTMLElement, source: string): Element[] {
	return [...root.querySelectorAll(MATH)].filter(math => mathSource(math) === source);
}

function selectedEquation(root: HTMLElement): MathSelection | null {
	const selection = document.getSelection?.();
	if (!selection || selection.isCollapsed || selection.rangeCount === 0) return null;
	const container = selection.getRangeAt(0).commonAncestorContainer;
	const within = container instanceof Element ? container : container.parentElement;
	const math = within?.closest(MATH);
	if (!math || !root.contains(math)) return null;
	const source = mathSource(math);
	return { element: math, source, index: equationsWithSource(root, source).indexOf(math) };
}

/** While `active`, an equation selected under `root` keeps the selection across a redraw that replaces it. */
export function useKeptMathSelection(root: RefObject<HTMLElement | null>, active: boolean): void {
	const kept = useRef<MathSelection | null>(null);
	useEffect(() => {
		if (!active) {
			kept.current = null;
			return;
		}
		const note = () => {
			kept.current = root.current ? selectedEquation(root.current) : null;
		};
		// A reader's own click or key may clear the selection; that is theirs to keep cleared.
		const forget = () => {
			kept.current = null;
		};
		note();
		document.addEventListener("selectionchange", note);
		document.addEventListener("pointerdown", forget, true);
		document.addEventListener("keydown", forget, true);
		return () => {
			document.removeEventListener("selectionchange", note);
			document.removeEventListener("pointerdown", forget, true);
			document.removeEventListener("keydown", forget, true);
		};
	}, [active, root]);
	// Runs in the commit that replaced the element, before the browser reports the lost selection.
	useLayoutEffect(() => {
		const was = kept.current;
		const element = root.current;
		const selection = document.getSelection?.();
		if (!was || was.element.isConnected || !element || !selection) return;
		const replacement = equationsWithSource(element, was.source)[was.index];
		if (!replacement) return;
		const next = document.createRange();
		next.selectNodeContents(replacement);
		selection.removeAllRanges();
		selection.addRange(next);
		kept.current = { element: replacement, source: was.source, index: was.index };
	});
}
