/**
 * Scheduled runs (Settings › Schedules): a prompt run on a registered account in a
 * project folder on a timer, by Momo's core process, only while Momo is open. A start missed while the app was
 * closed runs once at launch when it is under an hour old, else it is recorded as missed. Stock omp has no
 * scheduler, so this one is GUI-owned; each fresh run starts one turn on its selected backend. A schedule with `wakeSession` is a session's own wake-up instead: its
 * start delivers the prompt into that existing session (a mail that starts a turn) and spawns no omp.
 */

import { GITHUB_LOGIN_PATTERN } from "./github";

/** Shortest and longest interval a schedule may repeat at, in minutes. */
export const SCHEDULE_MIN_INTERVAL = 5;
export const SCHEDULE_MAX_INTERVAL = 7 * 24 * 60;
/** How often a GitHub trigger asks GitHub for news, in minutes (the shortest interval any schedule repeats at). */
export const GITHUB_POLL_MINUTES = SCHEDULE_MIN_INTERVAL;

export type ScheduleFrequency =
	| { kind: "interval"; minutes: number }
	/** Local wall-clock `HH:MM`; `days` are weekdays (0 = Sunday), empty = every day. */
	| { kind: "daily"; time: string; days: number[] }
	/** One start at `at` (ISO); then the schedule turns itself off (a follow-up set for a moment). */
	| { kind: "once"; at: string }
	/**
	 * Five-field cron in this computer's local time: minute, hour, day of month, month, day of week (0 or 7 = Sunday).
	 * Each field is `*`, a number, a range `a-b`, a step `*\/n` or `a-b/n`, or a comma list of them. When both day
	 * fields are restricted a day matching either runs, as cron reads them.
	 */
	| { kind: "cron"; expr: string }
	/**
	 * No clock: started by its event (src/main/routines). With `by` (ISO) it is a one-time wait: its first event runs
	 * it once and spends it (off, like `once`); at `by` with no event it runs once, told the deadline passed.
	 */
	| { kind: "event"; event: ScheduleEvent; by?: string };

export const GITHUB_EVENT_KINDS = [
	"pull_request",
	"pr_merged",
	"pr_closed",
	"issue",
	"issue_closed",
	"comment",
	"labeled",
	"ci_failure",
	"ci_passed",
	"workflow_finished",
	"release",
	"push",
] as const;
export type GithubEventKind = (typeof GITHUB_EVENT_KINDS)[number];
/** GitHub's conclusions of a finished Actions run a run wait may want (`RUN_CONCLUSIONS` in `routines/github.rs`). */
export const GITHUB_RUN_CONCLUSIONS = [
	"success",
	"failure",
	"cancelled",
	"timed_out",
	"action_required",
	"neutral",
	"skipped",
	"stale",
	"startup_failure",
] as const;
export type GithubRunConclusion = (typeof GITHUB_RUN_CONCLUSIONS)[number];
/** What ended a wait (`ScheduleRun.outcome`, `Schedule.fired.outcome`). */
export type ScheduleWaitOutcome = "event_matched" | "deadline_expired";
export const SESSION_EVENT_KINDS = ["done", "failed", "waiting"] as const;
/** A session of this computer finished a turn, failed one, or waits for the person's answer. */
export type SessionEventKind = (typeof SESSION_EVENT_KINDS)[number];

/** Whose signature a routine's webhook calls must carry (Orca's sender adapters). */
export const WEBHOOK_SENDERS = ["standard", "github", "sentry", "linear", "pagerduty", "stripe"] as const;
export type WebhookSender = (typeof WEBHOOK_SENDERS)[number];
/** The display name of a sender. */
export const WEBHOOK_SENDER_NAMES: Record<WebhookSender, string> = {
	standard: "Standard Webhooks",
	github: "GitHub",
	sentry: "Sentry",
	linear: "Linear",
	pagerduty: "PagerDuty",
	stripe: "Stripe",
};
/** Senders whose secret Momo may make (the owner pastes it into the sender); the others make their own. */
export function webhookSenderMakesSecret(sender: WebhookSender): boolean {
	return sender === "standard" || sender === "github";
}
/** Every sender but GitHub can hand over a secret it made (GitHub takes the one you type). */
export function webhookSenderTakesSecret(sender: WebhookSender): boolean {
	return sender !== "github";
}
/**
 * A new signing secret, made on the page that shows it once: Standard Webhooks' `whsec_<base64>` form, else 32 hex
 * characters. The core keeps it; no state ever carries it back.
 */
