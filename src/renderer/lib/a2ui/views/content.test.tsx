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

	it("centres height-limited feature images without stretching unless fill is explicit", async () => {
		const images = ["mediumFeature", "largeFeature", "header"].map(variant => ({
			id: variant,
			component: "Image",
			variant,
			url: "data:image/png;base64,iVBORw0KGgo=",
		}));
		const session = sessionOf([
			{ id: "root", component: "Column", children: images.map(image => image.id) },
			...images,
		]);
		await mounted(session, false, document => {
			const thumbs = document.querySelectorAll("[data-zoomable-image] img");
			expect(thumbs).toHaveLength(3);
			for (const image of thumbs) {
				expect(image.classList.contains("object-center")).toBe(true);
				expect(image.classList.contains("object-contain")).toBe(true);
				expect(image.classList.contains("object-fill")).toBe(false);
			}
		});
	});

	it("sizes the zoom target and applies each catalog fit to the thumbnail", async () => {
		const cases = [
			["icon", "contain", "w-(--sc-icon-lg)", "aspect-square", "object-contain"],
			["avatar", "cover", "w-12", "rounded-full", "object-cover"],
			["smallFeature", "none", "w-32", "aspect-4/3", "object-none"],
			["mediumFeature", "scaleDown", "w-full", "aspect-4/3", "object-scale-down"],
			["largeFeature", "fill", "w-full", "aspect-video", "object-fill"],
			["header", "cover", "w-full", "aspect-3/1", "object-cover"],
			[undefined, undefined, "w-full", "aspect-4/3", "object-contain"],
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
				const target = image?.closest("[data-zoomable-image]");
				expect(target?.classList.contains(width)).toBe(true);
				expect(target?.classList.contains("max-w-xl")).toBe(false);
			}
		});
	});
});
