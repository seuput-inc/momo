/**
 * docx-preview, imported lazily by DocxView so the renderer (and its JSZip)
 * loads only when a Word document opens. Renders into a shadow root with all
 * external URLs, links, event handlers, and embedding elements stripped.
 */
import { renderAsync } from "docx-preview";

const URL_ATTRIBUTES = "src srcset href xlink:href poster background action formaction data".split(" ");
const BLOCKED_ELEMENTS =
	"script, iframe, frame, frameset, object, embed, link, meta, base, form, audio, video, source, track";
const INLINE_URL = /^(?:data:|blob:)/i;
const CSS_URL = /url\(\s*(['"]?)(?!data:|blob:)[^)]*\)/gi;
const CSS_IMPORT = /@import[^;]*;?/gi;

/** Strips outside URLs, link targets (kept as tooltip), event handlers, embedding elements, and external CSS URLs. */
export function stripExternalResources(root: Element | DocumentFragment | ShadowRoot): void {
	for (const element of root.querySelectorAll(BLOCKED_ELEMENTS)) element.remove();
	for (const element of root.querySelectorAll("*")) {
		for (const name of URL_ATTRIBUTES) {
			const value = element.getAttribute(name);
			if (value === null) continue;
			if (element.localName === "a" && name === "href") {
				element.removeAttribute(name);
				if (value && !value.startsWith("#")) element.setAttribute("title", value);
			} else if (!INLINE_URL.test(value.trim())) element.removeAttribute(name);
		}
		for (const attribute of [...element.attributes]) {
			if (/^on/i.test(attribute.name)) element.removeAttribute(attribute.name);
		}
		const style = element.getAttribute("style");
		if (style?.includes("url(")) element.setAttribute("style", style.replace(CSS_URL, "none"));
		if (element.localName === "style" && element.textContent) {
			element.textContent = element.textContent.replace(CSS_IMPORT, "").replace(CSS_URL, "none");
		}
	}
}

/** `reflow`: text at its real size wrapping to the panel; `pages`: fixed-size pages split at page breaks. */
export type DocxLayout = "reflow" | "pages";

export async function renderDocx(
	data: Uint8Array,
	body: HTMLElement,
	styles: HTMLElement,
	layout: DocxLayout,
): Promise<void> {
	const reflow = layout === "reflow";
	await renderAsync(data, body, styles, {
		className: "docx",
		inWrapper: true,
		ignoreWidth: reflow,
		ignoreHeight: reflow,
		breakPages: !reflow,
		ignoreLastRenderedPageBreak: true,
		renderAltChunks: false,
		renderComments: false,
		renderChanges: false,
		useBase64URL: true,
	});
	stripExternalResources(styles);
	stripExternalResources(body);
}
