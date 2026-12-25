/**
 * Contract tests for markdown image rendering: inline data: URLs survive
 * sanitization and render as <img>, remote URLs never become a request, local
 * paths route to the fs:read-image IPC (SSR shows the path placeholder —
 * resolution is an effect), and hostile protocols stay stripped.
 */
import { readFileSync } from "node:fs";
import { renderToStaticMarkup } from "react-dom/server";
import { beforeAll, describe, expect, it } from "vitest";
import { I18nProvider } from "./i18n";
import { classifyImageSrc, MarkdownRenderer, preloadMarkdownPipeline } from "./markdown";

// renderToStaticMarkup never runs effects, so the lazy raw-HTML step must be loaded first.
beforeAll(() => preloadMarkdownPipeline());

function render(content: string): string {
	return renderToStaticMarkup(
		<I18nProvider>
			<MarkdownRenderer content={content} />
		</I18nProvider>,
	);
}

const TINY_PNG =
	"data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==";

describe("classifyImageSrc", () => {
	it("keeps inline data: and blob: URLs as direct loads", () => {
		expect(classifyImageSrc(TINY_PNG)).toEqual({ kind: "direct", src: TINY_PNG });
		expect(classifyImageSrc("blob:https://app/uuid")).toEqual({ kind: "direct", src: "blob:https://app/uuid" });
	});

	it("classifies http(s) and protocol-relative URLs as remote, never as a load", () => {
		expect(classifyImageSrc("https://example.com/x.png")).toEqual({
			kind: "remote",
			src: "https://example.com/x.png",
		});
		expect(classifyImageSrc("http://localhost:8080/x.png")).toEqual({
			kind: "remote",
			src: "http://localhost:8080/x.png",
		});
	});

	it("upgrades protocol-relative URLs to https", () => {
		expect(classifyImageSrc("//cdn.example.com/x.png")).toEqual({
			kind: "remote",
			src: "https://cdn.example.com/x.png",
		});
	});

	it("routes bare absolute, relative, and plain paths to the local read", () => {
		expect(classifyImageSrc("/Users/x/shot.png")).toEqual({ kind: "local", path: "/Users/x/shot.png" });
		expect(classifyImageSrc("./shots/x.png")).toEqual({ kind: "local", path: "./shots/x.png" });
		expect(classifyImageSrc("../out/x.png")).toEqual({ kind: "local", path: "../out/x.png" });
		expect(classifyImageSrc("x.png")).toEqual({ kind: "local", path: "x.png" });
	});

	it("strips file:// and decodes escapes for the local read", () => {
		expect(classifyImageSrc("file:///tmp/my%20shot.png")).toEqual({ kind: "local", path: "/tmp/my shot.png" });
	});

	it("reads file URIs on the session host and declines network file authorities", () => {
		expect(classifyImageSrc("file://localhost/c:/My%20Images/%ED%95%9C.png#L10-L20")).toEqual({
			kind: "local",
			path: "c:/My Images/한.png",
		});
		expect(classifyImageSrc("file://other-host/private.png")).toEqual({ kind: "none" });
		expect(classifyImageSrc("file:////other-host/private.png")).toEqual({ kind: "none" });
		expect(classifyImageSrc("%5C%5Cother-host%5Cprivate.png")).toEqual({ kind: "none" });
	});

	it("rejects empty src", () => {
		expect(classifyImageSrc(undefined)).toEqual({ kind: "none" });
		expect(classifyImageSrc("")).toEqual({ kind: "none" });
	});
});

