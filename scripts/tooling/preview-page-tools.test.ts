import { readFileSync } from "node:fs";
import { runInNewContext } from "node:vm";
import { parseHTML } from "linkedom";
import { expect, it, vi } from "vitest";

const source = readFileSync("native/momo/crates/tauri-shell/src/preview/tabs/page_tools.js", "utf8");

// Exercise the same isolated script tools.rs injects. linkedom has no layout or hit testing.
function page(extra = "") {
	const { document, window } = parseHTML(
		`<!doctype html><html><body><button id="save"><span>Save</span></button>${extra}</body></html>`,
	);
	const save = document.getElementById("save")!;
	const rect = { left: 20, top: 24, width: 100, height: 40, right: 120, bottom: 64 };
	for (const element of document.querySelectorAll("*")) {
		Object.assign(element, {
			getBoundingClientRect: () => rect,
			checkVisibility: () => true,
		});
	}
	const hit = vi.fn(() => save.firstElementChild);
	Object.assign(document, { elementFromPoint: hit });
	const attached = vi.spyOn(window.HTMLElement.prototype, "attachShadow");
	const frame = Promise.withResolvers<void>();
	const scope = {
		document,
		innerWidth: 390,
		MutationObserver: window.MutationObserver,
		requestAnimationFrame: (paint: () => void) => {
			paint();
			frame.resolve();
		},
		innerHeight: 844,
		CSS: { escape: String },
		addEventListener: window.addEventListener.bind(window),
	};
	const tools = runInNewContext(`${source}\nglobalThis.__momo`, scope);
	const shadow: ShadowRoot = attached.mock.results[0].value;
	attached.mockRestore();
	return { tools, shadow, save, hit, rect, window, document, painted: frame.promise };
}

const description = { selector: "#save", tag: "button", text: "Save" };

it("uses picker descriptions, bounds the overview and leaves field values out", () => {
	const { tools } = page(
		`<input id="pwd" aria-label="Password" type="password" value="private">${"a".repeat(5000)}${"<button>Extra</button>".repeat(40)}`,
	);
	expect(tools.inspectElement("#save")).toEqual(description);
	const overview = tools.inspectElement(null);
	expect(overview.elements[0]).toEqual(description);
	expect(overview.elements[1].text).toBe("Password");
	expect(overview.elements.length).toBeLessThanOrEqual(30);
	expect(overview.text.length).toBeLessThanOrEqual(4000);
	expect(JSON.stringify(overview)).not.toContain("private");
});

it("does not return the initial content of an unlabelled text field", () => {
	const { tools } = page('<textarea id="notes">private</textarea>');
	expect(tools.inspectElement("#notes")?.text).toBe("");
});

it("drops stale notes when the page replaces a target and clears on pagehide", async () => {
	const { tools, shadow, save, window, painted } = page();
	tools.annotate("#save", "First");
	save.replaceWith(save.cloneNode(true));
	await painted;
	expect(shadow.querySelector(".annotation")).toBeNull();
	window.document.body.replaceChildren(save);
	tools.annotate("#save", "Second");
	expect(shadow.querySelector(".annotation")?.textContent).toBe("Second");
	window.dispatchEvent(new window.Event("pagehide"));
	expect(shadow.querySelector(".annotation")).toBeNull();
});

it("keeps agent explanations literal, follows the target and clears without touching user pins", () => {
	const { tools, shadow, rect, window, document } = page();
	tools.pins([{ selector: "#save", n: 1 }]);
	expect(tools.annotate("#save", "<b>Save</b>")).toEqual(description);
	expect(shadow.querySelector(".annotation")?.textContent).toBe("<b>Save</b>");
	expect(shadow.querySelector("b")).toBeNull();
	expect(document.querySelector("[data-momo-overlay]")?.shadowRoot).toBeNull();
	rect.left = 72;
	window.dispatchEvent(new window.Event("scroll"));
	expect(shadow.querySelector<HTMLElement>(".box")?.style.left).toBe("72px");
	tools.annotate("#save", "Updated");
	expect(shadow.querySelectorAll(".annotation")).toHaveLength(1);
	expect(shadow.querySelector(".annotation")?.textContent).toBe("Updated");
	expect(tools.clearAnnotations()).toBe(true);
	expect(shadow.querySelector(".annotation, .box")).toBeNull();
	expect(shadow.querySelector(".pin")?.textContent).toBe("1");
});

it("bounds agent annotations, accepts 500 Unicode characters and drops the oldest first", () => {
	const { tools, shadow } = page(Array.from({ length: 9 }, (_, i) => `<button id="b${i}">B</button>`).join(""));
	for (let i = 0; i < 9; i++) tools.annotate(`#b${i}`, String(i));
	expect([...shadow.querySelectorAll(".annotation")].map(node => node.textContent)).toEqual("12345678".split(""));
	expect(tools.annotate("#save", "🐢".repeat(500))).toEqual(description);
	expect(tools.annotate("#save", "🐢".repeat(501))).toBeNull();
});

it("refuses bad selectors, invisible targets and a click intercepted by another element", () => {
	const { tools, hit, rect, document } = page("<aside>Cover</aside>");
	for (const selector of ["[", "#gone", ""]) {
		expect(tools.inspectElement(selector)).toBeNull();
		expect(tools.annotate(selector, "Note")).toBeNull();
		expect(tools.locate(selector)).toBeNull();
	}
	expect(tools.locate("#save")).toEqual({ x: 70, y: 44 });
	hit.mockReturnValueOnce(document.querySelector("aside"));
	expect(tools.locate("#save")).toBeNull();
	rect.width = 0;
	expect(tools.locate("#save")).toBeNull();
	expect(tools.annotate("#save", "Note")).toBeNull();
});
