import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";

// Design loop R15 (#122):
// 1. Inline code chips inside prose (`.markdown-body :not(pre) > code`) added 2 px vertical padding on top of the
//    monospace em-box and hairline border (22 px tall inside a 20.15 px line step), visually crowding adjacent lines
//    and overlapping consecutive-line chips by 1.86 px.
// 2. On a 390 px phone (`html[data-shell="phone"]`), `--sc-radius-xl` grows to 16 px while `.omp-user-bubble` kept
//    4 px / 8 px padding, turning 1-line bubbles into tight pills and crowding corner glyphs against the 16 px arc.
const components = readFileSync(new URL("./components.css", import.meta.url), "utf8");
const mobile = readFileSync(new URL("./mobile.css", import.meta.url), "utf8");
const tokens = readFileSync(new URL("./tokens.css", import.meta.url), "utf8");
const messageBubble = readFileSync(new URL("../components/chat/MessageBubble.tsx", import.meta.url), "utf8");

const block = (css: string, selector: string): string => {
	const start = css.indexOf(`\n${selector} {`);
	expect(start, selector).toBeGreaterThanOrEqual(0);
	return css.slice(start, css.indexOf("}", start));
};

const tokenPx = (css: string, name: string): number => {
	const value = new RegExp(`${name}:\\s*([\\d.]+)px;`).exec(css)?.[1];
	expect(value, name).toBeDefined();
	return Number(value);
};

describe("inline code chip line-height rhythm", () => {
	it("keeps prose inline code chips flush with the line step without inflating line-height", () => {
		const inlineCode = block(components, ".markdown-body :not(pre) > code");
		expect(inlineCode).toMatch(/font-size:\s*var\(--sc-chat-code-size,\s*0\.85em\);/);
		expect(inlineCode).toMatch(/line-height:\s*1;/);
		expect(inlineCode).toMatch(/vertical-align:\s*baseline;/);
		expect(inlineCode).toMatch(/padding:\s*0 var\(--sc-space-1\);/);
		expect(inlineCode).toMatch(/box-decoration-break:\s*clone;/);
	});

	it("keeps fenced code blocks and path-link code resets intact", () => {
		const preCode = block(components, ".markdown-body pre code");
		expect(preCode).toMatch(/padding:\s*0;/);
		expect(preCode).toMatch(/border:\s*none;/);
		expect(preCode).toMatch(/line-height:\s*inherit;/);
		expect(preCode).toMatch(/vertical-align:\s*inherit;/);

		const pathCode = block(components, ".markdown-body a[data-path-link] > code");
		expect(pathCode).toMatch(/padding:\s*0;/);
		expect(pathCode).toMatch(/border:\s*0;/);
		expect(pathCode).toMatch(/line-height:\s*inherit;/);
		expect(pathCode).toMatch(/vertical-align:\s*inherit;/);
	});

	it("preserves the 12 px phone floor for inline code chips", () => {
		const phoneCode = block(
			mobile,
			'html[data-shell="phone"] :is(.markdown-body, .omp-streaming-tail) :is(:not(pre) > code, kbd)',
		);
		expect(phoneCode).toMatch(/font-size:\s*max\(12px,\s*0\.88em\);/);
	});
});

describe("mobile user message bubble proportions", () => {
	it("pairs the 12 px phone card radius with 6 px / 12 px padding and beats tight-density specificity", () => {
		const phoneVars = block(mobile, 'html[data-shell="phone"]');
		const phoneRadiusLg = tokenPx(phoneVars, "--sc-radius-lg");
		const phoneRadiusXl = tokenPx(phoneVars, "--sc-radius-xl");
		const desktopRadiusXl = tokenPx(tokens, "--sc-radius-xl");
		const padY = tokenPx(tokens, "--sc-space-1-5");
		const padX = tokenPx(tokens, "--sc-space-3");

		expect(phoneRadiusLg).toBe(12);
		expect(phoneRadiusLg).toBeLessThan(desktopRadiusXl);
		expect(phoneRadiusLg).toBeLessThan(phoneRadiusXl);
		// Horizontal padding matches the corner radius 1:1 (same proportion as desktop's 14 px / 14 px).
		expect(padX).toBe(phoneRadiusLg);
		// A 1-line bubble (13 px * 1.55 = 20.15 px text + 2 * 6 px pad + 2 px border = 34.15 px) stays > 2 * radius
		// so short prompts read as crisp rounded rectangles rather than pills.
		const singleLineBubbleHeight = 13 * 1.55 + 2 * padY + 2;
		expect(singleLineBubbleHeight).toBeGreaterThan(2 * phoneRadiusLg);

		const phoneBubble = block(
			mobile,
			'html[data-shell="phone"] .omp-user-bubble,\nhtml[data-shell="phone"] .omp-transcript-editorial .omp-user-bubble',
		);
		expect(phoneBubble).toMatch(/border-radius:\s*var\(--sc-radius-lg\);/);
		expect(phoneBubble).toMatch(/padding:\s*var\(--sc-space-1-5\) var\(--sc-space-3\);/);
	});

	it("keeps desktop and tablet user bubble tokens unchanged in MessageBubble", () => {
		expect(messageBubble).toContain(
			"omp-user-bubble relative min-w-0 rounded-(--sc-radius-xl) px-3.5 py-2.5 text-sc-lg text-(--sc-text)",
		);
	});
});
