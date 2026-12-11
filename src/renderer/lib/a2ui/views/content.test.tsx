import { act } from "react";
import { describe, expect, it } from "vitest";
import { mounted, sessionOf } from "./views-test-kit";

describe("A2UI content", () => {
	it("follows a bound icon name, including custom paths and unknown names", async () => {
		const session = sessionOf([{ id: "root", component: "Icon", name: { "@path": "/icon" } }], { icon: "favorite" });
		const model = session.surface("s")?.dataModel;
		await mounted(session, false, async document => {
			expect(document.querySelector("svg.lucide-heart")).not.toBeNull();
			const path = "M2 2h20v20z";
			await act(async () => model?.set("/icon", { svgPath: path }));
			expect(document.querySelector("svg[aria-hidden] path")?.getAttribute("d")).toBe(path);
			await act(async () => model?.set("/icon", "constructor"));
			expect(document.querySelector("svg")).toBeNull();
		});
	});

	it("uses the bound svgPath as path data only", async () => {
		const path = 'M0 0"></path><title>untrusted</title>';
		const session = sessionOf([{ id: "root", component: "Icon", name: { svgPath: { "@path": "/path" } } }], { path });
		await mounted(session, false, document => {
			expect(document.querySelector("svg path")?.getAttribute("d")).toBe(path);
			expect(document.querySelector("svg title")).toBeNull();
		});
	});

	it("sizes the zoom target and applies each catalog fit to the thumbnail", async () => {
		const cases = [
			["icon", "contain", "w-(--sc-icon-lg)", "aspect-square", "object-contain"],
			["avatar", "cover", "w-12", "rounded-full", "object-cover"],
			["smallFeature", "none", "w-32", "aspect-4/3", "object-none"],
			["mediumFeature", "scaleDown", "w-64", "aspect-4/3", "object-scale-down"],
			["largeFeature", "fill", "max-w-xl", "aspect-video", "object-fill"],
			["header", "cover", "w-full", "aspect-3/1", "object-cover"],
			[undefined, undefined, "w-64", "aspect-4/3", "object-fill"],
		] as const;
		const images = cases.map(([variant, fit], index) => ({
			id: `image${index}`,
			component: "Image",
			variant,
			fit,
			url: "data:image/png;base64,iVBORw0KGgo=",
			description: variant ?? "default",
		}));
		const session = sessionOf([
			{ id: "root", component: "Column", children: images.map(image => image.id) },
			...images,
		]);
		await mounted(session, false, document => {
			for (const [variant, , width, shape, fit] of cases) {
				const image = document.querySelector(`img[alt="${variant ?? "default"}"]`);
				expect(image?.classList.contains(shape)).toBe(true);
				expect(image?.classList.contains(fit)).toBe(true);
				expect(image?.closest("[data-zoomable-image]")?.classList.contains(width)).toBe(true);
			}
		});
	});
});
