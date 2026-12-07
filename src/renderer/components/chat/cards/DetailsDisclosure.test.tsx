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
	// `> summary + div` for the body container.
	it("puts the full-width body container right after the summary, with an overlaid aside slot only when given", () => {
		const plain = render().querySelector("[data-details-disclosure]");
		const [plainSummary, plainBody] = [...(plain?.children ?? [])];
		expect(plain?.children).toHaveLength(2);
		expect(plainSummary?.tagName).toBe("SUMMARY");
		expect(plainBody?.tagName).toBe("DIV");
		expect(plainBody?.hasAttribute("data-details-body")).toBe(true);
		expect(plainBody?.querySelector("pre")?.classList.contains("omp-details-pre--with-aside")).toBe(false);
		expect(plainBody?.querySelector("[data-details-aside]")).toBeNull();

		const withAside = render("Copy").querySelector("[data-details-disclosure]");
		const [summary, body] = [...(withAside?.children ?? [])];
		expect(withAside?.children).toHaveLength(2);
		expect(summary?.tagName).toBe("SUMMARY");
		expect(body?.tagName).toBe("DIV");
		expect(body?.querySelector("pre")?.textContent).toBe("raw text");
		expect(body?.querySelector("pre")?.classList.contains("omp-details-pre--with-aside")).toBe(true);
		expect(body?.querySelector("[data-details-aside] button")?.textContent).toBe("Copy");
	});
});
