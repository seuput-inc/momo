import { mock } from "bun:test";
import type { Compare } from "./verify";

function unused(): never {
	throw new Error("Unexpected renderer dependency in formatting pilot");
}

export async function verifyFormats(compare: Compare) {
	// Keep unused renderer dependencies out of the reference calls.
	mock.module("../../src/renderer/lib/ansi", () => ({ parseAnsi: unused }));
	mock.module("../../src/renderer/lib/i18n", () => ({ getCurrentLanguage: unused, translate: unused }));
	mock.module("../../src/renderer/lib/prompt-images", () => ({ BLOB_REF_PREFIX: "", imageBytes: unused }));
	try {
		const { formatSpanCompact, formatPlayTime } = await import("../../src/renderer/lib/format");
		const durations = [-1, 0, 1, 59, 60, 61, 3599, 3600, 3660, 86399, 86400, 90000, 172800, 604800, 1209600].flatMap(
			s => [-501, -500, -1, 0, 499.99, 500, 501, 999, 1000].map(offset => s * 1000 + offset),
		);
		for (let i = 0; i < 144; i++) durations.push(i * 3723456.75);
		compare("compact_span", durations, formatSpanCompact);

		compare("play_time", [...durations, 359999499, 359999500, Number.MAX_SAFE_INTEGER], formatPlayTime);
	} finally {
		mock.restore();
	}
}
