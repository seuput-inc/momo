import {
	changelogReleases,
	changelogSection,
	ENGLISH_MARKER,
	endsWithFinalConsonant,
	whatsNewAction,
} from "../../src/renderer/lib/whats-new";
import type { Compare } from "./verify";

export function verifyNews(compare: Compare) {
	const versions = ["", "0.18.", "v1.0.0-rc.", "버전 ", "🚀"].flatMap(prefix =>
		["", ...Array.from({ length: 10 }, (_, i) => String(i)), "３", "육"].flatMap(digit =>
			["", " ", "\n", "\r\n", "+build"].map(suffix => prefix + digit + suffix),
		),
	);
	compare("news_final", versions, endsWithFinalConsonant);

	const currentVersions = ["", "0", "0.18.76", "0.18.76 ", "0.18.76-rc", "0.18.75", "🚀"];
	const preferences: unknown[] = [...currentVersions, undefined, null, 0, false, ["0.18.76"], { version: "0.18.76" }];
	const actions = preferences.flatMap(seen =>
		currentVersions.flatMap(current => [true, false].map(hasNotes => ({ seen, current, hasNotes }))),
	);
	compare(
		"news_action",
		actions.map(({ seen, ...rest }) => ({ ...rest, seen: typeof seen === "string" ? seen : null })),
		({ current, hasNotes }, i) => whatsNewAction(actions[i].seen, current, hasNotes),
	);

	const languages = ["ko", "en", "en-US"];
	const options = languages.flatMap(lang => [true, false].map(fallback => ({ lang, fallback })));
	const bodies = ["\n", "\r\n"].flatMap(eol =>
		["", "  ", "변경 사항", "첫째\n둘째", "- 🚀"].flatMap(ko =>
			[ENGLISH_MARKER, "\ufeff " + ENGLISH_MARKER + "　", "inline " + ENGLISH_MARKER, "<!-- EN -->", ""].flatMap(
				marker =>
					["", "\t", "Update", "First\n\nNext", ENGLISH_MARKER + "\nSecond"].map(en => [ko, marker, en].join(eol)),
			),
		),
	);
	// Exercise the private picker through a single synthetic section.
	compare(
		"news_body",
		bodies.flatMap(body => options.map(o => ({ body, ...o }))),
		({ body, lang, fallback }) => changelogSection("## [v]\n" + body, "v", lang, fallback) ?? "",
	);

	const documents = [
		"",
		"## [1]",
		"# Changelog\n\n## Unreleased\nnext",
		...["\n", "\r\n"].flatMap(eol =>
			["", "## [10]\nTen", "# Log\n\n## Unreleased\nDraft"].flatMap(intro =>
				["", "첫줄\n### Details\n둘째", "수정\n<!-- en -->\nFixed", "<!-- en -->\nOnly"].flatMap(body =>
					["", "## [2]\nTwo", "## Unreleased\nDraft", "## [1]\nRepeat", " ## [2]\nIndented", "## [3]"].map(last =>
						[intro, "## [1] - date", body, last].join("\n").trim().replaceAll("\n", eol),
					),
				),
			),
		),
	];
	const sections = documents.flatMap(markdown =>
		["1", "2", "10", "3", "missing"].flatMap(version => options.map(o => ({ markdown, version, ...o }))),
	);
	compare("news_section", sections, ({ markdown, version, lang, fallback }) =>
		changelogSection(markdown, version, lang, fallback),
	);

	const releases = documents.flatMap(markdown => languages.map(lang => ({ markdown, lang })));
	compare("news_releases", releases, ({ markdown, lang }) => changelogReleases(markdown, lang));
}
