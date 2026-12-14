/**
 * One mark everywhere: every brand SVG in resources/ (app icon sources, tray
 * template source, tiles, lockups) is generated from brand-mark.ts by
 * `bun run gen:icons`; the checked-in files must match what it would write.
 */
import * as fs from "node:fs";
import * as path from "node:path";
import sharp from "sharp";
import { describe, expect, it } from "vitest";
import { BRAND_SVGS, brandHtml, FAVICON_HREF } from "../../scripts/brand-svgs";
import bootShellGeometry from "./boot-shell-geometry.json" with { type: "json" };
import { BRAND_MARK, brandMarkFormForSize, sampleContourPolygon } from "./brand-mark";

const RESOURCES = path.join(__dirname, "..", "..", "resources");

describe("brand mark sources", () => {
	it.each(Object.entries(BRAND_SVGS))("%s is up to date (run `bun run gen:icons`)", (file, expected) => {
		expect(fs.readFileSync(path.join(RESOURCES, file), "utf8")).toBe(expected);
	});

	it("every brand SVG in resources is generated", () => {
		const onDisk = [
			...fs.readdirSync(RESOURCES).filter(name => name.endsWith(".svg")),
			...fs
				.readdirSync(path.join(RESOURCES, "brand"))
				// README download buttons (download-*.svg) are hand-made, not brand marks.
				.filter(name => name.endsWith(".svg") && !name.startsWith("download-"))
				.map(name => `brand/${name}`),
		];
		expect(onDisk.sort()).toEqual(Object.keys(BRAND_SVGS).sort());
	});

	it.each([
		["index.html", "desktop"],
		["web.html", "web"],
	] as const)("the renderer page %s carries the generated favicon and first-paint shell", (page, variant) => {
		const html = fs.readFileSync(path.join(__dirname, "..", "renderer", page), "utf8");
		expect(html).toContain(`href="${FAVICON_HREF}"`);
		expect(brandHtml(html, variant)).toBe(html);
	});

	it("each form is a single closed Peach-Orb contour with an open carved cleft", () => {
		for (const form of [BRAND_MARK.full, BRAND_MARK.small]) {
			expect(form.path.match(/M/g)).toHaveLength(1);
			expect(form.path.endsWith("Z")).toBe(true);
			expect(form.contour.curves.length).toBeGreaterThanOrEqual(8);
			const last = form.contour.curves.at(-1);
			expect([last?.[4], last?.[5]]).toEqual([...form.contour.start]);
		}
		// Small form widens the cleft opening horizontally compared to full so 16px stays crisp.
		const fullCleftWidth = Math.abs(BRAND_MARK.full.contour.curves[10][4] - BRAND_MARK.full.contour.curves[8][4]);
		const smallCleftWidth = Math.abs(BRAND_MARK.small.contour.curves[10][4] - BRAND_MARK.small.contour.curves[8][4]);
		expect(smallCleftWidth).toBeGreaterThan(fullCleftWidth * 2);
	});

	it("keeps boot-shell-geometry.json mark polygon and solid colour in sync with BRAND_MARK.full", () => {
		expect(bootShellGeometry.mark.color).toBe(BRAND_MARK.orb.solid);
		expect(bootShellGeometry.mark.points).toEqual(sampleContourPolygon(BRAND_MARK.full.contour, 4));
	});

	it("uses the small Peach Orb up to 48px and the full mark above", () => {
		expect(brandMarkFormForSize(16)).toBe("small");
		expect(brandMarkFormForSize(48)).toBe("small");
		expect(brandMarkFormForSize(49)).toBe("full");
	});

	it("keeps mark-mono.svg transparent with pure black alpha-only silhouette", () => {
		const mono = BRAND_SVGS["brand/mark-mono.svg"];
		expect(mono).not.toContain("<rect");
		expect(mono).toContain('fill="#000000"');
	});

	it("generated raster assets exist", () => {
		for (const file of [
			"icon.png",
			"icon.icns",
			"icon.ico",
			"dmg-background.tiff",
			"brand/app-icon.png",
			"brand/default-window-icon.png",
			"brand/social-preview.png",
			"brand/tray.png",
			"brand/tray@2x.png",
			"brand/trayTemplate.png",
			"brand/trayTemplate@2x.png",
		]) {
			expect(fs.existsSync(path.join(RESOURCES, file)), file).toBe(true);
		}
	});

	it.each([
		["brand/trayTemplate.png", 16],
		["brand/trayTemplate@2x.png", 32],
	] as const)("%s has transparent corners and visible symbol alpha in the centre", async (file, expectedSize) => {
		const { data, info } = await sharp(path.join(RESOURCES, file))
			.ensureAlpha()
			.raw()
			.toBuffer({ resolveWithObject: true });
		expect([info.width, info.height]).toEqual([expectedSize, expectedSize]);
		const alphaAt = (x: number, y: number) => data[(y * info.width + x) * info.channels + 3];
		// All four corners must be transparent (no opaque square backdrop).
		expect(alphaAt(0, 0)).toBe(0);
		expect(alphaAt(info.width - 1, 0)).toBe(0);
		expect(alphaAt(0, info.height - 1)).toBe(0);
		expect(alphaAt(info.width - 1, info.height - 1)).toBe(0);
		// Left lobe body carries opaque black alpha.
		expect(alphaAt(Math.floor(info.width * 0.35), Math.floor(info.height * 0.5))).toBeGreaterThan(200);
	});

	it("the social preview is the 1280x640 GitHub asks for", () => {
		const png = fs.readFileSync(path.join(RESOURCES, "brand", "social-preview.png"));
		expect([png.readUInt32BE(16), png.readUInt32BE(20)]).toEqual([1280, 640]);
	});
});
