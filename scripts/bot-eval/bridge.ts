import { createHash } from "node:crypto";
import type { BotContext } from "../../resources/gui-bridge/modes/bots-contracts";
import { botNote, botSection } from "../../resources/gui-bridge/modes/bots-core";
import {
	codeRuleSelect,
	freshCandidates,
	type RecallCandidate,
	shouldRecall,
} from "../../resources/gui-bridge/modes/memory-recall-core";
import { appendIfMissing } from "../../resources/gui-bridge/prompt-sections";

// Synthetic candidates only. A same-session match is a harder negative than a topic mismatch.
const corpus = [
	["cache", "캐시 무효화 invalidation strategy"],
	["session", "세션 복구 session recovery"],
	["release", "Windows release signing"],
	["collision", "Windows cache cleanup"],
	["pipeline", "빌드 배포 업데이트"],
	["retry", "서버 재시도 로그"],
	["current", "캐시 무효화 invalidation strategy 세션 복구 session recovery Windows release signing"],
];

const prompts = [
	{ prompt: "세션 복구 방법", want: ["session"] },
	{ prompt: "Windows release signing", want: ["release"] },
	{ prompt: "캐시 무효화 strategy", want: ["cache"] },
	{ prompt: "session recovery and cache invalidation", want: ["session", "cache"] },
	{ prompt: "recovering sessions", want: ["session"] },
	{ prompt: "invalidating caches", want: ["cache"] },
	{ prompt: "building and deploying", want: ["pipeline"] },
	{ prompt: "deployed updates", want: ["pipeline"] },
	{ prompt: "updating builds", want: ["pipeline"] },
	{ prompt: "retrying servers", want: ["retry"] },
	{ prompt: "캐시미어 무효화", want: [] },
	{ prompt: "cachet invalidation", want: [] },
	{ prompt: "서버 로그인", want: [] },
	{ prompt: "Windows updates", want: [] },
	{ prompt: "오늘 날씨", want: [] },
	{ prompt: "/session recovery", want: [] },
	{ prompt: "release signing", subagent: true, want: [] },
];

function memory(extended: boolean) {
	let relevant = 0;
	let retrieved = 0;
	let correct = 0;
	let rejected = 0;
	let negatives = 0;
	for (let offset = 0; offset < (extended ? corpus.length : 1); offset++) {
		const candidates: RecallCandidate[] = [...corpus.slice(offset), ...corpus.slice(0, offset)].map(
			([sessionId, text], order) => ({ sessionId, text, order, kind: "conclusion", title: "" }),
		);
		for (const { prompt, subagent, want } of prompts) {
			const selected = shouldRecall(prompt, subagent ? "sub" : "main")
				? codeRuleSelect(prompt, freshCandidates(candidates, "current", []))
				: [];
			const hits = want.filter(id => selected.some(item => item.sessionId === id)).length;
			relevant += want.length;
			retrieved += selected.length;
			correct += hits;
			if (!want.length) {
				negatives++;
				if (!selected.length) rejected++;
			}
		}
	}
	return {
		memoryPrecision: [correct, retrieved],
		memoryRecall: [correct, relevant],
		contaminationBlocked: [rejected, negatives],
	};
}

function prefixStability(extended: boolean) {
	let stable = 0;
	let total = 0;
	for (const firstRun of [false, true]) {
		const context: BotContext = {
			bot: { id: "eval", name: "Momo", folder: "/eval", paused: false, firstRun },
			items: [],
			needsYou: [],
			live: [],
		};
		const prefix = (ctx: BotContext, soul: string, base: readonly string[]) =>
			appendIfMissing(base, botSection(ctx.bot, soul));
		const digest = (parts: readonly string[]) => createHash("sha256").update(JSON.stringify(parts)).digest("hex");
		const soul = "Check releases · 릴리즈 검증";
		const base = ["Momo"];
		const initial = prefix(context, soul, base);
		const hash = digest(initial);
		const note = botNote(context, [], "Check", "initial");
		for (const title of extended ? corpus.map(row => row[1]) : ["검토", "Review"]) {
			const next = { ...context, items: [{ number: 1, title, status: "working" }] };
			const memory = `Memory: ${title}`;
			const dynamic = botNote(next, [], title, memory);
			const rebuilt = prefix(next, soul, base);
			const restored = prefix(next, soul, initial);
			total++;
			if (
				note &&
				dynamic &&
				dynamic.content !== note.content &&
				dynamic.content.includes(`\n${memory}\n`) &&
				hash === digest(rebuilt) &&
				hash === digest(restored) &&
				hash !== digest(prefix(next, title, base))
			)
				stable++;
		}
	}
	return [stable, total];
}

export function bridgeScores(extended = false) {
	return { ...memory(extended), prefixStability: prefixStability(extended) };
}
