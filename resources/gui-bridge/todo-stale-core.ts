/**
 * A todo list left from earlier work (rules; wiring: todo-stale.ts). Stock keeps a session's list until the agent
 * changes it and has no reminder when a NEW request arrives: its eager prelude runs only on the first turn of a
 * session without a list, its completion reminder and mid-run nudge only push the agent to finish open items. So a
 * long session that takes request after request kept showing one finished task's list (the work board read 9/10 of
 * a bug fixed hours before). At the start of a turn a new request opens, a list counts as stale when
 *
 * - every item is done or dropped (the previous task's list), or
 * - items are open and a whole earlier request went by without a todo change (`UNTOUCHED_REQUESTS`),
 *
 * and the agent then gets one hidden line naming the list and what to do. Questions and acknowledgements ("응",
 * "계속", "ok") never get it (`isNewRequest`, no model call); one list gets it at most twice, the second time only
 * after `REMIND_AGAIN_REQUESTS` more requests left it as it was. Everything is read from the journal, so a relaunch
 * keeps the count.
 *
 * Whether the list's items name work the conversation moved past cannot be read without a model; the
 * untouched-request rule stands in for it.
 *
 * No omp imports: the GUI's vitest runs it (src/main/bridge-todo-stale.test.ts).
 */

import { isClosedTodo } from "./todo-compact-core";

export const STALE_TODO_MESSAGE_TYPE = "momo-todo-stale";

/** Earlier requests (after the list's last change) that must have left an open list alone before it is stale. */
export const UNTOUCHED_REQUESTS = 1;
/** Requests after a reminder that must leave the list alone again before a second reminder. */
export const REMIND_AGAIN_REQUESTS = 3;
/** Reminders one list can get. */
export const MAX_REMINDERS = 2;

/** One journal entry as this rule reads it (stock's `SessionEntry`, only the fields used). */
export interface TodoStaleEntry {
	id?: string;
	type?: unknown;
	customType?: unknown;
	details?: { snapshotId?: unknown } | null;
	message?: { role?: unknown; synthetic?: unknown; attribution?: unknown; content?: unknown; toolName?: unknown };
}

export interface TodoPhaseLike {
	name: string;
	tasks: ReadonlyArray<{ content: string; status: string }>;
}

export interface TodoStaleInput {
	branch: readonly TodoStaleEntry[];
	/** The journal entry holding the list (stock `getLatestTodoSnapshotIdentity().sourceEntryId`). */
	snapshotId: string | undefined;
	/** The list (stock `getLatestTodoPhasesFromEntries`). */
	phases: readonly TodoPhaseLike[];
	/** The prompt this turn starts with. */
	prompt: string;
}

export interface StaleTodo {
	kind: "finished" | "untouched";
	done: number;
	total: number;
	phases: string[];
	snapshotId: string;
}

function messageText(content: unknown): string {
	if (typeof content === "string") return content;
	if (!Array.isArray(content)) return "";
	return content
		.map(part => {
			const text = typeof part === "object" && part !== null && part.type === "text" ? part.text : undefined;
			return typeof text === "string" ? text : "";
		})
		.join("");
}

/** A request a person (or an opening agent) sent: stock's synthetic continuations and agent-written turns are none. */
function promptText(entry: TodoStaleEntry): string | undefined {
	const message = entry.type === "message" ? entry.message : undefined;
	if (message?.role !== "user" || message.synthetic === true || message.attribution === "agent") return undefined;
	return messageText(message.content);
}

function isReminderFor(entry: TodoStaleEntry, snapshotId: string): boolean {
	return (
		entry.type === "custom_message" &&
		entry.customType === STALE_TODO_MESSAGE_TYPE &&
		entry.details?.snapshotId === snapshotId
	);
}

const AGENT_MESSAGE_START = /^\s*<momo-agent-message\b/;
const LONG_REQUEST_CHARS = 240;
/**
 * One word or phrase that only acknowledges a reply or lets the agent go on. A message made of these alone, with
 * spaces and punctuation between and after them, is no request; anything else is, however short ("배포 중단",
 * "되돌려", "revert"), because a short order often carries the whole task.
 */
const ACK_WORD = String.raw`(?:응+|어+|엉|웅|네+|넵|넹|예|예스|ㅇㅇ+|ㅇㅋ|오케이|오키|굿|(?:고|ㄱ)+|좋아(?:요)?|좋습니다|그래(?:요)?|맞아(?:요)?|알겠(?:어|어요|습니다)|알았어(?:요)?|확인|고마워(?:요)?|감사(?:해요|합니다)?|땡큐|부탁(?:해|해요|합니다)|(?:계속|진행)(?:\s?(?:해|해요|하자|하세요|합시다|해\s?줘|해\s?주세요|해\s?주십시오))?|ok(?:ay)?|k+|yes|yeah|yep|yup|sure|please|go(?:\s(?:on|ahead))?|continue|carry\s on|keep\s going|proceed|thanks|thank\s you|thx|ty|cool|great|nice|good|sounds\s good|got\s it|lgtm)`;
const ACK_ONLY = new RegExp(String.raw`^${ACK_WORD}(?:[\s\p{P}\p{S}]+${ACK_WORD})*[\s\p{P}\p{S}ㅋㅎ]*$`, "iu");
/** Words that ask for work, also inside a question ("이거 고쳐줄래?", "Can you add …?"); an English verb only as the first word. */
const REQUEST_CUE =
	/(줄래|주세요|해줘|해 줘|해봐|해 봐|하자|고쳐|추가|만들|바꿔|지워|넣어|붙여|옮겨)|\b(?:can|could|would|will) you\b|\bplease\b|^(?:add|fix|make|change|implement|write|remove|update|create|build|rename|refactor|move|delete|ship|release|port)\b/i;
