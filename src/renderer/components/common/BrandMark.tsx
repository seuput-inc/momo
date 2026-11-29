/**
 * The Momo Peach-Orb mark — the only in-app rendering of the logo (geometry and
 * warm coral-peach luminance in src/shared/brand-mark.ts, the same paths as the
 * app icon and tray). Sizes ≤ BRAND_MARK.smallMaxPx draw the small-grid Peach
 * Orb (widened curved cleft cutout); larger sizes draw the full flagship mark.
 *
 * Usage:
 * - `variant="color"` (default): warm coral-peach Peach Orb gradient with open
 *   transparent cleft; use on app surfaces (sidebar, empty states, onboarding).
 * - `variant="mono"`: single-colour silhouette in currentColor; use inside
 *   coloured or busy contexts where a gradient would compete.
 * - `variant="tile"`: the fixed app-icon tile (Peach Orb on obsidian `#0E1015`,
 *   same in light and dark); use where the mark stands in for the app itself.
 * Decorative by default; pass `title` when the mark is the only thing naming
 * the app (it then gets role="img" and that accessible name).
 */
import { useId } from "react";
import { BRAND_MARK, brandMarkFormForSize } from "../../../shared/brand-mark";
import { cx } from "../../lib/format";

export type BrandMarkVariant = "color" | "mono" | "tile";

export interface BrandMarkProps {
	/** Rendered size in px (square). */
	size?: number;
	variant?: BrandMarkVariant;
	/** Accessible name; omit when adjacent text already names the app. */
	title?: string;
	className?: string;
}

export function BrandMark({ size = 16, variant = "color", title, className }: BrandMarkProps) {
	// Gradient ids must be unique per instance; useId's output is not a valid bare URL fragment.
	const uid = useId().replace(/[^a-zA-Z0-9]/g, "");
	const mark = BRAND_MARK[brandMarkFormForSize(size)];
	const { orb, tile } = BRAND_MARK;
	const needsGradients = variant !== "mono";
	const bodyId = `mb${uid}`;
	const rimLeftId = `ml${uid}`;
	const rimRightId = `mr${uid}`;
	const tangId = `mt${uid}`;

	const glyph = needsGradients ? (
		<>
			<path d={mark.path} fill={`url(#${bodyId})`} />
			<path d={mark.path} fill={`url(#${rimLeftId})`} />
			<path d={mark.path} fill={`url(#${rimRightId})`} />
			<path d={mark.path} fill={`url(#${tangId})`} />
		</>
	) : (
		<path d={mark.path} fill="currentColor" />
	);
	const a11y = title ? { role: "img", "aria-label": title } : { "aria-hidden": true };

	return (
		<svg
			width={size}
			height={size}
			viewBox={BRAND_MARK.viewBox}
			fill="none"
			xmlns="http://www.w3.org/2000/svg"
			className={cx("shrink-0", className)}
			{...a11y}
		>
			{needsGradients && (
				<defs>
					<linearGradient
						id={bodyId}
						gradientUnits="userSpaceOnUse"
						x1={orb.bodyFrom[0]}
						y1={orb.bodyFrom[1]}
						x2={orb.bodyTo[0]}
						y2={orb.bodyTo[1]}
					>
						{orb.bodyStops.map(([offset, color]) => (
							<stop key={offset} offset={offset} stopColor={color} />
						))}
					</linearGradient>
					<radialGradient
						id={rimLeftId}
						gradientUnits="userSpaceOnUse"
						cx={orb.rimLeft.cx}
						cy={orb.rimLeft.cy}
						r={orb.rimLeft.r}
						fx={orb.rimLeft.fx}
						fy={orb.rimLeft.fy}
					>
						{orb.rimLeft.stops.map(([offset, color, opacity]) => (
							<stop key={offset} offset={offset} stopColor={color} stopOpacity={opacity} />
						))}
					</radialGradient>
					<radialGradient
						id={rimRightId}
						gradientUnits="userSpaceOnUse"
						cx={orb.rimRight.cx}
						cy={orb.rimRight.cy}
						r={orb.rimRight.r}
					>
						{orb.rimRight.stops.map(([offset, color, opacity]) => (
							<stop key={offset} offset={offset} stopColor={color} stopOpacity={opacity} />
						))}
					</radialGradient>
					<radialGradient
						id={tangId}
						gradientUnits="userSpaceOnUse"
						cx={orb.tangerine.cx}
						cy={orb.tangerine.cy}
						r={orb.tangerine.r}
					>
						{orb.tangerine.stops.map(([offset, color, opacity]) => (
							<stop key={offset} offset={offset} stopColor={color} stopOpacity={opacity} />
						))}
					</radialGradient>
				</defs>
			)}
			{variant === "tile" ? (
				<>
					<rect x={-256} y={-256} width={512} height={512} rx={tile.radius} fill={tile.background} />
					<g transform={`scale(${tile.glyphScale})`}>{glyph}</g>
				</>
			) : (
				glyph
			)}
		</svg>
	);
}
