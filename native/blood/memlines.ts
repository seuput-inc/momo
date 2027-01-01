import { lastTidy } from "../../src/renderer/components/bots/memory-lines";
import type { BotMemoryRow } from "../../src/shared/bots";
import type { Compare } from "./verify";

export function verifyMemlines(compare: Compare) {
	const kinds: BotMemoryRow["by"]["kind"][] = ["owner", "chat", "tidy", "guard", "outside"];
	const histories = Array.from({ length: 5 }, (_, n) =>
		Array.from({ length: 5 ** n }, (_, seed) =>
			Array.from({ length: n }, (_, i) => kinds[Math.floor(seed / 5 ** i) % 5]),
		),
	).flat();
	compare("memory_tidy", histories, history => {
		const result = lastTidy(history.map((kind, at) => ({ by: { kind }, at, added: [], removed: [] })));
		return result && { row: result.row.at, later: result.later.map(row => row.at) };
	});
}
