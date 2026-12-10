/**
 * The background work a restart would interrupt: the running `task` subagents and background bash/eval jobs of every
 * tab on this computer (its windows' tabs and the ones it runs for paired devices).
 *
 * Source: the bridge's `composer.jobs` (the GUI's own jobs poll) on every omp whose run is on, a turn or settling
 * (a settling run is on only because background work keeps it). `index.ts` supplies the omps (`members`) and a click
 * on "Restart & install" asks fresh (`app-quit.ts`, `quit-guard.ts`' `updateRestartConfirmation`) to name what the
 * relaunch starts again. The automatic install never looks: background work does not hold it (the relaunch revives
 * it, `app-auto-update.ts`).
 *
 * Main asks the bridges itself, each under its own deadline: it holds the live bridge handles `index.ts` snapshotted
 * (the local pool's and the paired hosts' sidecars), and the deadline covers those exact requests including their
 * answer's delivery to main. The core tallies the answers (`backgroundWork.tally`, app_update/background_work.rs):
 * which rows are running work, the merge, and the omps whose answer failed or timed out, counted as unknown work like
 * running work in the confirm (a timed-out answer once read as no work for a tab running a subagent). Main keeps the
 * confirm's wording. The ask never throws.
 */
import { core } from "./core/process";

/** One tab's `composer.jobs` answer is worth waiting this long for. */
export const BACKGROUND_WORK_REQUEST_TIMEOUT_MS = 3000;
/** The restart confirm names at most this many jobs and subagents. */
export const BACKGROUND_WORK_NAMED = 3;
const LABEL_CHARS = 40;

export interface BackgroundWork {
	/** Running `task` jobs: background subagents (a subagent's own nested subagents included). */
	subagents: number;
	/** Running background bash/eval jobs of the sessions themselves (a subagent's own shells go down with it). */
	jobs: number;
	/** The subagents' labels, in the tabs' job order. */
	subagentLabels: readonly string[];
	/** The shell and eval jobs' labels. */
	jobLabels: readonly string[];
	/** Omps whose answer failed or did not come in time: their work is not known, so it counts as running. */
	unknown?: number;
}

export const NO_BACKGROUND_WORK: BackgroundWork = { subagents: 0, jobs: 0, subagentLabels: [], jobLabels: [] };

const UNKNOWN_WORK: BackgroundWork = { ...NO_BACKGROUND_WORK, unknown: 1 };

export function hasBackgroundWork(work: BackgroundWork): boolean {
	return backgroundTaskCount(work) > 0;
}

/** How many running tasks a restart interrupts: subagents, jobs and the omps that did not answer. */
export function backgroundTaskCount(work: BackgroundWork): number {
	return work.subagents + work.jobs + (work.unknown ?? 0);
}

/** One kind of running work as the restart confirm names it: its count, up to a few labels, and whether more ran. */
export interface NamedWork {
	count: number;
	names: string[];
	more: boolean;
}

/** The confirm's naming: at most `limit` labels in all, the subagents' first, each cut to one short line. */
export function namedBackgroundWork(
	work: BackgroundWork,
	limit: number = BACKGROUND_WORK_NAMED,
): { subagents: NamedWork; jobs: NamedWork } {
	const oneLine = (label: string) => {
		const text = label.replace(/\s+/g, " ").trim();
		return text.length > LABEL_CHARS ? `${text.slice(0, LABEL_CHARS - 1)}…` : text;
	};
	const subagentNames = work.subagentLabels.map(oneLine).filter(name => name !== "");
	const jobNames = work.jobLabels.map(oneLine).filter(name => name !== "");
	const shownSubagents = subagentNames.slice(0, limit);
	const shownJobs = jobNames.slice(0, limit - shownSubagents.length);
	return {
		subagents: {
			count: work.subagents,
			names: shownSubagents,
			more: shownSubagents.length < subagentNames.length,
		},
		jobs: { count: work.jobs, names: shownJobs, more: shownJobs.length < jobNames.length },
	};
}

type SentenceKey =
	| "updates.restartWork.subagents"
	| "updates.restartWork.jobs"
	| "updates.restartWork.unknown"
	| "updates.restartWork.and";

/**
 * The confirm's sentence subject: "2 subagents (LayoutSplit, StreamFast) and 1 background job (dev server)", and the
 * sessions whose answer did not come ("1 session that did not answer").
 */
export function backgroundWorkSentence(
	work: BackgroundWork,
	say: (key: SentenceKey, params?: Record<string, number>) => string,
): string {
	const named = namedBackgroundWork(work);
	const part = (key: "updates.restartWork.subagents" | "updates.restartWork.jobs", kind: NamedWork): string => {
		if (kind.count === 0) return "";
		const names = kind.names.length > 0 ? ` (${kind.names.join(", ")}${kind.more ? ", …" : ""})` : "";
		return `${say(key, { count: kind.count })}${names}`;
	};
	const unknown = work.unknown ? say("updates.restartWork.unknown", { count: work.unknown }) : "";
	return [
		part("updates.restartWork.subagents", named.subagents),
		part("updates.restartWork.jobs", named.jobs),
		unknown,
	]
		.filter(text => text !== "")
		.join(say("updates.restartWork.and"));
}

/** One omp whose run is on: how to ask its bridge. */
export interface BackgroundWorkMember {
	key: string;
	request(method: string, params: unknown, timeoutMs: number): Promise<unknown>;
}

/** Every omp's running work, tallied by the core; a failed or slow omp is unknown work. Never rejects. */
export async function askBackgroundWork(
	members: () => readonly BackgroundWorkMember[],
	timeoutMs: number = BACKGROUND_WORK_REQUEST_TIMEOUT_MS,
): Promise<BackgroundWork> {
	try {
		const answers = await Promise.all(members().map(member => askMember(member, timeoutMs)));
		if (answers.length === 0) return NO_BACKGROUND_WORK;
		return (await core().call<BackgroundWork>("backgroundWork.tally", { answers })).result;
	} catch {
		return UNKNOWN_WORK;
	}
}

/** One request with its own timeout; rejects on a failure or no answer in time. */
async function requestInTime(member: BackgroundWorkMember, method: string, params: unknown, timeoutMs: number) {
	let timer: NodeJS.Timeout | undefined;
	try {
		const { promise: timeout, reject } = Promise.withResolvers<never>();
		timer = setTimeout(() => reject(new Error(`${method} timed out`)), timeoutMs);
		timer.unref();
		return await Promise.race([member.request(method, params, timeoutMs), timeout]);
	} finally {
		clearTimeout(timer);
	}
}

/** One omp's answer for the core's tally: its rows as the bridge sent them, or null when it failed or came too late. */
async function askMember(member: BackgroundWorkMember, timeoutMs: number): Promise<{ rows: unknown } | null> {
	try {
		return { rows: await requestInTime(member, "composer.jobs", {}, timeoutMs) };
	} catch {
		return null;
	}
}
