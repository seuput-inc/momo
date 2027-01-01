import { endsWithFinalConsonant } from "../../src/renderer/lib/whats-new";
import type { Compare } from "./verify";

export function verifyNews(compare: Compare) {
	const versions = ["", "0.18.", "v1.0.0-rc.", "버전 ", "🚀"].flatMap(prefix =>
		["", ...Array.from({ length: 10 }, (_, i) => String(i)), "３", "육"].flatMap(digit =>
			["", " ", "\n", "\r\n", "+build"].map(suffix => prefix + digit + suffix),
		),
	);
	compare("news_final", versions, endsWithFinalConsonant);
}