export function newWebhookSecret(sender: WebhookSender, random: (bytes: Uint8Array) => Uint8Array): string {
	const bytes = random(new Uint8Array(sender === "standard" ? 24 : 16));
	if (sender === "standard") return `whsec_${btoa(String.fromCharCode(...bytes))}`;
	return Array.from(bytes, byte => byte.toString(16).padStart(2, "0")).join("");
}

/** "Only when" tests on a call: `path` starts at `body.` or `headers.` (`body.action`, `body.items[0].id`). */
export const WEBHOOK_WHERE_OPS = ["=", "!=", "contains", "exists", "!exists"] as const;
export type WebhookWhereOp = (typeof WEBHOOK_WHERE_OPS)[number];
/** `=`: the value is one of `values`; `!=`: none of them (a missing value passes); `contains`: has one of them, case aside. */
export interface WebhookWhere {
	path: string;
	op: WebhookWhereOp;
	values?: string[];
}
export const WEBHOOK_FILTER_LIMITS = { where: 8, values: 10, pick: 12, path: 200, value: 200 } as const;
/** After a rotate that keeps the old key, it still starts runs this long. */
export const WEBHOOK_KEY_OVERLAP_MS = 24 * 60 * 60_000;
/** Recent calls kept per routine (`SchedulesState.calls`). */
export const WEBHOOK_CALLS_KEPT = 20;

/** What became of one webhook call (C2-48). */
export type WebhookVerdict =
	/** It started run `run`. */
	| "started"
	/** The routine was running: it runs once more after that run, with this call among what fired it. */
	| "queued"
	/** Its "only when" filters did not match. */
	| "ignored"
	/** Its delivery id came already (a sender's retry or redelivery). */
	| "duplicate"
	/** Wrong key or signature, or a signature out of its time window (`reason`). */
	| "refused"
	/** The routine is off or every schedule is paused. */
	| "off";

export interface WebhookCall {
	id: string;
	/** ISO; for a folded row, the newest call's moment. */
	at: string;
	verdict: WebhookVerdict;
	/** Why it was refused (English). */
	reason?: string;
	/** The run it started. */
	run?: string;
	/** Sent with Settings' Send test call. */
	sample?: true;
	/** The same refusal or duplicate this many times within a minute; this row is the newest. Absent = once. */
	count?: number;
}

export type ScheduleEvent =
	/**
	 * `POST /hooks/<schedule id>` on this computer's web server, with `Authorization: Bearer <key>` (or the old key
	 * until `previousKey.until` after a rotate). With `signedBy` only a call signed by that sender's secret starts it,
	 * and the key alone no longer does; the secret never leaves the core. `where`, `contains` and `pick` are read from
	 * a JSON body (`contains` from any body).
	 */
	| {
			source: "webhook";
			key: string;
			previousKey?: { key: string; until: string };
			signedBy?: WebhookSender;
			where?: WebhookWhere[];
			contains?: string;
			pick?: string[];
	  }
	/**
	 * News on a GitHub repository (`owner/name`), asked with the person's `gh` every `GITHUB_POLL_MINUTES`. Filters:
	 * `from` (logins; any), `contains` (in the title or text, case aside), `label` (the label added, or one the
	 * item carries).
	 */
	| {
			source: "github";
			repo: string;
			events: GithubEventKind[];
			from?: string[];
			contains?: string;
			label?: string;
			/** A bot's GitHub connector: its handle, asked by `bot:<handle>` in an issue, a PR or a comment. */
			ask?: string;
			/**
			 * A wait for one exact Actions run (with `events: ["workflow_finished"]` and no other filter): its run id and
			 * the repository's immutable id (absent: GitHub names it at the first read, by `repo`). Spent by its first
			 * event, like a wait; a finish it does not want, or a run still going, keeps it waiting for a rerun.
			 */
			run?: { id: number; repoId?: number };
			/** The conclusion a run wait wants (case aside); absent: any finished run. */
			conclusion?: GithubRunConclusion;
	  }
	/** A file under `path` (absolute; a folder is watched with everything in it) was created, changed or removed. */
	| { source: "files"; path: string }
	/** New commits on a local branch of the repository at `repo` (absolute). */
	| { source: "git"; repo: string; branch: string }
	/** A session on this computer (`folder`: only those whose folder contains it). Never the session it wakes. */
	| { source: "session"; events: SessionEventKind[]; folder?: string }
	/**
	 * New mail in a mailbox the owner added in Settings › Schedules › Email accounts (`account`: its id or label), asked
	 * over IMAP every `EMAIL_POLL_MINUTES`. Each filter is optional text the mail must contain (case aside): `from` in
	 * its sender, only when the receiving server's own (topmost) `Authentication-Results` says `dmarc=pass`, since a
	 * From line alone can be forged; `subject` in its subject, `to` in a recipient address (`owner+ci@…`).
	 */
	| { source: "email"; account: string; from?: string; subject?: string; to?: string }
	/**
	 * An event of an ICS calendar feed (`url`, https; Google, iCloud and Outlook all publish one) about to start: fires
	 * once per occurrence `leadMinutes` before it starts. The feed is read every `CALENDAR_POLL_MINUTES`.
	 */
	| { source: "calendar"; url: string; leadMinutes: number }
	/**
	 * A bot's connectors (`shared/bot-connectors.ts`), each a routine that wakes the bot's home chat. `account` names
	 * what the core keeps for it (`routines/accounts/bot_connectors.rs`: a Slack app, a Google account; Linear: a tracker account), `from`
	 * who may ask (`*` anyone).
	 * - `slack`: a mention in a channel or a direct message, through Socket Mode or `POST /hooks/<id>` signed by the app.
	 * - `linear`: a comment or a new issue saying `bot:<handle>`.
	 * - `google`: an event of the account's primary calendar, `leadMinutes` before it starts.
	 */
	| { source: "telegram"; account: string; from: string[] }
	| { source: "discord"; account: string; channel: string; from: string[] }
	| { source: "slack"; account: string; from: string[] }
	| { source: "linear"; account: string; handle: string; from: string[] }
	| { source: "google"; account: string; leadMinutes: number };

