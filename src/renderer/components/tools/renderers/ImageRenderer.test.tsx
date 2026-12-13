import { parseHTML } from "linkedom";
import { act, type ReactElement } from "react";
import type { Root } from "react-dom/client";
import { afterEach, describe, expect, it } from "vitest";
import { I18nProvider } from "../../../lib/i18n";

const { document, window, Event, HTMLElement, Element, Node } = parseHTML("<html><body></body></html>");
Object.assign(globalThis as Record<string, unknown>, {
	document,
	window,
	Event,
	HTMLElement,
	Element,
	Node,
	IS_REACT_ACT_ENVIRONMENT: true,
});

const { createRoot } = await import("react-dom/client");
const { ImageRenderer } = await import("./ImageRenderer");

let container: HTMLElement;
let root: Root;

async function mount(element: ReactElement): Promise<void> {
	container = document.createElement("div") as unknown as HTMLElement;
	document.body.appendChild(container as never);
	root = createRoot(container as unknown as Element);
	await act(async () => {
		root.render(<I18nProvider>{element}</I18nProvider>);
	});
}

afterEach(async () => {
	await act(async () => root?.unmount());
	container?.remove();
});

/** A `generate_image` result as stock builds it (tools/image-gen.ts `buildToolResult`). */
function generated(image: Record<string, unknown>) {
	return {
		content: [{ type: "text", text: "Provider: openai-codex\nGenerated 1 image(s)" }],
		details: {
			provider: "openai-codex",
			model: "gpt-image-2-codex",
			imageCount: 1,
			imagePaths: ["/tmp/omp-image-1.png"],
			images: [{ data: "iVBORw0KGgo=", mimeType: "image/png", ...image }],
		},
	};
}

describe("ImageRenderer", () => {
	it("names under the picture what made it and the size and quality the backend reported", async () => {
		await mount(
			<ImageRenderer args={{ subject: "a cat" }} result={generated({ size: "1024x1024", quality: "medium" })} />,
		);
		expect(container.textContent).toContain("openai-codex · gpt-image-2-codex · 1024x1024 · quality medium");
	});

	it("shows a pooled result with the provider, dimensions and inline image from the bridge", async () => {
		const result = {
			content: [
				{ type: "text", text: "Generated image" },
				{ type: "image", data: "iVBORw0KGgo=", mimeType: "image/png" },
			],
			details: {
				backend: { kind: "omp" },
				provider: "antigravity-cli",
				model: "gemini-4-neon",
				imagePaths: ["/work/new.png"],
				images: [{ size: "32x64", data: "iVBORw0KGgo=", mimeType: "image/png" }],
			},
		};
		await mount(<ImageRenderer args={{ subject: "a cat" }} result={result} />);
		expect(container.querySelectorAll("img")).toHaveLength(1);
		expect(container.querySelector("img")?.getAttribute("src")).toBe("data:image/png;base64,iVBORw0KGgo=");
		expect(container.textContent).toContain("antigravity-cli · gemini-4-neon · 32x64");
		expect(container.textContent).toContain("/work/new.png");
	});

	it("leaves out what the backend did not report", async () => {
		await mount(<ImageRenderer args={{ subject: "a cat" }} result={generated({})} />);
		expect(container.textContent).toContain("openai-codex · gpt-image-2-codex");
		expect(container.textContent).not.toContain("quality");
	});
});
