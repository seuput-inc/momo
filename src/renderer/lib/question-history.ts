/**
 * The question inbox's history as its rows read it: every computer's ended questions in one list, newest first, and
 * the words of one. Pure, no store. `hooks/use-question-history.ts` reads the computers, `components/bots/
 * QuestionHistory.tsx` draws the rows.
 */
import type { ItemDecision } from "../../shared/bots";
import type { EndedQuestion } from "../../shared/items-v2";
import { decisionsOf, questionLine } from "../components/bots/items/item-model";
import { oneLine } from "./format";
import { questionLabel } from "./question-inbox";

type Translate = (key: string, params?: Record<string, string>) => string;

export type HistoryRow = EndedQuestion & { device?: string; deviceName?: string };

/** What one computer answered so far; `next` is where its older rows go on, null at its oldest. */
export interface HistorySource {
	device?: string;
	deviceName?: string;
	rows: readonly EndedQuestion[];
	next: { at: number; number: number } | null;
}

/** The newest `count` rows of all `sources`, each question once, and whether older ones are left. */
export function mergeHistory(sources: readonly HistorySource[], count: number): { rows: HistoryRow[]; more: boolean } {
	const byKey = new Map<string, HistoryRow>();
	for (const { device, deviceName, rows } of sources) {
		for (const row of rows) {
			// This computer comes first: a question it holds itself is never drawn as another's.
			if (!byKey.has(row.key)) byKey.set(row.key, device ? { ...row, device, deviceName } : row);
		}
	}
	const all = [...byKey.values()].sort((a, b) => b.at - a.at || a.key.localeCompare(b.key));
	return { rows: all.slice(0, count), more: all.length > count || sources.some(source => source.next !== null) };
}

/**
 * One question of a row as it reads open: what was offered, what was picked and the words written beside it. A row's
 * only question leaves its words to the row's (`readEnded`).
 */
export interface EndedDecision {
	question: string;
	options: { label: string; picked: boolean }[];
	words: string;
}

/** Picked labels then written words, as `answerWords` joins them; a label may hold a comma itself. */
export function splitAnswer(options: readonly string[], answer: string): { picks: string[]; words: string } {
	const picks: string[] = [];
	let rest = answer.trim();
	const byLength = [...options].sort((a, b) => b.length - a.length);
	while (rest) {
		const pick = byLength.find(
			option => option && !picks.includes(option) && (rest === option || rest.startsWith(`${option}, `)),
		);
		if (!pick) break;
		picks.push(pick);
		rest = rest.slice(pick.length + 2).trim();
	}
	return { picks, words: rest };
}

/** The part of `Question → answer` lines (`answersText`) that answers each question, and the lines that answer none. */
function answersByLine(decisions: readonly ItemDecision[], answer: string): { each: string[]; rest: string } {
	const each = decisions.map(() => "");
	const rest: string[] = [];
	const heads = decisions.map(decision => `${questionLine(decision.question)} → `);
	let at = -1;
	for (const line of answer.split("\n")) {
		const found = heads.findIndex((head, index) => index > at && line.startsWith(head));
		if (found >= 0) {
			at = found;
			each[at] = line.slice(heads[at]?.length);
		} else if (at >= 0) each[at] += `\n${line}`;
		else rest.push(line);
	}
	return { each, rest: rest.join("\n").trim() };
}

/** The two answers of a question that takes a yes or no. */
function yesNo(row: EndedQuestion, t: Translate): [string, string] {
	if (row.source === "access") return [t("bots.needs.accessAllow"), t("bots.needs.accessDecline")];
	return [t("approval.approve"), t("approval.deny")];
}

/** A row's questions, and the words that belong to no single one: the answer written out, a reason, a cause. */
export function readEnded(row: EndedQuestion, t: Translate): { decisions: EndedDecision[]; words: string } {
	if (row.confirmed !== undefined) {
		const [yes, no] = yesNo(row, t);
		const options = [
			{ label: yes, picked: row.confirmed },
			{ label: no, picked: !row.confirmed },
		];
		return { decisions: [{ question: "", options, words: "" }], words: "" };
	}
	const several = row.question.decisions ?? [];
	const decisions = decisionsOf(row.question);
	const decided = row.outcome === "answered" || row.outcome === "self_decided";
	const answer = decided ? (row.answer ?? "") : "";
	const { each, rest } = row.answers
		? { each: row.answers, rest: "" }
		: decisions.length > 1
			? answersByLine(decisions, answer)
			: { each: [answer], rest: "" };
	const shown = decisions.map((decision, index) => {
		const { picks, words } = splitAnswer(decision.options, each[index] ?? "");
		return {
			question: several.length > 0 ? decision.question : "",
			options: decision.options.map(label => ({ label, picked: picks.includes(label) })),
			words,
		};
	});
	// Why it ended without an answer is no answer to it.
	if (!decided) return { decisions: shown, words: row.answer ?? "" };
	const only = shown.length === 1 ? shown[0] : undefined;
	return only ? { decisions: [{ ...only, words: "" }], words: only.words } : { decisions: shown, words: rest };
}

/** The whole question: an item's own words, a session's prompt, an approval's or access request's sentence. */
export function historyQuestion(row: EndedQuestion, t: Translate): string {
	if (row.source === "access")
		return t("bots.needs.access", {
			name: row.title,
			service: row.service ? t(`bots.connectors.service.${row.service}`) : "",
		});
	if (row.source === "approval") return questionLabel("approval", row.question.text, t);
	return row.question.text;
}

/** The question on one line. */
export function historyLine(row: EndedQuestion, t: Translate): string {
	const text = questionLine(historyQuestion(row, t) || row.question.decisions?.[0]?.question || "");
	return text || t("workBoard.question");
}

/** The answer on one line, empty when it ended without words. */
export function historyAnswer(row: EndedQuestion, t: Translate): string {
	if (row.confirmed !== undefined) return yesNo(row, t)[row.confirmed ? 0 : 1];
	return oneLine(row.answer ?? "");
}
