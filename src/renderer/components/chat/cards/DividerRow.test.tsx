import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";
import { DividerRow } from "./DividerRow";

describe("DividerRow", () => {
	it("is a named separator: a hairline each side of the label and its optional glyph", () => {
		const html = renderToStaticMarkup(<DividerRow icon={<svg data-test-icon="" />} label="Branch summary" />);
		expect(html).toContain('role="separator"');
		expect(html).toContain('aria-label="Branch summary"');
		expect(html).toContain("data-test-icon");
		expect(html).toContain("Branch summary");
		expect(html.match(/h-px flex-1/g)).toHaveLength(2);
	});

	it("shows its children in place of the label, which still names it", () => {
		const html = renderToStaticMarkup(
			<DividerRow label="Forked from Parser">
				<button type="button">Parser</button>
			</DividerRow>,
		);
		expect(html).toContain('aria-label="Forked from Parser"');
		expect(html).toContain("<button");
	});
});