/** How often an email trigger asks its mailbox for new mail, in minutes. */
export const EMAIL_POLL_MINUTES = 2;
/** How often a calendar trigger reads its feed, in minutes. */
export const CALENDAR_POLL_MINUTES = 5;
export const CALENDAR_LEAD_MINUTES_MIN = 1;
export const CALENDAR_LEAD_MINUTES_MAX = 1440;

export interface ScheduleDraft {
	name: string;
	prompt: string;
	/** Absolute project folder the run starts in. */
	cwd: string;
	frequency: ScheduleFrequency;
	/** A model selector, optionally qualified with account:<id>: or backend:<name>:. Null uses the coordinator. */
	model: string | null;
	/** Use the backend's automatic approval mode (stock print mode uses `--yolo`). */
	autoApprove: boolean;
	enabled: boolean;
	/**
	 * A session file on this computer to deliver `prompt` into at every start (`momo_schedule` with `target: "self"`),
	 * instead of starting a fresh turn. `model` and `autoApprove` mean nothing then. Never set by a paired device.
	 */
	wakeSession?: string;
	/**
	 * A shell command run in `cwd` before every start, 60 s at most: exit 0 starts the run, anything else records it
	 * as skipped with the start of its output. In a save: absent keeps the schedule's, empty or null removes it. This
	 * computer's own schedules only (refused from a paired device).
	 */
	precheck?: string | null;
	/**
	 * Where a fresh run's answer goes when it succeeds (not a wake-up's: its session has it): a quiet note into a
	 * session file on this computer. An answer ending in `NO_REPLY` goes nowhere. Absent in a save
	 * keeps the schedule's; null removes it.
	 */
	resultsTo?: ScheduleResultsTo | null;
	/** A fresh run's thinking level. When omitted, use the role's effort or the backend default. */
	thinking?: ScheduleThinking | null;
	/**
	 * A fresh run starts in a new git worktree of `cwd` made for it (seeded and set up as a worktree tab's), not in
	 * `cwd` itself. Disk care removes it once its work landed.
	 */
	worktree?: boolean;
	routine?: ScheduleRoutine;
}

/** `ScheduleDraft.routine`: only ordinary schedules are visible. */
export type ScheduleRoutine = {
	kind: "normal";
	/** One local wake for this waiting item revision. Zero generation means no worker yet. */
	followUp?: { bot: string; item: string; generation: number; version: number };
};

/** Where a fresh run's answer goes (`ScheduleDraft.resultsTo`). */
export type ScheduleResultsTo = { kind: "session"; session: string };

