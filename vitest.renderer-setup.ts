// The renderer tests' DOM is linkedom, which has no `document.compatMode`. KaTeX reads it when it loads and, on a
// document that is not in standards mode, warns about quirks mode (once per test file that renders Markdown) and
// replaces its DOM renderer with one that throws. The app's pages are standards mode (index.html and web.html carry a
// doctype); linkedom's documents read the same here.
import { parseHTML } from "linkedom";
import { beforeAll } from "vitest";

// Linkedom forwards unknown window properties to Node. With no storage file,
// reading Node 25's getter warns in every worker and returns an empty object
// on which even localStorage?.setItem throws. Leave storage to each fixture.
if (
	Object.getOwnPropertyDescriptor(globalThis, "localStorage")?.get &&
	!process.execArgv.some(flag => flag.startsWith("--localstorage-file")) &&
	!process.env.NODE_OPTIONS?.includes("--localstorage-file")
) {
	Reflect.deleteProperty(globalThis, "localStorage");
}

const documentProto = Object.getPrototypeOf(parseHTML("<!doctype html><html></html>").document) as object;
if (!("compatMode" in documentProto)) {
	Object.defineProperty(documentProto, "compatMode", { configurable: true, get: () => "CSS1Compat" });
}

// linkedom's selector engine knows no `:focus-visible` and throws on it. Tooltip asks it of every control that takes
// the focus, so a test that moves the focus (a roving toolbar's arrow keys) raised it as an unhandled error after its
// test had passed, and the run failed. Here it is what a keyboard's focus is: the document's focused element (a test
// that follows the focus defines `document.activeElement`).
const elementProto = (() => {
	let proto = Object.getPrototypeOf(parseHTML("<html></html>").document.createElement("div")) as object | null;
	while (proto && !Object.hasOwn(proto, "matches")) proto = Object.getPrototypeOf(proto) as object | null;
	return proto as { matches: (this: Element, selector: string) => boolean } | null;
})();
if (elementProto) {
	const matches = elementProto.matches;
	elementProto.matches = function (this: Element, selector: string) {
		return selector === ":focus-visible" ? this.ownerDocument?.activeElement === this : matches.call(this, selector);
	};
}

// linkedom's window has no viewport size, so a popover or tooltip that clamps itself to the window computed NaN and
// React warned about a `left: NaN` style in every file that renders one. A test file installs its own window at its
// top level, which runs before this hook; one that sets a size itself keeps it.
beforeAll(() => {
	const win = (globalThis as { window?: Record<string, unknown> }).window;
	if (!win) return;
	for (const [key, value] of [
		["innerWidth", 1280],
		["innerHeight", 800],
	] as const) {
		if (win[key] === undefined && Object.getOwnPropertyDescriptor(win, key)?.set === undefined) {
			Object.defineProperty(win, key, { configurable: true, writable: true, value });
		}
	}
});
