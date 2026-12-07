import { parseHTML } from "linkedom";
import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";
import { DetailsDisclosure } from "./DetailsDisclosure";

function render(aside?: string) {
	const html = renderToStaticMarkup(
		<DetailsDisclosure
			aside={aside ? <button type="button">{aside}</button> : undefined}
			className="mt-2"
			summary="Details"
		>
			raw text
		</DetailsDisclosure>,
	);
	return parseHTML(`<html><body>${html}</body></html>`).document;
}

describe("DetailsDisclosure", () => {
	it("is a closed native disclosure whose summary names it", () => {
		const details = render().querySelector("details[data-details-disclosure]");
		expect(details?.hasAttribute("open")).toBe(false);
		expect(details?.classList.contains("mt-2")).toBe(true);
		expect(details?.querySelector("summary")?.textContent).toContain("Details");
	});

	// mobile.css spaces the toggle's 44 px reach by this shape: `[data-details-disclosure] > summary`, then
	// `> summary + div` for the body row.
	it("puts the body row right after the summary, with the raw text and the trailing control in it", () => {
		const details = render("Copy").querySelector("[data-details-disclosure]");
		const [summary, body] = [...(details?.children ?? [])];
		expect(details?.children).toHaveLength(2);
		expect(summary?.tagName).toBe("SUMMARY");
		expect(body?.tagName).toBe("DIV");
		expect(body?.querySelector("pre")?.textContent).toBe("raw text");
		expect(body?.querySelector("button")?.textContent).toBe("Copy");
	});
});