/** Stock's `--thinking` levels (`CLI_THINKING_LEVELS` of pi-coding-agent's `thinking/levels`). */
export const SCHEDULE_THINKING_LEVELS = ["off", "minimal", "low", "medium", "high", "xhigh", "max", "auto"] as const;
export type ScheduleThinking = (typeof SCHEDULE_THINKING_LEVELS)[number];

export interface Schedule extends ScheduleDraft {
	id: string;
	createdAt: string;
	/** The paired device that saved it (its agent or Settings there): every run counts against that device's daily model limit on this computer. Absent = this computer's own. */
	device?: string;
	/** A template routine of a bot made from a paired computer: a person turns it on before anything runs it. */
	needsHostActivation?: boolean;
	/** A spent wait's receipt: the run that spent it, when and how. Gone once the wait is turned on again. */
	fired?: { run: string; at: string; outcome: ScheduleWaitOutcome };
}

/** `stopped`: ended by the user or by the app closing; `skipped`: the previous run was still going. */
export type ScheduleRunStatus = "running" | "succeeded" | "failed" | "stopped" | "skipped";

export interface ScheduleRun {
	id: string;
	scheduleId: string;
	/** `manual`: run now (a routine's Test); `event`: its trigger fired. */
	trigger: "schedule" | "manual" | "event";
	startedAt: string;
	endedAt: string | null;
	status: ScheduleRunStatus;
	exitCode: number | null;
	/** Why a run failed to start or was skipped (English; the log has the details). */
	error: string | null;
	/** What fired an event run, one line per event (English), as its prompt was told; absent otherwise. */
	detail?: string;
	/** The same skip came this many times in a row; this row is the newest of them. Absent = once. */
	repeats?: number;
	/** The run failed before it launched (its files, its omp, the wake-up refused): it may be sent again once. */
	notStarted?: boolean;
	/** The run `resend` started for it: its one "Send again" is spent. */
	resentAs?: string;
	/** Usage reported by a fresh run's adapter or stock session tally. */
	usage?: ScheduleRunUsage;
	/** The saved stock session file or native journal reference for Open session. */
	session?: string;
	/** The worktree a `worktree` schedule's run ran in. */
	worktree?: string;
	/** A wait's run: whether its event came or its deadline passed. */
	outcome?: ScheduleWaitOutcome;
	/** Where a bot's connector run was asked to answer (Momo's own headers): `momo_bot reply` answers only there. */
	asked?: string[];
}

/** Tokens and USD cost of one run (`ScheduleRun.usage`). */
export interface ScheduleRunUsage {
	input: number;
	output: number;
	cacheRead: number;
	cacheWrite: number;
	cost: number;
}

export interface SchedulesState {
	/** Every schedule held, without editing each one. */
	paused: boolean;
	schedules: Schedule[];
	/** Newest first. */
	runs: ScheduleRun[];
	/** Next start per schedule id (ISO); null when it will not run (disabled or paused). */
	nextRuns: Record<string, string | null>;
	/** A webhook routine's recent calls, newest first, by schedule id (`WEBHOOK_CALLS_KEPT` each). */
	calls?: Record<string, WebhookCall[]>;
	/** Who asked a bot's connector without being in its `from`, newest first, by schedule id (`answerAsker`). */
	asking?: Record<string, ConnectorAsker[]>;
	/** A bot's connector thread chats (only Slack supports mirroring), newest first, by schedule id (the core's `routines/slack_mirror.rs`). */
	threads?: Record<string, SlackThreadChat[]>;
	/** This host lets a paired device aim a schedule at a bot's chat, send a run again and answer askers; absent from
	 *  one whose Momo is older. */
	deviceEdits?: boolean;
	/** This host takes a precheck from a paired device; an older one drops it, so the device refuses to send one. */
	devicePrechecks?: boolean;
}

/**
 * One connector thread's (or direct message's) own chat of a bot (Orca's per-thread chats, `slack-mirror-state.ts`): what
 * the owner types there posts back only on Slack and while mirroring is on.
 */
export interface SlackThreadChat {
	/** `<app>:<channel>:<root ts>`: Telegram uses account, private chat and topic. Discord uses account and DM channel. */
	key: string;
	/** Its session file, once its first ask opened it. */
	session?: string;
	/** ISO time its first ask came. */
	at: string;
	/** The owner's switch; absent reads on. */
	mirror?: boolean;
	/** The owner turned it on themselves (a Slack Connect thread posts only then). */
	chosen?: boolean;
	/** Slack Connect (reaches outside the workspace); absent until Slack was asked, at the first post. */
	external?: boolean;
	/** What Slack refused, which stops posting until the owner turns it on again. */
	blocked?: "thread_unavailable" | "not_in_channel";
	/** What became of the owner's messages, newest first. */
	posts?: SlackMirrorPost[];
}