describe("markdown images", () => {
	it("renders inline data: URLs — sanitize must not strip the src", () => {
		const html = render(`![pixel](${TINY_PNG})`);
		expect(html).toContain("<img");
		expect(html).toContain(encodeURI(TINY_PNG).replace(/&/g, "&amp;"));
		expect(html).toContain('alt="pixel"');
	});

	it("renders a remote URL as an opt-in link, never as a loadable image", () => {
		const html = render("![shot](https://example.com/shot.png)");
		// An <img> here is an outbound GET the user never asked for: it names this
		// machine (IP, timing) to whoever the model pointed at.
		expect(html).not.toContain("<img");
		expect(html).toContain("shot");
		expect(html).toContain('href="https://example.com/shot.png"');
	});

	it("renders local paths as a resolving placeholder carrying the path", () => {
		const html = render("![screen](./captures/screen.png)");
		expect(html).toContain("screen");
		expect(html).toContain("./captures/screen.png");
		expect(html).not.toContain('src="./captures/screen.png"');
	});

	it("strips javascript: URLs from raw HTML images", () => {
		const html = render('<img src="javascript:alert(1)" alt="x">');
		expect(html).not.toContain("javascript:");
	});

	it("keeps file: URLs for local resolution instead of dropping the src", () => {
		const html = render("![snap](file:///tmp/snap.png)");
		expect(html).toContain("/tmp/snap.png");
	});

	it("keeps a Windows drive path for the local read, with either slash", () => {
		expect(render("![shot](C:\\Users\\me\\shot.png)")).toContain("C:\\Users\\me\\shot.png");
		expect(render("![shot](<C:/Users/me/my shot.png>)")).toContain("C:/Users/me/my shot.png");
		expect(classifyImageSrc("C:%5CUsers%5Cme%5Cmy%20shot.png")).toEqual({
			kind: "local",
			path: "C:\\Users\\me\\my shot.png",
		});
	});

	it("keeps every separator of a Windows path, also before what Markdown escapes", () => {
		const shot = "C:\\Users\\me\\.momo\\_shots\\-1\\#2.png";
		for (const written of [
			`![shot](${shot})`,
			`![shot](<${shot}>)`,
			`![shot](${shot} "title")`,
			`![shot][a]\n\n[a]: ${shot}`,
		])
			expect(render(written), written).toContain(`>${shot}<`);
		expect(render("[report](C:\\Users\\me\\.momo\\report.pdf)")).toContain(
			'href="file:///C:/Users/me/.momo/report.pdf"',
		);
		// Separators written as escapes, and any other destination, are read as Markdown reads them.
		expect(render("![shot](C:\\\\Users\\\\.momo\\\\shot.png)")).toContain(">C:\\Users\\.momo\\shot.png<");
		expect(render("![shot](out/a\\_b.png)")).toContain(">out/a_b.png<");
	});
});

// #380: `**Title**⏎![shot](a.png)` put a large picture to the right of its title, since the thumbnail button is an
// inline box. A reply's picture beside text is a row of its own under that text.
describe("a picture written beside text", () => {
	const css = readFileSync(new URL("../styles/components.css", import.meta.url), "utf8");
	const rule = (selector: string): string => {
		const start = css.indexOf(`\n${selector} {`);
		expect(start, selector).toBeGreaterThanOrEqual(0);
		return css.slice(start, css.indexOf("}", start));
	};
	const ROW = ".markdown-body :is(.omp-md-image, :not(.omp-md-figure) > .omp-md-image-chip)";

	it("marks the thumbnail of a picture right under a title, and of one inside a list item, as a row", () => {
		for (const content of [
			`**2. 단가 변경 이력**\n![미리보기](${TINY_PNG})`,
			`- 항목 설명 ![미리보기](${TINY_PNG})`,
		]) {
			const html = render(content);
			expect(html).toMatch(/<button[^>]*class="[^"]*\bomp-md-image\b[^"]*"[^>]*data-zoomable-image/);
			expect(html).not.toContain("omp-md-figures");
		}
	});

	it("marks the chip that stands for a local picture while it is read, so the row does not jump", () => {
		const html = render("**제목**\n![미리보기](/tmp/shot.png)");
		expect(html).toMatch(/<span[^>]*class="omp-md-image-chip /);
	});

	it("leaves a remote picture's link chip in the line", () => {
		const html = render("**제목** ![shot](https://example.com/shot.png)");
		expect(html).not.toContain("omp-md-image");
	});

	it("leaves a paragraph of pictures only as its figure row", () => {
		const html = render(`![a](${TINY_PNG})\n![b](${TINY_PNG})`);
		expect(html).toContain('data-figure-row="2"');
		expect(html).not.toMatch(/class="[^"]*\bomp-md-image\b/);
	});

	it("lays the row out as a block at the left edge, no wider than the column", () => {
		const row = rule(ROW);
		expect(row).toMatch(/display:\s*block;/);
		expect(row).toMatch(/width:\s*fit-content;/);
		expect(row).toMatch(/max-width:\s*100%;/);
		expect(row).toMatch(/margin-block:\s*var\(--sc-space-2\);/);
		expect(rule(".markdown-body .omp-md-image > img")).toMatch(/display:\s*block;/);
	});

	it("hides the line break written after the row, which would add an empty line", () => {
		expect(rule(`${ROW} + br`)).toMatch(/display:\s*none;/);
	});
});
