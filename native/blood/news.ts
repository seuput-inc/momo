import { endsWithFinalConsonant, whatsNewAction } from "../../src/renderer/lib/whats-new";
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
}