export interface SlackMirrorPost {
	id: string;
	text: string;
	state: "posting" | "posted" | "failed";
	at: string;
	/** Slack's ts of a posted one (Delete from Slack). */
	ts?: string;
	error?: string;
}

/** The owner's change of a thread chat's mirror (main adds the app's token for the one call that needs it). */
export type SlackMirrorAction =
	| { op: "set"; id: string; key: string; on: boolean }
	| { op: "retry" | "dismiss" | "delete"; id: string; key: string; post: string };

/** Someone not in a bot's connector's `from` who asked it (the core's `connectors::AccessAsk`). */
export interface ConnectorAsker {
	/** What joins `from` when allowed: a Slack member id, a GitHub login, a Linear e-mail or id. */
	person: string;
	name: string;
	/** Where they asked, in English words from the core (`Slack, a direct message`). */
	place: string;
	link?: string;
	/** ISO time of their latest ask. */
	at: string;
	/** The owner declined: kept so a next ask does not ask again. */
	declined?: boolean;
}

export type SchedulesRequest =
	| { action: "get" }
	| { action: "save"; id?: string; draft: ScheduleDraft }
	| { action: "delete"; id: string; callerSession?: string }
	| { action: "setEnabled"; id: string; enabled: boolean }
	| { action: "setPaused"; paused: boolean }
	| { action: "runNow"; id: string }
	| { action: "stop"; runId: string }
	/** Starts a run that could not start once more (`notStarted`); a second ask starts nothing. This computer only. */
	| { action: "resend"; runId: string }
	/** A new webhook key; `keepOld` keeps the old one working for `WEBHOOK_KEY_OVERLAP_MS`, else waiting calls go too. */
	| { action: "rotateKey"; id: string; keepOld: boolean }
	/** Calls must carry `sender`'s signature made with `secret` (kept by the core, never sent back); null: no signature. */
	| { action: "setSecret"; id: string; sender: WebhookSender | null; secret?: string }
	/** Settings' Send test call: the routine's own hook called with a sample body, past the key and signature check. */
	| { action: "sampleCall"; id: string }
	/** The owner's answer to someone asking a bot's connector: allowed, they join its `from`. */
	| { action: "answerAsker"; id: string; person: string; allow: boolean }
	/** A bot's Slack thread chat's mirror (main adds the app's token; never from a paired device). This computer only. */
	| ({ action: "mirror" } & SlackMirrorAction);

/** `device`: a paired host by id (Settings follows the focused tab); absent = this computer. */
export interface SchedulesApi {
	command(request: SchedulesRequest, device?: string): Promise<SchedulesState>;
	/** A run's captured output, tail-capped. */
	readLog(runId: string, device?: string): Promise<string>;
	/** This computer's schedules changed. */
	onState(callback: (state: SchedulesState) => void): () => void;
	/** A paired host's schedules changed (the host pushes them over the link). */
	onHostState(callback: (device: string, state: SchedulesState) => void): () => void;
}

