/**
 * A bot's connectors (orca-bots-connectors; the owner's decision of 26 Nov 2026: Orca's Slack, GitHub, Linear and Google
 * connectors on a local route, with the person's own credentials, never Orca Cloud or Composio). A connector is one of
 * the bot's routines that wakes its thread chat (private Telegram or Discord messages) or home chat
 * (`ScheduleEvent` `slack`, `github` with `ask`, `linear`, `google`); the
 * core makes it from the bot's page (`BotsRequest` `connect`) and the bot answers with `momo_bot reply`.
 *
 * What a connector needs that is not a routine lives in the core (`routines/accounts/bot_connectors.rs`): a Slack
 * app's bot token, app-level token and signing secret, a Telegram or Discord bot token, a Google sign-in's client secret and refresh token, each in the
 * core's secret vault and never sent back to a window, an agent or a log. Linear uses a Settings › Trackers account; GitHub
 * the person's own `gh`.
 */
import type { Bot } from "./bots";
import type { ConnectorAsker, Schedule, ScheduleEvent, SchedulesState } from "./schedules";

/** A schedule of this bot: runs in its folder or wakes one of its chats. */
export function isBotSchedule(bot: Bot, schedule: Schedule): boolean {
	const wake = schedule.wakeSession;
	if (wake !== undefined && (wake === bot.home || bot.sessions.includes(wake))) return true;
	// A paired device's fresh run in the folder is that device's; one that wakes the bot's chat is the bot's.
	return !schedule.device && schedule.cwd === bot.folder;
}

export const BOT_CONNECTOR_SERVICES = ["slack", "github", "linear", "google", "telegram", "discord"] as const;
export type BotConnectorService = (typeof BOT_CONNECTOR_SERVICES)[number];

/** A Slack app the owner made for a bot and installed in a workspace. */
export interface SlackApp {
	id: string;
	/** The workspace's name, as Slack's `auth.test` said it. */
	team: string;
	teamId: string;
	/** The app's bot user (`<@U…>` mentions it). */
	botUserId: string;
	/** An app-level token is kept: its events come over Socket Mode, with no public address. */
	socketMode: boolean;
	/** A signing secret is kept: its events may also come to `POST /hooks/<id>`. */
	signingSecret: boolean;
	/** A kept token cannot be read this run without macOS asking for the login password: enter it again. */
	needsReentry: boolean;
}

/**
 * A Google account the owner signed in to for bots, through their own Google app (a Desktop OAuth client made in
 * Google Cloud; Orca `google-setup.md`): the calendar's events and Gmail are read with it.
 */
export interface GoogleAccount {
	id: string;
	email: string;
	/** A kept token cannot be read this run without macOS asking for the login password: sign in again. */
	needsReentry: boolean;
}

export type MessengerService = "telegram" | "discord";
export interface BotConnectorsState {
	messengers?: { id: string; service: MessengerService; botUserId: string; needsReentry: boolean }[];
	slack: SlackApp[];
	google: GoogleAccount[];
	/** The account that the host just imported. Absent on cancel and on an ordinary list. */
	importedId?: string;
}

/** An email routine's account that is a Google sign-in for bots (`google:<email>`): Gmail over IMAP with OAuth. */
export const GMAIL_ACCOUNT = "google:";

export type BotConnectorsRequest =
	| { action: "list" }
	| { action: "importMessenger"; service: MessengerService }
	| { action: "removeMessenger"; id: string }
	| { action: "importSlack"; mode: "socket" | "url"; id?: string }
	| { action: "importLinear" }
	| { action: "removeSlack"; id: string }
	/** Sign in with a desktop client chosen in the host's native picker, or with the saved client. */
	| { action: "signInGoogle"; id?: string }
	/** Ends the sign-in under way. */
	| { action: "cancelGoogle" }
	| { action: "removeGoogle"; id: string };

/** The requests that choose a credential file. */
export type BotConnectorImport = Extract<
	BotConnectorsRequest,
	{ action: "importSlack" | "importLinear" | "importMessenger" | "signInGoogle" }
>;

export interface BotConnectorsApi {
	command(request: BotConnectorsRequest): Promise<BotConnectorsState>;
	/**
	 * An import for a bot of paired computer `device`: the file is chosen (and Google signed in to) on this computer, and
	 * that computer checks and keeps it. Null when cancelled.
	 */
	importOn(device: string, request: BotConnectorImport): Promise<BotConnectorsState | null>;
}

/** Who may ask through a connector: `*` is anyone. */
export const ANYONE = "*";

/** A connector of a bot, as its routine holds it. */
export type BotConnector =
	| { service: "telegram"; schedule: Schedule; account: string; from: string[] }
	| { service: "discord"; schedule: Schedule; account: string; channel: string; from: string[] }
	| { service: "slack"; schedule: Schedule; account: string; from: string[] }
	| { service: "github"; schedule: Schedule; repo: string; handle: string; from: string[] }
	| { service: "linear"; schedule: Schedule; account: string; handle: string; from: string[] }
	| { service: "google"; schedule: Schedule; account: string; leadMinutes: number }
	| { service: "gmail"; schedule: Schedule; account: string; from?: string };

/** The connector a schedule is, by its event; null for any other schedule. */
export function connectorOf(schedule: Schedule): BotConnector | null {
	const frequency = schedule.frequency;
	if (frequency.kind !== "event") return null;
	const event: ScheduleEvent = frequency.event;
	switch (event.source) {
		case "telegram":
			return { service: "telegram", schedule, account: event.account, from: event.from };
		case "discord":
			return { service: "discord", schedule, account: event.account, channel: event.channel, from: event.from };
		case "slack":
			return { service: "slack", schedule, account: event.account, from: event.from };
		case "github":
			return event.ask
				? { service: "github", schedule, repo: event.repo, handle: event.ask, from: event.from ?? [ANYONE] }
				: null;
		case "linear":
			return { service: "linear", schedule, account: event.account, handle: event.handle, from: event.from };
		case "google":
			return { service: "google", schedule, account: event.account, leadMinutes: event.leadMinutes };
		case "email":
			return event.account.startsWith(GMAIL_ACCOUNT)
				? {
						service: "gmail",
						schedule,
						account: event.account.slice(GMAIL_ACCOUNT.length),
						...(event.from ? { from: event.from } : {}),
					}
				: null;
		default:
			return null;
	}
}

/** Someone waiting for the owner to let them ask through one of the bot's connectors. */
export interface WaitingAsker {
	connector: Extract<BotConnector, { from: string[] }>;
	asker: ConnectorAsker;
}

/**
 * The access asks of these schedules still waiting on the owner (Orca's Request access, `bot-access-request.ts`): not
 * declined, and not let in since (a person the connector now lists, or a connector open to anyone), newest first.
 */
export function waitingAskers(schedules: readonly Schedule[], asking: SchedulesState["asking"]): WaitingAsker[] {
	const waiting: WaitingAsker[] = [];
	for (const schedule of schedules) {
		const connector = connectorOf(schedule);
		if (!connector || connector.service === "google" || connector.service === "gmail") continue;
		const from = connector.from.map(person => person.trim().toLowerCase());
		if (from.includes(ANYONE)) continue;
		for (const asker of asking?.[schedule.id] ?? []) {
			if (asker.declined || from.includes(asker.person.toLowerCase())) continue;
			waiting.push({ connector, asker });
		}
	}
	return waiting.toSorted((a, b) => Date.parse(b.asker.at) - Date.parse(a.asker.at));
}
