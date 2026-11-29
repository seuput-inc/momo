/**
 * Geometry and palette of the Momo Peach-Orb mark: a sculpted twin-lobed
 * geometric peach orb with a curved asymmetric open cleft carved directly out
 * of its silhouette (single closed path, so the cleft is genuine transparent
 * negative space on every surface — dark tile, light page, and alpha-only
 * menu-bar template).
 *
 * Shapes sit on a 512-unit grid centred at the origin (`-256 -256 512 512`).
 * Two forms:
 * - `full` (> SMALL_MAX_PX): faithful to the flagship 1024px Peach Orb.
 * - `small` (≤ SMALL_MAX_PX): slightly fuller in the 512 frame with a
 *   noticeably wider curved cleft cutout so the peach silhouette and groove
 *   stay razor-sharp at 16×16 (macOS menu bar, Windows tray, favicon).
 *
 * resources/icon-source*.svg and resources/brand/*.svg are generated from this
 * module by `bun run gen:icons` (scripts/gen-icons.ts); brand-mark.test.ts
 * keeps the checked-in files in sync with it. The in-app mark is BrandMark.tsx.
 */

export type CubicSegment = readonly [cp1x: number, cp1y: number, cp2x: number, cp2y: number, x: number, y: number];

export interface PeachContour {
	/** Starting point of the closed contour (top notch junction). */
	readonly start: readonly [number, number];
	/** Closed sequence of cubic Bezier curves ending back at `start`. */
	readonly curves: readonly CubicSegment[];
}

export interface BrandMarkGeometry {
	/** Single closed path of the peach orb with its open carved cleft. */
	readonly path: string;
	/** Underlying cubic contour (used to sample the native Windows boot polygon). */
	readonly contour: PeachContour;
}

const fmt = (n: number) => String(Math.round(n * 100) / 100);

function contourToPath(contour: PeachContour): string {
	const [sx, sy] = contour.start;
	const parts = [`M${fmt(sx)} ${fmt(sy)}`];
	for (const [c1x, c1y, c2x, c2y, x, y] of contour.curves) {
		parts.push(`C${fmt(c1x)} ${fmt(c1y)} ${fmt(c2x)} ${fmt(c2y)} ${fmt(x)} ${fmt(y)}`);
	}
	parts.push("Z");
	return parts.join("");
}

/**
 * Sample a closed `PeachContour` into `[x, y]` polygon vertices (one point per
 * curve step) for rasterizers without native cubic paths (Windows GDI
 * `boot_paint.rs`).
 */
export function sampleContourPolygon(contour: PeachContour, stepsPerCurve = 4): [number, number][] {
	const points: [number, number][] = [];
	let [x0, y0] = contour.start;
	for (const [x1, y1, x2, y2, x3, y3] of contour.curves) {
		for (let i = 0; i < stepsPerCurve; i++) {
			const t = i / stepsPerCurve;
			const u = 1 - t;
			const x = u * u * u * x0 + 3 * u * u * t * x1 + 3 * u * t * t * x2 + t * t * t * x3;
			const y = u * u * u * y0 + 3 * u * u * t * y1 + 3 * u * t * t * y2 + t * t * t * y3;
			points.push([Math.round(x * 10) / 10, Math.round(y * 10) / 10]);
		}
		x0 = x3;
		y0 = y3;
	}
	return points;
}

const FULL_CONTOUR: PeachContour = {
	start: [6, -168],
	curves: [
		// Right lobe upper crest -> right flank
		[46, -208, 118, -212, 174, -162],
		[214, -126, 226, -74, 224, -22],
		// Right flank -> sculpted rounded peach base
		[221, 54, 174, 132, 102, 174],
		[64, 196, 28, 204, 0, 204],
		// Plump base -> left flank
		[-28, 204, -66, 196, -104, 174],
		[-176, 132, -224, 54, -224, -20],
		// Left flank -> left lobe crest (gently lower than right lobe crest)
		[-224, -96, -186, -160, -124, -186],
		[-90, -200, -48, -198, -10, -178],
		// Front left lobe continues smoothly across notch into inner cleft wall
		[42, -150, 96, -86, 101, -8],
		[104, 46, 86, 102, 52, 142],
		// Sharp crescent tip -> outer cleft wall sweeping back up to notch
		[98, 100, 118, 42, 116, -18],
		[113, -94, 68, -146, 6, -168],
	],
};