const TIME = /^([01]\d|2[0-3]):([0-5]\d)$/;
const ABSOLUTE = /^(?:\/|[A-Za-z]:[\\/])/;
/** `owner/name` as GitHub spells a repository. */
export const GITHUB_REPO = /^[A-Za-z0-9-]+\/[A-Za-z0-9._-]+$/;
/** A branch name git accepts in `refs/heads/` (the common subset: no spaces, `..`, `~^:?*[\`, or leading `-`). */
const BRANCH = /^(?!-)(?!.*\.\.)(?!.*\/\/)[^\s~^:?*[\\]+(?<![./])$/;

/**
 * Why a draft cannot be saved, as a locale key suffix; null when it can. The core keeps a copy for the journal it
 * reads and the drafts it saves (`native/momo/crates/agentctl/src/schedules/rules.rs`); `schedules.test.ts` holds this
 * one to the same captured rows.
 */
export function scheduleDraftProblem(
	draft: ScheduleDraft,
): "name" | "prompt" | "cwd" | "interval" | "time" | "days" | "once" | "cron" | "event" | null {
	if (!draft.name.trim()) return "name";
	if (!draft.prompt.trim()) return "prompt";
	if (!draft.cwd || !ABSOLUTE.test(draft.cwd)) return "cwd";
	const frequency = draft.frequency;
	const link = draft.routine?.followUp;
	if (
		link !== undefined &&
		(!link ||
			draft.routine?.kind !== "normal" ||
			typeof link.bot !== "string" ||
			!link.bot.trim() ||
			typeof link.item !== "string" ||
			!link.item.trim() ||
			!Number.isSafeInteger(link.generation) ||
			link.generation < 0 ||
			!Number.isInteger(link.version) ||
			link.version < 0 ||
			link.version > 0xffffffff ||
			Object.keys(link).some(key => !["bot", "item", "generation", "version"].includes(key)) ||
			typeof draft.wakeSession !== "string" ||
			!draft.wakeSession.trim() ||
			draft.precheck != null ||
			draft.resultsTo != null ||
			("device" in draft && draft.device != null) ||
			(frequency.kind !== "once" &&
				(frequency.kind !== "event" ||
					["slack", "linear", "google", "telegram", "discord"].includes(frequency.event?.source) ||
					(frequency.event?.source === "github" && frequency.event.ask !== undefined))))
	)
		return "event";
	switch (frequency.kind) {
		case "interval": {
			const { minutes } = frequency;
			if (!Number.isInteger(minutes) || minutes < SCHEDULE_MIN_INTERVAL || minutes > SCHEDULE_MAX_INTERVAL)
				return "interval";
			return null;
		}
		case "daily":
			if (!TIME.test(frequency.time)) return "time";
			if (!frequency.days.every(day => Number.isInteger(day) && day >= 0 && day <= 6)) return "days";
			return null;
		case "once":
			return typeof frequency.at === "string" && Number.isFinite(Date.parse(frequency.at)) ? null : "once";
		case "cron":
			// Its shape only: each field's ranges are the core's (`schedules/cron.rs`), which refuses the save.
			return typeof frequency.expr === "string" && CRON_SHAPE.test(frequency.expr.trim()) ? null : "cron";
		case "event":
			if (frequency.by !== undefined && !Number.isFinite(Date.parse(frequency.by))) return "event";
			return scheduleEventProblem(frequency.event) ? "event" : null;
		default:
			return "interval";
	}
}

const CRON_FIELD = String.raw`(?:\*|\d+(?:-\d+)?)(?:\/\d+)?(?:,(?:\*|\d+(?:-\d+)?)(?:\/\d+)?)*`;
const CRON_SHAPE = new RegExp(`^${CRON_FIELD}(?:\\s+${CRON_FIELD}){4}$`);

/** Whether "only when" filters and picked fields keep their shape and limits; null when they do. */
function webhookFiltersProblem(event: { where?: WebhookWhere[]; contains?: string; pick?: string[] }): string | null {
	const limits = WEBHOOK_FILTER_LIMITS;
	const path = (text: unknown) =>
		typeof text === "string" && /^(?:body|headers)(?:[.[]|$)/.test(text) && text.length <= limits.path;
	const where = event.where ?? [];
	if (!Array.isArray(where) || where.length > limits.where) return `at most ${limits.where} where tests`;
	for (const test of where) {
		if (!path(test?.path)) return "a where path starts at body or headers";
		if (!WEBHOOK_WHERE_OPS.includes(test.op)) return `a where op is one of ${WEBHOOK_WHERE_OPS.join(", ")}`;
		const values = test.values ?? [];
		const needsValues = test.op !== "exists" && test.op !== "!exists";
		if (needsValues !== values.length > 0 || values.length > limits.values) return "a where test's values";
		if (!values.every(value => typeof value === "string" && value.length <= limits.value))
			return "a where value is short text";
	}
	if (event.contains !== undefined && (typeof event.contains !== "string" || !event.contains.trim()))
		return "contains is text";
	const pick = event.pick ?? [];
	if (!Array.isArray(pick) || pick.length > limits.pick || !pick.every(path)) return "pick names body or header paths";
	return null;
}

/** A GitHub id: a positive whole number a JavaScript number holds exactly. */
const githubId = (value: unknown) => typeof value === "number" && Number.isSafeInteger(value) && value > 0;

/** A run wait's own rules (`github_run_sound` in `schedules/rules.rs`). */
function githubRunProblem(event: Extract<ScheduleEvent, { source: "github" }>): string | null {
	const run = event.run;
	if (run === undefined) return "conclusion needs a run";
	if (
		typeof run !== "object" ||
		run === null ||
		!githubId(run.id) ||
		(run.repoId !== undefined && !githubId(run.repoId)) ||
		Object.keys(run).some(key => key !== "id" && key !== "repoId")
	)
		return "run is a GitHub Actions run id (and its repository's id)";
	if (event.events.length !== 1 || event.events[0] !== "workflow_finished")
		return "a run wait follows workflow_finished only";
	if (event.from !== undefined || event.contains !== undefined || event.label !== undefined || event.ask !== undefined)
		return "a run wait takes no other filter";
	if (
		event.conclusion !== undefined &&
		!GITHUB_RUN_CONCLUSIONS.some(known => known === String(event.conclusion).trim().toLowerCase())
	)
		return `conclusion is one of ${GITHUB_RUN_CONCLUSIONS.join(", ")}`;
	return null;
}

/** Whether an event trigger is malformed (English, for the agent and the log); null when it is sound. */
export function scheduleEventProblem(event: ScheduleEvent): string | null {
	switch (event?.source) {
		case "webhook":
			if (typeof event.key !== "string" || event.key.length < 16) return "a webhook needs its key";
			return webhookFiltersProblem(event);
		case "github":
			if (!GITHUB_REPO.test(event.repo ?? "")) return "repo is owner/name";
			if (!nonEmptySubset(event.events, GITHUB_EVENT_KINDS))
				return `events are some of ${GITHUB_EVENT_KINDS.join(", ")}`;
			if (
				event.from !== undefined &&
				!(
					Array.isArray(event.from) &&
					event.from.length > 0 &&
					event.from.every(login => GITHUB_LOGIN_PATTERN.test(login))
				)
			)
				return "from lists GitHub logins";
			if (event.ask !== undefined && !BOT_HANDLE.test(event.ask)) return "ask is a bot's handle (a-z, 0-9, -)";
			if (event.run !== undefined || event.conclusion !== undefined) {
				const runProblem = githubRunProblem(event);
				if (runProblem) return runProblem;
			}
			return [event.contains, event.label].every(
				value => value === undefined || (typeof value === "string" && value.trim() && value.length <= 200),
			)
				? null
				: "contains and label are short text";
		case "files":
			return ABSOLUTE.test(event.path ?? "") ? null : "path must be absolute";
		case "git":
			if (!ABSOLUTE.test(event.repo ?? "")) return "repo must be an absolute folder";
			return BRANCH.test(event.branch ?? "") ? null : "branch is not a branch name";
		case "session":
			if (event.folder !== undefined && (typeof event.folder !== "string" || !event.folder.trim()))
				return "folder must be text";
			return nonEmptySubset(event.events, SESSION_EVENT_KINDS)
				? null
				: `events are some of ${SESSION_EVENT_KINDS.join(", ")}`;
		case "email": {
			if (typeof event.account !== "string" || !event.account.trim() || event.account.length > 200)
				return "account names a mail account (its label or id)";
			const filters = [event.from, event.subject, event.to];
			return filters.every(
				value => value === undefined || (typeof value === "string" && value.trim() && value.length <= 200),
			)
				? null
				: "from, subject and to are short text";
		}
		case "calendar":
			if (typeof event.url !== "string" || !event.url.startsWith("https://") || event.url.length > 2000)
				return "url is an https:// address of an ICS calendar feed";
			return Number.isInteger(event.leadMinutes) &&
				event.leadMinutes >= CALENDAR_LEAD_MINUTES_MIN &&
				event.leadMinutes <= CALENDAR_LEAD_MINUTES_MAX
				? null
				: `leadMinutes is a whole number from ${CALENDAR_LEAD_MINUTES_MIN} to ${CALENDAR_LEAD_MINUTES_MAX}`;
		case "telegram":
		case "discord": {
			const fields =
				event.source === "discord" ? ["source", "account", "channel", "from"] : ["source", "account", "from"];
			if (Object.keys(event).some(key => !fields.includes(key))) return "unknown messaging bot field";
			const prefix = `${event.source}-`;
			if (
				typeof event.account !== "string" ||
				!event.account.startsWith(prefix) ||
				!/^[0-9a-f]{16}$/.test(event.account.slice(prefix.length))
			)
				return "account must name a saved messaging bot";
			const validId = (value: unknown) =>
				typeof value === "string" && /^[1-9][0-9]{0,19}$/.test(value) && BigInt(value) <= 0xffffffffffffffffn;
			if (event.source === "discord" && !validId(event.channel))
				return "channel must be a direct message channel ID";
			return Array.isArray(event.from) &&
				event.from.length > 0 &&
				event.from.length <= 10 &&
				event.from.every(validId)
				? null
				: "from must list up to ten numeric user IDs";
		}
		case "slack":
		case "linear":
		case "google": {
			if (typeof event.account !== "string" || !event.account.trim() || event.account.length > 200)
				return "account names what Settings keeps for the connector";
			if (event.source === "google")
				return Number.isInteger(event.leadMinutes) &&
					event.leadMinutes >= CALENDAR_LEAD_MINUTES_MIN &&
					event.leadMinutes <= CALENDAR_LEAD_MINUTES_MAX
					? null
					: `leadMinutes is a whole number from ${CALENDAR_LEAD_MINUTES_MIN} to ${CALENDAR_LEAD_MINUTES_MAX}`;
			if (event.source === "linear" && !BOT_HANDLE.test(event.handle ?? "")) return "handle is a bot's handle";
			return Array.isArray(event.from) &&
				event.from.length > 0 &&
				event.from.length <= 10 &&
				event.from.every(person => typeof person === "string" && person.trim() && person.length <= 200)
				? null
				: "from lists who may ask (* for anyone)";
		}
		default:
			return "unknown event source";
	}
}

/** A bot's handle, as `bot:<handle>` asks it (`is_bot_handle` in the core's `schedules/rules.rs`). */
const BOT_HANDLE = /^[a-z0-9-]{1,40}$/;

function nonEmptySubset(values: unknown, allowed: readonly string[]): boolean {
	return Array.isArray(values) && values.length > 0 && values.every(value => allowed.includes(value));
}

const WEEKDAYS = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"] as const;

/** When a schedule starts, in English for agents and logs: "every 30 min", "Mon, Wed at 09:00", "on a webhook call". */
export function describeFrequency(frequency: ScheduleFrequency): string {
	switch (frequency.kind) {
		case "interval":
			return `every ${frequency.minutes} min`;
		case "daily": {
			const days = frequency.days.map(day => WEEKDAYS[day] ?? String(day));
			return `${days.length > 0 ? days.join(", ") : "daily"} at ${frequency.time}`;
		}
		case "once":
			return `once at ${frequency.at}`;
		case "cron":
			return `on cron "${frequency.expr}"`;
		case "event":
			return `${describeEvent(frequency.event)}${frequency.by ? `, once, by ${frequency.by} at the latest` : ""}`;
	}
}

function describeEvent(event: ScheduleEvent): string {
	switch (event.source) {
		case "webhook":
			return `on a webhook call${event.signedBy ? ` signed by ${WEBHOOK_SENDER_NAMES[event.signedBy]}` : ""}`;
		case "github": {
			if (event.run)
				return `when GitHub Actions run ${event.run.id} in ${event.repo} finishes${event.conclusion ? ` with ${event.conclusion}` : ""}`;
			const filters = [
				event.from?.length ? `from ${event.from.join(", ")}` : null,
				event.label ? `labeled ${event.label}` : null,
				event.contains ? `containing "${event.contains}"` : null,
			].filter(Boolean);
			return `on GitHub ${event.events.join("/")} in ${event.repo}${filters.length > 0 ? ` ${filters.join(", ")}` : ""}`;
		}
		case "files":
			return `when files change under ${event.path}`;
		case "git":
			return `on new commits to ${event.branch} in ${event.repo}`;
		case "session":
			return `when a session ${event.events.map(kind => (kind === "waiting" ? "waits for the owner" : kind === "done" ? "finishes a turn" : "fails a turn")).join(" or ")}${event.folder ? ` in a folder containing ${event.folder}` : ""}`;
		case "email": {
			const filters = [
				event.from ? `from ${event.from}` : null,
				event.to ? `to ${event.to}` : null,
				event.subject ? `with "${event.subject}" in the subject` : null,
			].filter(Boolean);
			return `on new mail in ${event.account}${filters.length > 0 ? ` ${filters.join(", ")}` : ""}`;
		}
		case "calendar":
			return `${event.leadMinutes} min before an event of the calendar ${event.url} starts`;
		case "telegram":
			return `on a Telegram private message through ${event.account}`;
		case "discord":
			return `on a Discord direct message in ${event.channel}`;
		case "slack":
			return `when someone asks in Slack through ${event.account}`;
		case "linear":
			return `when someone asks bot:${event.handle} in Linear`;
		case "google":
			return `${event.leadMinutes} min before each Google Calendar event`;
	}
}
