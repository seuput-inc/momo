import { describe, expect, it } from "vitest";
import type { EndedQuestion } from "../../shared/items-v2";
import {
	type HistorySource,
	historyAnswer,
	historyLine,
	mergeHistory,
	readEnded,
	splitAnswer,
} from "./question-history";

const t = (key: string, params?: Record<string, string>) =>
	params ? `${key}:${Object.values(params).join("|")}` : key;

function row(key: string, at: number, extra: Partial<EndedQuestion> = {}): EndedQuestion {
	return {
		source: "ask",
		key,
		title: "Work",
		session: "/s/a.jsonl",
		question: { text: "Ship it?", options: ["Yes", "No"] },
		outcome: "answered",
		answer: "Yes",
		at,
		...extra,
	} as EndedQuestion;
}

describe("question history", () => {
	it("merges the computers newest first and lists a question read twice once, as this computer's own", () => {
		const sources: HistorySource[] = [
			{ rows: [row("a/1", 40), row("a/2", 10)], next: null },
			{ device: "studio", deviceName: "Studio", rows: [row("b/1", 30), row("a/1", 40)], next: null },
			{ device: "copy", deviceName: "Copy", rows: [row("b/1", 30)], next: null },
		];
		const all = mergeHistory(sources, 20);
		expect(all.rows.map(entry => [entry.key, entry.device])).toEqual([
			["a/1", undefined],
			["b/1", "studio"],
			["a/2", undefined],
		]);
		expect(all.more).toBe(false);
		expect(mergeHistory(sources, 2)).toMatchObject({ rows: [{ key: "a/1" }, { key: "b/1" }], more: true });
		expect(mergeHistory([{ rows: [row("a/1", 1)], next: { at: 1, number: 1 } }], 20).more).toBe(true);
	});

	it("finds the picked options of an answer, a comma in a label included, and the words beside them", () => {
		expect(splitAnswer(["Yes", "No"], "Yes")).toEqual({ picks: ["Yes"], words: "" });
		expect(splitAnswer(["Red", "Red, dark", "Blue"], "Red, dark, Blue, only at night")).toEqual({
			picks: ["Red, dark", "Blue"],
			words: "only at night",
		});
		expect(splitAnswer(["Yes"], "Yesterday")).toEqual({ picks: [], words: "Yesterday" });
	});

	it("gives each of several questions its own answer and keeps words that answer none", () => {
		const question = {
			text: "",
			options: [],
			decisions: [
				{ question: "**Where?**", options: ["Here", "There"] },
				{ question: "When?", options: [] },
			],
		};
		const picked = (entry: EndedQuestion) => {
			const { decisions, words } = readEnded(entry, t);
			const each = decisions.map(decision => [
				decision.options.filter(option => option.picked).map(option => option.label),
				decision.words,
			]);
			return [each, words];
		};
		expect(picked(row("i", 1, { question, answer: "Where? → There\nWhen? → Friday\nafter lunch" }))).toEqual([
			[
				[["There"], ""],
				[[], "Friday\nafter lunch"],
			],
			"",
		]);
		expect(picked(row("i", 1, { question, answers: ["", "Monday"], answer: "Monday" }))).toEqual([
			[
				[[], ""],
				[[], "Monday"],
			],
			"",
		]);
		expect(picked(row("i", 1, { question, outcome: "self_decided", answer: "Too late to ask" }))).toEqual([
			[
				[[], ""],
				[[], ""],
			],
			"Too late to ask",
		]);
		// The words of a row's only question stand on the answer's own line.
		expect(picked(row("i", 1, { answer: "Yes, at noon" }))).toEqual([[[["Yes"], ""]], "at noon"]);
		// Why it was canceled is no answer to it.
		expect(picked(row("i", 1, { outcome: "canceled", answer: "Yes" }))).toEqual([[[[], ""]], "Yes"]);
	});

	it("says a yes or no and an approval in the reader's language", () => {
		const approval = row("p", 1, {
			source: "approval",
			question: { text: "Allow tool: bash", options: [] },
			answer: undefined,
			confirmed: false,
		} as Partial<EndedQuestion>);
		expect(historyLine(approval, t)).toBe("workBoard.approve:bash");
		expect(historyAnswer(approval, t)).toBe("approval.deny");
		expect(readEnded(approval, t).decisions[0]?.options).toEqual([
			{ label: "approval.approve", picked: false },
			{ label: "approval.deny", picked: true },
		]);
		const access = row("x", 1, {
			source: "access",
			bot: "b",
			title: "Sam",
			service: "slack",
			question: { text: "", options: [] },
			answer: undefined,
			confirmed: true,
		} as Partial<EndedQuestion>);
		expect(historyLine(access, t)).toBe("bots.needs.access:Sam|bots.connectors.service.slack");
		expect(historyAnswer(access, t)).toBe("bots.needs.accessAllow");
		expect(historyLine(row("e", 1, { question: { text: "", options: [] } }), t)).toBe("workBoard.question");
	});
});
