import { parseHTML } from "linkedom";
import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";
import { I18nProvider } from "../../../lib/i18n";
import { WebSearchRenderer } from "./WebSearchRenderer";

function results(sources: unknown[]) {
	const html = renderToStaticMarkup(
		<I18nProvider>
			<WebSearchRenderer
				args={{ query: "async rows" }}
				result={{ content: [{ type: "text", text: "" }], details: { response: { provider: "exa", sources } } }}
			/>
		</I18nProvider>,
	);
	const { document } = parseHTML(`<html><body>${html}</body></html>`);
	return {
		rows: [...document.querySelectorAll("[data-web-results] > li")].map(li => li.textContent?.trim() ?? ""),
		text: document.body.textContent ?? "",
	};
}

describe("web search results (Orca's toolWebSearchResults: clean, then count)", () => {
	it("drops empty and duplicate hits before taking the first eight, so a real one after them is listed", () => {
		const empty = Array.from({ length: 8 }, () => ({ title: " ", url: "  " }));
		const { rows, text } = results([
			...empty,
			{},
			{ title: "Real", url: "https://example.com/a" },
			{ title: "Real again", url: " https://example.com/a " },
		]);
		expect(rows).toHaveLength(1);
		expect(rows[0]).toContain("Real");
		expect(text).not.toMatch(/more results/);
	});

	it("keeps a hit that has only an address, only a title or only a snippet", () => {
		const { rows } = results([
			{ url: "https://example.org/only-url" },
			{ title: "Only a title" },
			{ snippet: "Only a snippet" },
		]);
		expect(rows).toHaveLength(3);
		expect(rows[0]).toContain("https://example.org/only-url");
		expect(rows[1]).toContain("Only a title");
		expect(rows[2]).toContain("Only a snippet");
	});
});
