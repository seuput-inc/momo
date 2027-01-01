import { deepStrictEqual, strictEqual } from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { mkdirSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { screenshotBitmap } from "../../e2e/screenshot-bitmap";
import { isNodeFile } from "../../scripts/verify-no-node";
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
	const names = [
		"node",
		"Node.EXE",
		"nodejs",
		"nodeJS.exe",
		"node.dll",
		"nodejs.dll",
		"node.js",
		" node",
		"node\n",
		"node_modules",
		"Momo.exe",
		"libnode",
		"libnode.",
		"libnode..so",
		"libNode.１２.so",
		"libnode.1.2.3.dll.4.5",
		"libnode.so.123456789012345678901234567890",
	];
	const tokens = ["", "0", "01", "125", "so", "DLL", "dylib", "node", "exe", "-1", "2b", "５"];
	for (const first of tokens) {
		for (const second of tokens) {
			names.push(`libNode.${first}.${second}`);
			for (const third of tokens) names.push(`LIBNODE.${first}.${second}.${third}`);
		}
	}
	compare("preflight_node", names, isNodeFile);
}

// Exercise the actual CLI, including binary stdin, PNG decoding and exit codes.
export async function verifyReplay(output: string, suffix: string) {
	function replay(mode: string, pilot: string, file: string, pass: boolean) {
		const result = spawnSync(
			process.execPath,
			[join(import.meta.dir, "preflight.ts"), mode, join(output, "preflight_" + pilot + suffix), file],
			{ encoding: "utf8", timeout: 20000 },
		);
		if (result.error) throw result.error;
		strictEqual(result.status, pass ? 0 : 1, result.stderr);
		const row = JSON.parse(result.stdout);
		strictEqual(row.pass, pass);
		return row.report;
	}
	for (const name of ["wide", "narrow"]) {
		const png = join(import.meta.dir, "../../src/renderer/public/screenshots", name + ".png");
		const reference = frameReference(await screenshotBitmap(png));
		deepStrictEqual(replay("screen", "frame", png, reference.screen), reference);
	}
	const geometry = join(output, "geometry.json");
	const sample = {
		viewportHeight: 560,
		height: 200,
		top: 320,
		bottom: 520,
		barTop: 536,
		visibleProviders: 1,
		minimumFont: 12,
		cut: 0,
	};
	writeFileSync(geometry, JSON.stringify(sample));
	replay("usage", "usage", geometry, true);
	writeFileSync(geometry, JSON.stringify({ ...sample, cut: 1 }));
	strictEqual(replay("usage", "usage", geometry, false).uncut, false);
	const tree = join(output, "fixture.app");
	const resources = join(tree, "Contents", "Resources");
	mkdirSync(resources, { recursive: true });
	writeFileSync(join(resources, "node.js"), "");
	deepStrictEqual(replay("node", "node", tree, true), { scanned: 1, forbidden: [] });
	const forbidden = join(resources, "libnode.127.dylib");
	writeFileSync(forbidden, "");
	deepStrictEqual(replay("node", "node", tree, false), { scanned: 2, forbidden: [forbidden] });
}