/** A question about work not done ("왜 아직 안 했어?", "Why didn't you push?", "Did you push yet?") presses for it. */
const PUSH_CUE = /아직\s?(?:안|못)|(?:^|\s|왜)(?:안|못)\s?(?:했|해|하|됐|돼|되|끝)|n't\b|\byet\b/i;
/** An English question without its `?`: only a question word leads; "do …", "have …" are as often orders. */
const EN_QUESTION = /^(?:what|which|where|why|how|who|whose)\b/i;
const KO_QUESTION_START = /^(?:왜|어떻게|뭐가|무엇|언제|어디|누가|어느)\s/;
/** Korean question endings; not `죠`, since "푸시하죠" proposes the work. */
const KO_QUESTION_END = /(?:까|나요|가요|니|냐|는지|어때|뭐야|뭐지|인가|는가)[.!~]*$/;

/**
 * Whether `prompt` asks for new work rather than acknowledging a reply or asking a question. No model call. Left out:
 * a `/`, `!` or `$` command; a single character or no letter at all; a message of acknowledgement words only
 * (`ACK_WORD`); a question (a trailing `?`, a Korean question ending, a question word first) that holds neither a
 * request word (`REQUEST_CUE`) nor a push about work not done (`PUSH_CUE`), because a nudge to give a question its own
 * row only makes the agent pad its list.
 */
export function isNewRequest(prompt: string): boolean {
	const text = prompt.trim();
	if (/^[/!$]/.test(text)) return false;
	if (AGENT_MESSAGE_START.test(text)) return true;
	if ([...text].length < 2 || !/[\p{L}\p{N}]/u.test(text) || ACK_ONLY.test(text)) return false;
	if (text.length > LONG_REQUEST_CHARS || /\n\s*\n/.test(text) || text.split("\n").length >= 3) return true;
	if (REQUEST_CUE.test(text) || PUSH_CUE.test(text)) return true;
	const question =
		/[?？]$/.test(text) || EN_QUESTION.test(text) || KO_QUESTION_START.test(text) || KO_QUESTION_END.test(text);
	return !question;
}

/** The stale list this turn's prompt meets, or undefined to say nothing. */
export function todoStaleness(input: TodoStaleInput): StaleTodo | undefined {
	const { branch, snapshotId, phases, prompt } = input;
	if (!snapshotId) return undefined;
	const tasks = phases.flatMap(phase => phase.tasks);
	if (tasks.length === 0) return undefined;
	const at = branch.findIndex(entry => entry.id === snapshotId);
	if (at < 0 || !isNewRequest(prompt)) return undefined;
	// Stock may already have journaled the prompt this turn starts with: it is not an earlier request.
	const current = promptText(branch[branch.length - 1] ?? {})?.trim() === prompt.trim() ? branch.length - 1 : -1;
	let reminders = 0;
	let since = 0;
	for (let index = at + 1; index < branch.length; index++) {
		const entry = branch[index];
		if (isReminderFor(entry, snapshotId)) {
			reminders++;
			since = 0;
		} else if (index !== current && promptText(entry) !== undefined) since++;
	}
	if (reminders >= MAX_REMINDERS) return undefined;
	const done = tasks.filter(task => isClosedTodo(task.status)).length;
	const kind = done === tasks.length ? "finished" : "untouched";
	const needed = reminders > 0 ? REMIND_AGAIN_REQUESTS : kind === "finished" ? 0 : UNTOUCHED_REQUESTS;
	if (since < needed) return undefined;
	return { kind, done, total: tasks.length, phases: phases.map(phase => phase.name), snapshotId };
}

const MAX_NAMED_PHASES = 3;
const MAX_PHASE_CHARS = 60;

function listName(stale: StaleTodo): string {
	const names = stale.phases.slice(0, MAX_NAMED_PHASES).map(name => {
		const chars = [...name.trim()];
		return chars.length > MAX_PHASE_CHARS ? `${chars.slice(0, MAX_PHASE_CHARS).join("")}…` : chars.join("");
	});
	const more = stale.phases.length > MAX_NAMED_PHASES ? ` (+${stale.phases.length - MAX_NAMED_PHASES})` : "";
	return `"${names.join(" · ")}"${more}, ${stale.done}/${stale.total} done`;
}

/** The one line the agent reads, wrapped like stock's own todo reminders. */
export function staleTodoText(stale: StaleTodo): string {
	const what =
		stale.kind === "finished"
			? `Your todo list (${listName(stale)}) is finished. If the new request needs steps, start its list with todo op "init".`
			: `Your todo list (${listName(stale)}) still has unfinished work. Keep those items and their statuses. Add new steps with todo op "append" in their own phase, and keep working on the earlier request too.`;
	return `<system-reminder>\n${what}\n</system-reminder>`;
}

/** The hidden custom message `before_agent_start` returns; `details` mark which list it was for. */
export function staleTodoMessage(stale: StaleTodo): {
	customType: string;
	content: string;
	display: false;
	attribution: "agent";
	details: { snapshotId: string; kind: StaleTodo["kind"] };
} {
	return {
		customType: STALE_TODO_MESSAGE_TYPE,
		content: staleTodoText(stale),
		display: false,
		attribution: "agent",
		details: { snapshotId: stale.snapshotId, kind: stale.kind },
	};
}