const SMALL_CONTOUR: PeachContour = {
	start: [16, -162],
	curves: [
		// Right lobe crest -> right flank (slightly fuller in the 16px frame)
		[58, -214, 134, -220, 190, -168],
		[228, -130, 240, -76, 238, -20],
		// Right flank -> rounded peach base
		[235, 60, 184, 142, 108, 184],
		[68, 206, 30, 214, 0, 214],
		// Base -> left flank
		[-30, 214, -70, 206, -110, 184],
		[-186, 142, -238, 60, -238, -18],
		// Left flank -> left lobe crest
		[-238, -100, -198, -170, -132, -196],
		[-96, -210, -54, -208, -16, -184],
		// Widened curved cleft cutout so 16px tray/favicon stays unmistakable
		[32, -156, 76, -92, 80, -12],
		[83, 44, 66, 102, 34, 142],
		[96, 104, 134, 42, 130, -26],
		[126, -102, 82, -148, 16, -162],
	],
};

function peachGeometry(contour: PeachContour): BrandMarkGeometry {
	return { path: contourToPath(contour), contour };
}

export const BRAND_MARK = {
	viewBox: "-256 -256 512 512",
	/** Flagship Peach Orb (> 48px), also shared with the boot shell and Windows native splash. */
	full: peachGeometry(FULL_CONTOUR),
	/** Small-size Peach Orb (≤ 48px) with a wider open cleft cutout for 16px legibility. */
	small: peachGeometry(SMALL_CONTOUR),
	/** Largest rendered size (px) that uses the `small` form. */
	smallMaxPx: 48,
	/**
	 * Warm coral-peach luminance palette matching the Momo Peach Orb:
	 * apricot-to-vermilion body gradient + soft top-left & upper-right rim glow + warm tangerine depth.
	 */
	orb: {
		/** Single-colour fallback (Windows native GDI boot shell, DMG drag arrow). */
		solid: "#F5654D",
		/** Body linear gradient line (userSpaceOnUse, top-left -> bottom-right). */
		bodyFrom: [-185, -187] as readonly [number, number],
		bodyTo: [145, 193] as readonly [number, number],
		bodyStops: [
			[0, "#FFC285"],
			[0.32, "#FF946E"],
			[0.68, "#F5654D"],
			[1, "#E24022"],
		] as readonly (readonly [number, string])[],
		/** Luminous cream-apricot highlight along the upper-left rim. */
		rimLeft: {
			cx: -160,
			cy: -167,
			r: 215,
			fx: -195,
			fy: -197,
			stops: [
				[0, "#FFF2C6", 0.78],
				[0.38, "#FFC488", 0.32],
				[1, "#FF946E", 0],
			] as readonly (readonly [number, string, number])[],
		},
		/** Soft apricot rim highlight over the right lobe crest. */
		rimRight: {
			cx: 95,
			cy: -197,
			r: 150,
			stops: [
				[0, "#FFD091", 0.55],
				[0.55, "#FF8C54", 0.18],
				[1, "#F5654D", 0],
			] as readonly (readonly [number, string, number])[],
		},
		/** Warm tangerine depth on the lower-right lobe. */
		tangerine: {
			cx: 170,
			cy: 63,
			r: 220,
			stops: [
				[0, "#FF6B24", 0.55],
				[1, "#E24022", 0],
			] as readonly (readonly [number, string, number])[],
		},
	},
	/**
	 * App-icon tile (dock, .icns/.ico, Windows tray, in-app tile): matte obsidian
	 * squircle (`#0E1015`) framing the warm Peach Orb.
	 */
	tile: {
		radius: 115,
		glyphScale: 0.76,
		background: "#0E1015",
	},
} as const;

export type BrandMarkForm = "full" | "small";

export function brandMarkFormForSize(px: number): BrandMarkForm {
	return px <= BRAND_MARK.smallMaxPx ? "small" : "full";
}
