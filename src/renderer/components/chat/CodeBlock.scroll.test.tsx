import { parseHTML } from "linkedom";
import { act, type ReactElement } from "react";
import { afterEach, describe, expect, it } from "vitest";
import { I18nProvider } from "../../lib/i18n";

const { document, window, Event, HTMLElement, Node } = parseHTML("<html><body></body></html>");
Object.assign(globalThis as Record<string, unknown>, {
	document,
	window,
	Event,
	HTMLElement,
	Node,
	IS_REACT_ACT_ENVIRONMENT: true,
});
// linkedom lays nothing out: a <pre> reports the width its longest line would take, every box 300 × 200.
const LINE_PX = 8;
Object.defineProperties(HTMLElement.prototype, {
	clientWidth: { configurable: true, get: () => 300 },
	clientHeight: { configurable: true, get: () => 200 },
	scrollWidth: {
		configurable: true,
		get(this: HTMLElement) {
			if (this.tagName !== "PRE") return 300;
			return Math.max(300, ...(this.textContent ?? "").split("\n").map(line => line.length * LINE_PX));
		},
	},
	scrollHeight: { configurable: true, get: () => 200 },
});

// The live observers and what each watches, so a test can tell which <pre> is measured on a resize.
const observed = new Set<Element>();
(globalThis as Record<string, unknown>).ResizeObserver = class {
	#mine: Element[] = [];
	observe(element: Element) {
		this.#mine.push(element);
		observed.add(element);
	}
	disconnect() {
		for (const element of this.#mine) observed.delete(element);
	}
};

const { createRoot } = await import("react-dom/client");
const { CodeBlock } = await import("./CodeBlock");

let root: ReturnType<typeof createRoot> | undefined;
afterEach(async () => {
	await act(async () => root?.unmount());
	root = undefined;
	document.body.innerHTML = "";
});

async function mount(code: string, showLineNumbers = true): Promise<void> {
	if (!root) {
		const host = document.createElement("div");
		document.body.append(host);
		root = createRoot(host);
	}
	await act(async () =>
		root?.render(
			<I18nProvider>
				<CodeBlock code={code} language="plaintext" showLineNumbers={showLineNumbers} />
			</I18nProvider>,
		),
	);
}

describe("CodeBlock keyboard scrolling", () => {
	it("gives a block whose code runs past its width a tab stop, and a block that fits none", async () => {
		await mount(`const wide = "${"x".repeat(80)}";`);
		const pre = document.querySelector("pre");
		expect(pre?.getAttribute("tabindex")).toBe("0");
		expect(pre?.getAttribute("aria-label")).toBe("Code");

		await act(async () => root?.unmount());
		root = undefined;
		document.body.innerHTML = "";
		await mount("const short = 1;");
		expect(document.querySelector("pre")?.hasAttribute("tabindex")).toBe(false);
	});

	it("measures the <pre> that replaced the old one when line numbers are switched", async () => {
		const wide = `const wide = "${"x".repeat(80)}";`;
		await mount(wide, false);
		expect(document.querySelector("pre")?.getAttribute("tabindex")).toBe("0");
		await mount(wide, true);
		const pre = document.querySelector("pre");
		expect(pre?.getAttribute("tabindex")).toBe("0");
		// A later resize is measured on the <pre> now on screen, not the one the switch removed.
		expect(pre && observed.has(pre)).toBe(true);
	});

	it("names only the language, as Orca's code block does, and offers inert preview for HTML documents", async () => {
		// Pre-warm the lazy preview chunk so React.lazy resolves deterministically under act().
		await import("./InlineVisualCard");
		const htmlDoc = "<!doctype html>\n<html>\n<body><h1>Card</h1></body>\n</html>";
		const host = document.createElement("div");
		document.body.append(host);
		root = createRoot(host);
		await act(async () =>
			root?.render(
				<I18nProvider>
					<CodeBlock chrome="reply" code={htmlDoc} language="html" showWrap />
				</I18nProvider>,
			),
		);
		expect(host.querySelector("[data-figure-meta]")).toBeNull();
		expect(host.querySelector(".omp-code-header")).not.toBeNull();
		const previewBtn = host.querySelector("[data-code-html-preview-btn]") as HTMLElement | null;
		expect(previewBtn).not.toBeNull();
		await act(async () => {
			previewBtn?.click();
			await Promise.resolve();
			await new Promise(resolve => setTimeout(resolve, 10));
		});
		const iframe = host.querySelector("iframe");
		expect(iframe).not.toBeNull();
		expect(iframe?.getAttribute("sandbox")).toBe("");
	});

	const mountBlock = async (element: ReactElement) => {
		const host = document.createElement("div");
		document.body.append(host);
		root = createRoot(host);
		await act(async () => root?.render(<I18nProvider>{element}</I18nProvider>));
		return host;
	};

	it("keeps a tool body's framed head: only a reply's code takes Orca's code-block head", async () => {
		const host = await mountBlock(<CodeBlock code={"const a = 1;"} language="ts" showCopy />);
		expect(host.querySelector(".omp-code-header")).toBeNull();
		expect(host.querySelector(".omp-figure-header")).not.toBeNull();
	});

	it("starts the line numbers as close under a reply's head as the code, one row to each line", async () => {
		const host = await mountBlock(
			<CodeBlock chrome="reply" code={"one\ntwo"} language="ts" showLanguage showLineNumbers />,
		);
		const pre = host.querySelector("pre");
		const gutter = pre?.previousElementSibling;
		const vertical = (el: Element | null | undefined) =>
			(el?.getAttribute("class") ?? "")
				.split(/\s+/)
				.filter(name => /^(pt|pb|py)-/.test(name))
				.sort();
		expect(vertical(gutter)).toEqual(vertical(pre));
	});

	it("marks a bare block, and carries its surface token only when bare so fallback covers match it (#118, #119)", async () => {
		const host = document.createElement("div");
		document.body.append(host);
		root = createRoot(host);
		const draw = (bare: boolean, surface?: "canvas" | "sidebar" | "elevated") =>
			act(async () =>
				root?.render(
					<I18nProvider>
						<CodeBlock bare={bare} code="one" language="ts" surface={surface} />
					</I18nProvider>,
				),
			);
		await draw(false, "sidebar");
		expect(host.querySelector(".omp-code-block")?.hasAttribute("data-bare")).toBe(false);
		expect(host.querySelector(".omp-code-block")?.hasAttribute("data-surface")).toBe(false);
		await draw(true);
		expect(host.querySelector(".omp-code-block")?.hasAttribute("data-bare")).toBe(true);
		expect(host.querySelector(".omp-code-block")?.hasAttribute("data-surface")).toBe(false);
		await draw(true, "sidebar");
		expect(host.querySelector(".omp-code-block")?.getAttribute("data-surface")).toBe("sidebar");
	});
});
