import { beforeAll, vi } from "vitest";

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

// Install these fixes when a file imports the real DOM. Store and utility tests without a DOM
// can skip loading linkedom altogether. No globals are created here.
vi.mock(import("linkedom"), async importOriginal => {
	const dom = await importOriginal();
	// KaTeX checks standards mode when it loads. Both app pages have a doctype.
	if (!("compatMode" in dom.Document.prototype)) {
		Object.defineProperty(dom.Document.prototype, "compatMode", { configurable: true, get: () => "CSS1Compat" });
	}

	// linkedom throws for :focus-visible. Tooltip checks it on focus, including in keyboard navigation tests.
	const element: { matches: (this: Element, selector: string) => boolean } = dom.Element.prototype;
	const matches = element.matches;
	element.matches = function (this: Element, selector: string) {
		return selector === ":focus-visible" ? this.ownerDocument?.activeElement === this : matches.call(this, selector);
	};

	// Its media elements have no playback at all; a player lets go of its file as it leaves (MediaPlayer.tsx).
	for (const player of dom.parseHTML("<video></video><audio></audio>").document.querySelectorAll("video, audio"))
		Object.assign(Object.getPrototypeOf(player), { pause() {}, load() {} });
	return dom;
});

// linkedom's window has no viewport size, so a popover or tooltip that clamps itself to the window computed NaN and
// React warned about a `left: NaN` style in every file that renders one. A test file installs its own window at its
// top level, which runs before this hook; one that sets a size itself keeps it.
beforeAll(() => {
	const win = globalThis.window;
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
