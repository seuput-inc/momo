import { chromeLayout, chromeViewer } from "../../src/renderer/lib/chrome-layout";
import type { Compare } from "./verify";

export function verifyReading(compare: Compare) {
	const windows = [];
	for (const platform of ["darwin", "win32", "other", "web"] as const) {
		for (const mode of [null, "phone", "tablet-portrait", "tablet-landscape"] as const) {
			for (const fullscreen of [false, true]) windows.push({ platform, mode, fullscreen });
		}
	}
	compare("chrome_layout", windows, ({ platform, mode, fullscreen }) => {
		const viewer = chromeViewer(platform, mode);
		return { viewer, ...chromeLayout(viewer, fullscreen) };
	});
}
