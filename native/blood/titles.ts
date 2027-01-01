import { combinedTitle, sessionTitleParts, shownSessionName } from "../../src/renderer/lib/session-title";
import type { Compare } from "./verify";

export function verifyTitles(compare: Compare) {
	const words = ["", "one", "한글", "🚀", "Title: inner", "first\nsecond", "(no messages)", "a · b"];
	const prefixes = ["", "Title:", "TITLE:\t", "tItLe: ", "title :", "Title：", "Title:\n", "prefix Title:"];
	const names = [
		...new Set(
			prefixes.flatMap(prefix =>
				words.flatMap(word =>
					["", " ", "\t\r\n", "\uFEFF\u3000", "\u00a0", "\u200b"].map(
						space => space + prefix + space + word + space,
					),
				),
			),
		),
	];
	compare("title_shown", names, shownSessionName);
	const pairs = names.flatMap(title =>
		[undefined, null, ...words, title, "TITLE: " + title, shownSessionName(title)].map(autoTitle => ({
			title,
			autoTitle,
		})),
	);
	compare("title_parts", pairs, ({ title, autoTitle }) => {
		const parts = sessionTitleParts(title, autoTitle);
		return { title: parts.title, auto: parts.auto ?? null };
	});
	const parts = names.flatMap(title => [undefined, ...words, " ", "\n"].map(auto => ({ title, auto })));
	compare("title_join", parts, combinedTitle);
}
