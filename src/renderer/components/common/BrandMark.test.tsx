import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";
import { BRAND_MARK } from "../../../shared/brand-mark";
import { BrandMark } from "./BrandMark";

describe("BrandMark", () => {
	it("draws the small Peach Orb at sidebar size and the full mark at hero size", () => {
		const small = renderToStaticMarkup(<BrandMark size={18} />);
		expect(small).toContain(`d="${BRAND_MARK.small.path}"`);

		const full = renderToStaticMarkup(<BrandMark size={72} />);
		expect(full).toContain(`d="${BRAND_MARK.full.path}"`);
	});

	it("paints the Peach-Orb gradients in color mode and currentColor in mono mode", () => {
		const color = renderToStaticMarkup(<BrandMark size={18} />);
		expect(color).toContain(`stop-color="${BRAND_MARK.orb.bodyStops[0][1]}"`);
		expect(color).toContain(`stop-color="${BRAND_MARK.orb.bodyStops[3][1]}"`);

		const mono = renderToStaticMarkup(<BrandMark size={18} variant="mono" />);
		expect(mono).toContain('fill="currentColor"');
		expect(mono).not.toContain("<linearGradient");
		expect(mono).not.toContain("<radialGradient");
	});

	it("gives each mark its own gradients so two marks on a page never share one", () => {
		const html = renderToStaticMarkup(
			<>
				<BrandMark size={18} variant="tile" />
				<BrandMark size={72} variant="tile" />
			</>,
		);
		const ids = [...html.matchAll(/<(?:linear|radial)Gradient id="([^"]+)"/g)].map(match => match[1]);
		expect(ids).toHaveLength(8);
		expect(new Set(ids).size).toBe(8);
		for (const id of ids) expect(html).toContain(`fill="url(#${id})"`);
	});

	it("paints the tile with the Peach Orb on the obsidian squircle tile", () => {
		const html = renderToStaticMarkup(<BrandMark size={64} variant="tile" />);
		expect(html).toContain(`fill="${BRAND_MARK.tile.background}"`);
		expect(html).toContain(`stop-color="${BRAND_MARK.orb.bodyStops[0][1]}"`);
		expect(html).toContain(`stop-color="${BRAND_MARK.orb.bodyStops[2][1]}"`);
	});
});
