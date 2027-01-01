import { hashSeed } from "../../src/renderer/lib/bot-face";
import type { Compare } from "./verify";

export function verifyAvatars(compare: Compare) {
	const seeds = [
		"",
		"a",
		"bot",
		"bot-1",
		"🐈",
		"한🚀",
		"\0",
		"é",
		"e\u0301",
		"🐈".repeat(128),
		...Array.from({ length: 256 }, (_, i) => "bot-" + i + "-" + String.fromCodePoint(0x1f300 + i)),
	];
	compare("avatar_seed", seeds, hashSeed);
}
