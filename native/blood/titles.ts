import { NO_TEXT_PROMPT } from "../../resources/gui-bridge/session-list-contracts";
import {
	combinedTitle,
	sessionDisplayLabel,
	sessionDisplayTitle,
	sessionHasContent,
	sessionTitleParts,
	shownSessionName,
} from "../../src/renderer/lib/session-title";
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
	const messages = [
		...words,
		" \t",
		" \n(no messages)\u3000",
		"(No messages)",
		NO_TEXT_PROMPT,
		"Title:",
		"Title: work\nbody",
	];
	const stored = [null, ...words, " Title: ", "\uFEFF", "\u3000", "TITLE: Title: nested", "Title: one"];
	const sessions = stored.flatMap(title =>
		messages.flatMap(firstMessage => [0, 1, 2, 500].map(messageCount => ({ title, firstMessage, messageCount }))),
	);
	compare("title_content", sessions, sessionHasContent);
	const labels = messages.flatMap(firstMessage => {
		const fallback = sessionDisplayTitle({ title: null, firstMessage }, "Untitled");
		return stored.flatMap(title =>
			[undefined, ...words, "Title: one"].map(autoTitle => ({ title, autoTitle, firstMessage, fallback })),
		);
	});
	compare(
		"title_label",
		labels.map(({ title, autoTitle, fallback }) => ({ title: title ?? "", autoTitle, fallback })),
		(_, i) => sessionDisplayLabel(labels[i], "Untitled"),
	);
}
