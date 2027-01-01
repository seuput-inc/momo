import { mock } from "bun:test";
import type { TodoPhase, TodoTask } from "../../src/shared/rpc-types";
import type { Compare } from "./verify";

function unused(): never {
	throw new Error("Unexpected renderer dependency in formatting pilot");
}

export async function verifyFormats(compare: Compare) {
	// Keep unused renderer dependencies out of the reference calls.
	mock.module("../../src/renderer/lib/ansi", () => ({ parseAnsi: unused }));
	// Compare translation requests before locale-specific rendering.
	const translate = (key: string, args: Record<string, number | string> = {}) =>
		[key, ...Object.entries(args).map(([name, value]) => `${name}=${value}`)].join(" ");
	mock.module("../../src/renderer/lib/i18n", () => ({ getCurrentLanguage: () => "en", translate }));
	mock.module("../../src/renderer/lib/prompt-images", () => ({ BLOB_REF_PREFIX: "", imageBytes: unused }));
	mock.module("../../src/renderer/lib/messages", () => ({ messageText: unused }));
	try {
		const {
			formatSpan,
			formatElapsed,
			formatDuration,
			durationBetween,
			formatAgo,
			formatSpanCompact,
			headLines,
			basename,
			dirname,
			formatPlayTime,
			formatBytes,
			formatPercent,
			formatCost,
			formatPricePerMillion,
			formatTokens,
			oneLine,
			escapeHtml,
			escapeRegExp,
			shortenPath,
		} = await import("../../src/renderer/lib/format");
		const characters = [
			...Array.from({ length: 128 }, (_, i) => String.fromCharCode(i)),
			..."\u0085\u00a0\u1680\u180e\u2000\u2003\u200a\u200b\u2028\u2029\u202f\u205f\u3000\ufeff",
		];
		compare(
			"one_line",
			characters.flatMap(c => [c, c + c, c + "한글" + c + "🍑" + c, " /" + c + "\t" + c + "a\n", "a" + c + c + "b"]),
			oneLine,
		);

		const literals = ["", ...characters, "🍑", "한글", "e\u0301", "&amp;", '<a href="x">', "[a-z]+", "\\", "$&"];
		const escapes = literals.flatMap(c => [c, c + c, "a" + c + "🍑" + c, "<&" + c + '>"', "^" + c + "$"]);
		compare("html_escape", escapes, escapeHtml);
		compare("regex_escape", escapes, escapeRegExp);

		const numbers = [
			0, 0.000001, 0.00005, 0.0001, 0.001, 0.005, 0.01, 0.015, 0.05, 0.075, 0.1, 0.125, 0.25, 0.5, 0.95, 0.99995, 1,
			1.005, 1.15, 1.25, 2.675, 9.995, 99.995, 100, 999.99, 1000, 123456.789,
		];
		const values = [
			...new Set(
				numbers
					.flatMap(n => [n, n - Number.EPSILON * Math.max(1, n), n + Number.EPSILON * Math.max(1, n)])
					.flatMap(n => [n, -n]),
			),
		];
		const precision = [0, 1, 2, 3, 4];
		const fixed = precision.flatMap(digits => values.map(value => ({ value, digits })));
		compare("decimal_fixed", fixed, ({ value, digits }) => value.toFixed(digits));
		const optional = [...fixed, ...precision.map(digits => ({ digits, value: null }))];
		compare("decimal_percent", optional, ({ value, digits }) => formatPercent(value, digits));
		compare("decimal_cost", optional, ({ value, digits }) => formatCost(value, digits));
		compare("decimal_price", values, formatPricePerMillion);
		const tokenCounts = [
			null,
			...values,
			...[1000, 1000000].flatMap(unit =>
				[1, 1.05, 1.15, 1.25, 2, 12.3, 850, 999.95].flatMap(n =>
					[-1, 0, 1].map(offset => Math.round(n * unit) + offset),
				),
			),
		];
		compare(
			"decimal_tokens",
			tokenCounts.flatMap(value => [false, true].map(trimZero => ({ value, trimZero }))),
			({ value, trimZero }) => formatTokens(value, { trimZero }),
		);

		const sizes = new Set([0, 1, 998, 999, 1000, 1001, Number.MAX_SAFE_INTEGER]);
		for (const unit of [1024, 1024 ** 2, 1024 ** 3]) {
			for (const multiplier of [1, 1.05, 1.15, 1.25, 1.75, 2, 999.9, 999.95, 1000, 1024]) {
				const boundary = Math.floor(unit * multiplier);
				for (let offset = -4; offset <= 4; offset++) sizes.add(boundary + offset);
			}
		}
		compare("byte_size", [...sizes], formatBytes);

		const durations = [-1, 0, 1, 59, 60, 61, 3599, 3600, 3660, 86399, 86400, 90000, 172800, 604800, 1209600].flatMap(
			s => [-501, -500, -1, 0, 499.99, 500, 501, 999, 1000].map(offset => s * 1000 + offset),
		);
		for (let i = 0; i < 144; i++) durations.push(i * 3723456.75);
		compare("compact_span", durations, formatSpanCompact);
		compare("time_span", durations, formatSpan);
		compare("time_elapsed", durations, formatElapsed);
		const rounding = Array.from({ length: 590 }, (_, i) => 1050 + 100 * i).flatMap(ms => [
			ms - 0.001,
			ms,
			ms + 0.001,
		]);
		const intervals = [...durations, ...rounding, -1.5, -0.5, 0.5, 999.5, 119499.99, 119500, Number.MAX_SAFE_INTEGER];
		compare("time_duration", intervals, formatDuration);
		const timestamps = [-1000, 0, 1, 1700000000000];
		const { resetText } = await import("../../src/renderer/components/usage/usage-display");
		const resetCases = timestamps.flatMap(now =>
			[null, 0, ...durations.map(delta => now + delta)].map(at => ({ now, at })),
		);
		compare("display_reset", resetCases, ({ now, at }) => resetText(at ?? undefined, now, translate));
		const pairs = timestamps.flatMap(end =>
			[null, ...durations, 1150, 119500].map(delta => ({ start: delta === null ? null : end - delta, end })),
		);
		compare("time_between", pairs, ({ start, end }) => durationBetween(start, end));

		const moments = timestamps.flatMap(now =>
			[null, ...durations, 604799999, 604800000, 604800001].map(age => ({
				now,
				then: age === null ? null : now - age,
			})),
		);
		compare("time_ago", moments, ({ then, now }) => {
			const result = formatAgo(then, now);
			// A localized calendar date is the caller's responsibility.
			return result === "" || result.startsWith("time.") ? result : null;
		});

		compare("play_time", [...durations, 359999499, 359999500, Number.MAX_SAFE_INTEGER], formatPlayTime);

		const roots = ["", "/", "\\", "C:", "C:\\", "\\\\host\\share\\", "//server/", "../", "./", "🧭/자원\\"];
		const paths = new Set<string | null>([null]);
		for (const root of roots) {
			for (const segment of ["", "a/", "b\\", "c//", "하위/\\", "..\\./"]) {
				for (const name of ["", "README.md", ".hidden", "💬", " 문 서 ", "e\u0301.txt"])
					paths.add(root + segment + name);
			}
		}
		compare("path_parts", [...paths], path => ({ base: basename(path), dir: dirname(path) }));

		// Both truncation helpers can split a surrogate pair.
		const units = (value: string) => Array.from({ length: value.length }, (_, i) => value.charCodeAt(i));
		const displayPaths = [
			"",
			"/Users/ada",
			"/home/사람",
			"/home//",
			"/Users/",
			"/users/a",
			"C:\\Users\\A",
			"/home/🍑/p",
		].flatMap(prefix =>
			["", "/", "/a", "/🍑", "/한글/"].flatMap(part =>
				[0, 1, 25, 26, 27, 28, 52, 53, 54, 55, 56, 57, 80].flatMap(n => [
					prefix + part + "x".repeat(n),
					prefix + part + "🍑".repeat(n),
				]),
			),
		);
		compare("short_path", displayPaths, path => units(shortenPath(path)));

		const previews = ["", "\n", "\r\n", "a\n\nb\n", "한글\n🧭\r\n", "\0a", "x\u2028y", "🧭"].flatMap(prefix =>
			["", "\n\n", "\n끝", "xyz\r"].flatMap(suffix =>
				[-4, -1.5, -0.5, 0, 1, 1.9, 2, 3, 100].map(max => ({ text: prefix + suffix, max })),
			),
		);
		for (const tail of ["", "x", "xx", "🚀\n끝\n", "\n\nz"])
			previews.push({ text: "a".repeat(19999) + tail, max: 2 });
		compare("head_lines", previews, ({ text, max }) => {
			const { head, omitted } = headLines(text, max);
			return { head: units(head), omitted };
		});

		const { formatTodoMarkdown } = await import("../../src/renderer/lib/transcript-format");
		const statuses: TodoTask["status"][] = ["pending", "in_progress", "completed", "abandoned", "blocked"];
		const labels = ["", "  ", "구현 🧭", "a\nb", "~~x~~", "[ ] task", "끝\u00a0", "\tbold **x**\uFEFF"];
		const lists: TodoPhase[][] = [[], [{ name: "", tasks: [] }]];
		for (const [i, status] of statuses.entries()) {
			for (const [j, content] of labels.entries()) {
				for (let n = 0; n <= 5; n++) {
					const prefix = Array.from({ length: n }, (_, k) => ({
						status: statuses[(i + k) % statuses.length],
						content: labels[(j + k) % labels.length],
					}));
					const phase = { name: labels[(j + 1) % labels.length], tasks: [{ content, status }] };
					lists.push(n === 0 ? [phase] : [{ name: "first", tasks: prefix }, { name: "empty", tasks: [] }, phase]);
				}
			}
		}
		compare("todo_markdown", lists, formatTodoMarkdown);
	} finally {
		mock.restore();
	}
}
