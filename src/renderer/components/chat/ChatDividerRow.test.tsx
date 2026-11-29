import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";
import { ChatDividerRow } from "./ChatDividerRow";

describe("ChatDividerRow", () => {
	it("renders a separator with flanking hairlines, label, optional icon, and tabular metadata", () => {
		const html = renderToStaticMarkup(
			<ChatDividerRow icon={<svg data-test-icon="" />} label="Branch summary" meta="92% smaller" tone="accent" />,
		);
		expect(html).toContain('role="separator"');
		expect(html).toContain('aria-label="Branch summary"');
		expect(html).toContain('data-divider-row="accent"');
		expect(html).toContain("data-test-icon");
		expect(html).toContain("Branch summary");
		expect(html).toContain("92% smaller");
		expect(html.match(/omp-divider-line/g)).toHaveLength(2);
	});
});
