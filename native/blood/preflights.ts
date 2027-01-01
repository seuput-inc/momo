import type { Compare } from "./verify";

// The Playwright specs register tests on import. Mirror only the predicates in
// first-launch-window.e2e.ts (pixelStats and its assertions) and preview.e2e.ts.
export function frameReference(bitmap: number[] | Uint8Array) {
	const colors = new Set<number>();
	let sum = 0,
		squares = 0,
		black = 0,
		samples = 0;
	for (let i = 0; i + 3 < bitmap.length; i += 12) {
		const b = bitmap[i],
			g = bitmap[i + 1],
			r = bitmap[i + 2];
		const luma = 0.2126 * r + 0.7152 * g + 0.0722 * b;
		sum += luma;
		squares += luma * luma;
		samples++;
		if (luma < 12) black++;
		colors.add(((r >> 4) << 8) | ((g >> 4) << 4) | (b >> 4));
	}
	const mean = samples ? sum / samples : 0;
	const deviation = samples ? Math.sqrt(Math.max(0, squares / samples - mean * mean)) : 0;
	const preview = bitmap.some(
		(alpha: number, i: number) =>
			i % 4 === 3 && alpha > 0 && Math.min(bitmap[i - 3], bitmap[i - 2], bitmap[i - 1]) < 200,
	);
	return {
		colors: colors.size,
		black,
		samples,
		stddevMilli: Math.round(deviation * 1000),
		screen: colors.size > 8 && black / samples < 0.5 && deviation > 4,
		renderer: colors.size > 8,
		preview,
	};
}

export function verifyPreflights(compare: Compare) {
	const grays = Array.from({ length: 256 }, (_, v) => [v, v, v, 255]);
	const frames = [
		[],
		...grays,
		...[0, 1, 199, 200, 255].flatMap(alpha =>
			grays.slice(0, alpha + 1).map(pixel => [255, 255, 255, 255, ...pixel.slice(0, 3), alpha]),
		),
	];
	for (const count of [7, 8, 9, 10, 16]) {
		for (const dark of [0, count - 1, count, count + 1]) {
			for (const step of [1, 8, 16]) {
				frames.push(
					Array.from({ length: (count + dark) * 3 }, (_, i) => {
						const value = i < dark * 3 ? 0 : Math.floor(i / 3 - dark) * step + 15;
						return [value, value, value, 255];
					}).flat(),
				);
			}
		}
	}
	// Nine color bins can still have very little luma variation.
	for (const green of [90, 100, 110, 120, 130]) {
		frames.push(
			Array.from({ length: 27 }, (_, i) => [16 * Math.floor(i / 3), green - Math.floor(i / 3) * 2, 100, 255]).flat(),
		);
	}
	compare("preflight_frame", frames, frameReference);
	// The geometry attachment contains the five values asserted before attachment.
	// The later scrollHeight assertion requires a live scroller.
	const layouts = [560, 860].flatMap(viewportHeight =>
		[-0.5, 0, 10].flatMap(top =>
			[-0.5, 0, 0.5].flatMap(overlap =>
				[0, 1, 2].flatMap(visibleProviders =>
					[11.99, 12, 14].flatMap(minimumFont =>
						[0, 1, 4].map(cut => {
							const barTop = viewportHeight - 24;
							const bottom = barTop + overlap;
							return {
								viewportHeight,
								top,
								bottom,
								height: bottom - top,
								barTop,
								visibleProviders,
								minimumFont,
								cut,
							};
						}),
					),
				),
			),
		),
	);
	compare("preflight_usage", layouts, g => ({
		onScreen: g.top >= 0,
		aboveBar: g.bottom <= g.barTop,
		oneVisible: g.visibleProviders === 1,
		readable: g.minimumFont >= 12,
		uncut: g.cut === 0,
	}));
}
