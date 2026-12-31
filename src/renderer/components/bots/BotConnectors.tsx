/**
 * A bot's connectors (orca-bots-connectors; Orca's `settings/bots/BotConnectorsSection.tsx:89-185`,
 * `BotConnectorRow.tsx:133-194`, `AddConnectorDialog.tsx:17-76`, `apps/bot-app-catalog.ts:84-93`, `ConnectorTryIt.tsx`,
 * `BotHowToAsk.tsx` and the per-service setup flows under `bots/{slack,github,linear}/`, `google-setup.md`), on a
 * local route: the person's own Slack app, `gh`, Linear key and Google app, never Orca Cloud or Composio.
 *
 * - `BotConnectorsSection` (FS79): the bot page's Connectors, one row per connector (its routine, `connectorOf`) with
 *   how to ask it and who may; Add opens the dialog.
 * - `ConnectorDialog` (C2-45 "Add to <bot>", the setup sheets, FK-B33 who can ask, FK-B54 Try it): pick a service,
 *   then its setup in place (one dialog, never a second over it); saving makes or changes the routine
 *   (`BotsRequest` `connect`) and ends on the Try it line.
 * - `ConnectorOfferCard` (FM64): the card a bot's `momo_bot offer_connector` leaves in its chat, whose button opens the
 *   dialog on that service.
 */
import {
	CalendarDays,
	GitPullRequest,
	Hash,
	ListChecks,
	type LucideIcon,
	Mail,
	MessagesSquare,
	Plus,
	Send,
	Trash2,
} from "lucide-react";
import { type ReactNode, useEffect, useState } from "react";
import {
	ANYONE,
	BOT_CONNECTOR_SERVICES,
	type BotConnector,
	type BotConnectorImport,
	type BotConnectorService,
	type BotConnectorsState,
	connectorOf,
	GMAIL_ACCOUNT,
	isBotSchedule,
	type MessengerService,
} from "../../../shared/bot-connectors";
import type { Bot } from "../../../shared/bots";
import { type ScheduleEvent, scheduleEventProblem } from "../../../shared/schedules";
import type { TrackersState } from "../../../shared/trackers";
import { useT } from "../../lib/i18n";
import { openExternal } from "../../lib/open-external";
import { webhookUrl } from "../../lib/schedule-text";
import { chromePlatform } from "../../lib/window-chrome";
import { useBotsStore } from "../../stores/bots";
import { useGithubAuthStore } from "../../stores/github-auth";
import { toast } from "../../stores/toast";
import {
	Banner,
	Button,
	Card,
	CopyButton,
	Input,
	ListRow,
	MenuButton,
	Modal,
	SectionLabel,
	SegmentedChoice,
	Select,
	SwitchField,
} from "../common";
import { useSchedulesOf } from "./bot-automations";
import { botHandle, GITHUB_ASK_EVENTS, slackManifest } from "./bot-connector-setup";
import { RowIcon, toastFailure, useBusy } from "./bot-kit";

const SLACK_APPS_URL = "https://api.slack.com/apps?new_app=1";
const GOOGLE_CLOUD_URL = "https://console.cloud.google.com/apis/credentials";

const ICONS: Record<BotConnector["service"], LucideIcon> = {
	telegram: Send,
	discord: MessagesSquare,
	slack: Hash,
	github: GitPullRequest,
	linear: ListChecks,
	google: CalendarDays,
	gmail: Mail,
};

/** The setup a connector is changed in: a bot's Gmail and its calendar share the Google one. */
function setupOf(connector: BotConnector): BotConnectorService {
	return connector.service === "gmail" ? "google" : connector.service;
}

/** Who may ask, as a comma list; `*` alone is anyone. */
function peopleOf(text: string): string[] {
	return [
		...new Set(
			text
				.split(",")
				.map(person => person.trim())
				.filter(Boolean),
		),
	];
}

/** Reads once (once `read` is on) what `load` answers; the setter takes a newer read. */
function useRead<T>(initial: T, load: (() => Promise<T>) | undefined, read = true): [T, (value: T) => void] {
	const [value, setValue] = useState(initial);
	// biome-ignore lint/correctness/useExhaustiveDependencies: one read per surface (and per `read` turning on)
	useEffect(() => {
		if (!read || !load) return;
		let live = true;
		load()
			.then(found => {
				if (live) setValue(found);
			})
			.catch(() => {});
		return () => {
			live = false;
		};
	}, [read]);
	return [value, setValue];
}

/** The saved accounts of the bot's computer, read once per surface (their tokens never come back). */
const useConnectorAccounts = (device: string | undefined) =>
	useRead<BotConnectorsState>(
		{ slack: [], google: [] },
		device
			? window.omp?.accountTarget?.(device).serviceAccounts?.connectors
			: typeof window.omp?.botConnectors?.command === "function"
				? () => window.omp.botConnectors.command({ action: "list" })
				: undefined,
	);

/** The Linear accounts of the bot's computer and the one chosen, read once `read` is on. */
const useTrackers = (device: string | undefined, read = true) =>
	useRead<TrackersState | null>(
		null,
		device
			? window.omp?.accountTarget?.(device).serviceAccounts?.trackers
			: typeof window.omp?.trackers?.command === "function"
				? () => window.omp.trackers.command({ action: "state" })
				: undefined,
		read,
	);

/** The connector's place in words: the Slack workspace, the repository, the Linear workspace. */
function placeOf(connector: BotConnector, apps: BotConnectorsState, trackers: TrackersState | null): string {
	switch (connector.service) {
		case "telegram":
		case "discord":
			return apps.messengers?.find(app => app.id === connector.account)?.botUserId ?? connector.account;
		case "slack":
			return apps.slack.find(app => app.id === connector.account)?.team ?? connector.account;
		case "github":
			return connector.repo;
		case "linear":
			return trackers?.accounts.find(account => account.id === connector.account)?.label ?? connector.account;
		case "google":
		case "gmail":
			return connector.account;
	}
}

/** How someone asks the bot through a connector (FK-B54's how-to-ask line). */
export function HowToAsk({ bot, connector }: { bot: Bot; connector: BotConnector }) {
	const t = useT();
	switch (connector.service) {
		case "telegram":
		case "discord":
			return <>{t(`bots.connectors.ask.${connector.service}`)}</>;
		case "slack":
			return <>{t("bots.connectors.ask.slack", { name: bot.name })}</>;
		case "github":
			return <>{t("bots.connectors.ask.github", { handle: connector.handle, repo: connector.repo })}</>;
		case "linear":
			return <>{t("bots.connectors.ask.linear", { handle: connector.handle })}</>;
		case "google":
			return <>{t("bots.connectors.ask.google", { name: bot.name, minutes: connector.leadMinutes })}</>;
		case "gmail":
			return <>{t("bots.connectors.ask.gmail", { name: bot.name, email: connector.account })}</>;
	}
}

function whoLabel(t: (key: string, params?: Record<string, number>) => string, connector: BotConnector): string {
	if (connector.service === "google") return "";
	if (connector.service === "gmail") return connector.from ?? "";
	if (connector.from.includes(ANYONE)) return t("bots.connectors.who.anyone");
	return connector.from.length === 1
		? connector.from[0] === "me"
			? t("bots.connectors.who.you")
			: connector.from[0]
		: t("bots.connectors.who.people", { count: connector.from.length });
}

export function BotConnectorsSection({ bot }: { bot: Bot }) {
	const t = useT();
	const schedules = useSchedulesOf(bot.device);
	const [apps, setApps] = useConnectorAccounts(bot.device);
	const [trackers, setTrackers] = useTrackers(bot.device);
	const command = useBotsStore(s => s.command);
	const [dialog, setDialog] = useState<{ service?: BotConnectorService; connector?: BotConnector } | null>(null);
	const connectors = schedules.schedules
		.filter(schedule => isBotSchedule(bot, schedule))
		.flatMap(schedule => connectorOf(schedule) ?? []);
	const add = (
		<Button data-bot-connectors-add icon={<Plus />} onClick={() => setDialog({})} size="sm" variant="ghost">
			{t("bots.connectors.add")}
		</Button>
	);
	return (
		<section className="flex flex-col gap-1" data-bot-connectors>
			<SectionLabel action={add}>{t("bots.connectors.title")}</SectionLabel>
			{connectors.map(connector => (
				<ListRow
					actions={
						<MenuButton
							icon={<Trash2 />}
							items={[
								{
									id: "edit",
									label: t("bots.connectors.edit"),
									onSelect: () => setDialog({ service: setupOf(connector), connector }),
								},
								{
									id: "remove",
									label: t("bots.connectors.remove"),
									danger: true,
									onSelect: () =>
										void command({
											action: "disconnect",
											id: bot.id,
											schedule: connector.schedule.id,
										}).catch(toastFailure(t("bots.connectors.saveFailed"))),
								},
							]}
							label={t("bots.connectors.menu")}
							size="sm"
							variant="ghost"
						/>
					}
					rowProps={{ "data-bot-connector": connector.service }}
					key={connector.schedule.id}
					leading={<RowIcon icon={ICONS[connector.service]} />}
					meta={connector.schedule.enabled ? whoLabel(t, connector) : t("bots.connectors.off")}
					onClick={() => setDialog({ service: setupOf(connector), connector })}
					size="sm"
					title={`${t(`bots.connectors.service.${connector.service}`)} · ${placeOf(connector, apps, trackers)}`}
				/>
			))}
			{dialog && (
				<ConnectorDialog
					apps={apps}
					bot={bot}
					connector={dialog.connector}
					onApps={setApps}
					onClose={() => setDialog(null)}
					onTrackers={setTrackers}
					service={dialog.service}
					trackers={trackers}
				/>
			)}
		</section>
	);
}

/** Where the setup is: picking the service, its form, or done with its Try it line. */
type Step = { kind: "pick" } | { kind: "setup"; service: BotConnectorService } | { kind: "done"; schedule: string };

/** What every setup sheet is handed: the bot, the connector it changes (none: a new one), Cancel and Done. */
interface SetupProps<S extends BotConnector["service"]> {
	bot: Bot;
	connector?: Extract<BotConnector, { service: S }>;
	onCancel: () => void;
	onDone: (schedule: string) => void;
}

export function ConnectorDialog({
	bot,
	service,
	connector,
	apps,
	trackers,
	onApps,
	onTrackers,
	onClose,
}: {
	bot: Bot;
	service?: BotConnectorService;
	connector?: BotConnector;
	apps: BotConnectorsState;
	trackers: TrackersState | null;
	onApps: (state: BotConnectorsState) => void;
	onTrackers: (state: TrackersState) => void;
	onClose: () => void;
}) {
	const t = useT();
	const [step, setStep] = useState<Step>(service ? { kind: "setup", service } : { kind: "pick" });
	const schedules = useSchedulesOf(bot.device);
	const done =
		step.kind === "done"
			? schedules.schedules.flatMap(schedule =>
					schedule.id === step.schedule ? (connectorOf(schedule) ?? []) : [],
				)[0]
			: undefined;
	const setup = { bot, onCancel: onClose, onDone: (schedule: string) => setStep({ kind: "done", schedule }) };
	return (
		<Modal
			footer={
				step.kind === "done" ? (
					<Button onClick={onClose} variant="primary">
						{t("bots.connectors.done")}
					</Button>
				) : undefined
			}
			onClose={onClose}
			open
			title={
				step.kind === "pick"
					? t("bots.connectors.addTitle", { name: bot.name })
					: step.kind === "setup"
						? t(`bots.connectors.setup.${step.service}`)
						: t("bots.connectors.tryIt")
			}
		>
			{!bot.home && <Banner variant="warning">{t("bots.connectors.needsHome", { name: bot.name })}</Banner>}
			{step.kind === "pick" && (
				<div className="flex flex-col gap-1" data-connector-catalog>
					{BOT_CONNECTOR_SERVICES.map(service => (
						<ListRow
							rowProps={{ "data-connector-pick": service }}
							description={t(`bots.connectors.catalog.${service}`)}
							key={service}
							leading={<RowIcon icon={ICONS[service]} />}
							onClick={() => setStep({ kind: "setup", service })}
							title={t(`bots.connectors.service.${service}`)}
						/>
					))}
				</div>
			)}
			{step.kind === "setup" && (step.service === "telegram" || step.service === "discord") && (
				<MessengerSetup
					{...setup}
					service={step.service}
					apps={apps}
					onApps={onApps}
					connector={connector?.service === step.service ? connector : undefined}
				/>
			)}
			{step.kind === "setup" && step.service === "slack" && (
				<SlackSetup
					{...setup}
					apps={apps}
					connector={connector?.service === "slack" ? connector : undefined}
					onApps={onApps}
				/>
			)}
			{step.kind === "setup" && step.service === "github" && (
				<GithubSetup {...setup} connector={connector?.service === "github" ? connector : undefined} />
			)}
			{step.kind === "setup" && step.service === "linear" && (
				<LinearSetup
					{...setup}
					connector={connector?.service === "linear" ? connector : undefined}
					onTrackers={onTrackers}
					trackers={trackers}
				/>
			)}
			{step.kind === "setup" && step.service === "google" && (
				<GoogleSetup
					{...setup}
					apps={apps}
					connector={connector?.service === "google" || connector?.service === "gmail" ? connector : undefined}
					onApps={onApps}
				/>
			)}
			{step.kind === "done" && done && <TryIt bot={bot} connector={done} />}
		</Modal>
	);
}

/** FK-B54: how to try the connector just made, and for a Slack app on a request URL, the path to paste. */
function TryIt({ bot, connector }: { bot: Bot; connector: BotConnector }) {
	const t = useT();
	return (
		<div className="flex flex-col gap-3" data-connector-try={connector.service}>
			<Card padding="md">
				<p className="text-sc-sm">
					<HowToAsk bot={bot} connector={connector} />
				</p>
			</Card>
			<Hint>{t(`bots.connectors.answers.${connector.service}`)}</Hint>
			{connector.service === "slack" && (
				<div className="flex min-w-0 items-center gap-2 text-sc-xs" data-connector-hook>
					<span className="shrink-0 text-(--sc-text-muted)">{t("bots.connectors.slack.hookPath")}</span>
					<code className="min-w-0 flex-1 truncate font-mono">/hooks/{connector.schedule.id}</code>
					<CopyButton
						label={t(bot.device ? "bots.connectors.slack.copyHookPath" : "bots.connectors.slack.copyHook")}
						text={bot.device ? `/hooks/${connector.schedule.id}` : webhookUrl(connector.schedule.id)}
					/>
				</div>
			)}
		</div>
	);
}

/**
 * Who may ask through a connector, as its setup holds it: anyone, or the people listed (`people`, a comma list: the
 * connector's own list, else `initial`); `listed` is that list read, `from` the list saved with `*` alone for anyone.
 */
function useWho(connector: { from: readonly string[] } | undefined, initial = "") {
	const [anyone, setAnyone] = useState(connector?.from.includes(ANYONE) ?? false);
	const [people, setPeople] = useState(connector?.from.filter(person => person !== ANYONE).join(", ") ?? initial);
	const listed = peopleOf(people);
	return { anyone, setAnyone, people, setPeople, listed, from: anyone ? [ANYONE] : listed };
}

/** Who may ask through a connector (FK-B33): the people listed, or anyone who can write there. */
function WhoCanAsk({ who, hint }: { who: ReturnType<typeof useWho>; hint: string }) {
	const t = useT();
	return (
		<div className="flex flex-col gap-2">
			<SwitchField
				checked={who.anyone}
				description={t("bots.connectors.who.anyoneHint")}
				label={t("bots.connectors.who.anyoneSwitch")}
				onCheckedChange={who.setAnyone}
			/>
			{!who.anyone && (
				<Input
					hint={hint}
					label={t("bots.connectors.who.title")}
					mono
					onChange={event => who.setPeople(event.target.value)}
					value={who.people}
				/>
			)}
		</div>
	);
}

/** One numbered step of a setup sheet. */
function SetupStep({ title, children }: { title: string; children: ReactNode }) {
	return (
		<section className="flex flex-col gap-2">
			<SectionLabel as="h4">{title}</SectionLabel>
			{children}
		</section>
	);
}

/** A setup sheet's muted line. */
function Hint({ children }: { children: ReactNode }) {
	return <p className="text-sc-md text-(--sc-text-muted)">{children}</p>;
}

/** Saves the routine (new, or `connector`'s in place) and answers its schedule id. */
async function connect(bot: Bot, on: ScheduleEvent, connector?: BotConnector): Promise<string | null> {
	const before = new Set(
		(await window.omp.schedules.command({ action: "get" }, bot.device)).schedules.map(schedule => schedule.id),
	);
	await useBotsStore.getState().command({
		action: "connect",
		id: bot.id,
		on,
		...(connector ? { schedule: connector.schedule.id } : {}),
	});
	if (connector) return connector.schedule.id;
	const after = await window.omp.schedules.command({ action: "get" }, bot.device);
	return after.schedules.find(schedule => !before.has(schedule.id))?.id ?? null;
}

/**
 * A setup's Cancel and Save. Save runs `save`, which answers the routine's schedule id (null when none was found,
 * undefined when nothing was saved); a save says so for `service` and ends on the Try it line.
 */
function SetupFooter({
	service,
	ready,
	onCancel,
	onDone,
	save,
}: {
	service: BotConnectorService;
	ready: boolean;
	onCancel: () => void;
	onDone: (schedule: string) => void;
	save: () => Promise<string | null | undefined>;
}) {
	const t = useT();
	const [saving, run] = useBusy();
	const onSave = () =>
		void run(async () => {
			const schedule = await save();
			if (schedule === undefined) return;
			toast({
				variant: "success",
				message: t("bots.connectors.saved", { service: t(`bots.connectors.service.${service}`) }),
			});
			if (schedule) onDone(schedule);
		}, t("bots.connectors.saveFailed"));
	return (
		<div className="flex justify-end gap-2">
			<Button onClick={onCancel} variant="ghost">
				{t("bots.connectors.cancel")}
			</Button>
			<Button disabled={!ready} loading={saving} onClick={onSave} variant="primary">
				{t("bots.connectors.save")}
			</Button>
		</div>
	);
}

/** A credential file is chosen in a computer's own window, for a paired computer's bot too: a phone is told where. */
const importsHere = () => chromePlatform() !== "web";

/** Chooses a credential file here for `bot`, kept by the bot's own computer. Null when a paired one's was cancelled. */
const importFor = (bot: Bot, request: BotConnectorImport): Promise<BotConnectorsState | null> =>
	bot.device ? window.omp.botConnectors.importOn(bot.device, request) : window.omp.botConnectors.command(request);

function CredentialFileButton({ onImport }: { onImport: () => Promise<void> }) {
	const t = useT();
	const [busy, run] = useBusy();
	if (!importsHere()) return <Banner variant="neutral">{t("bots.connectors.hostImport")}</Banner>;
	return (
		<Button
			disabled={busy}
			loading={busy}
			onClick={() => void run(onImport, t("bots.connectors.saveFailed"))}
			size="sm"
			variant="secondary"
		>
			{t("bots.connectors.chooseFile")}
		</Button>
	);
}

function MessengerSetup({
	bot,
	connector,
	apps,
	onApps,
	service,
	onCancel,
	onDone,
}: SetupProps<MessengerService> & {
	service: MessengerService;
	apps: BotConnectorsState;
	onApps: (state: BotConnectorsState) => void;
}) {
	const t = useT();
	const saved = apps.messengers?.filter(app => app.service === service) ?? [];
	const [account, setAccount] = useState(connector?.account ?? "");
	const [channel, setChannel] = useState(connector?.service === "discord" ? connector.channel : "");
	const [people, setPeople] = useState(connector?.from.join(", ") ?? "");
	const from = peopleOf(people);
	const kept = saved.find(app => app.id === account);
	const on: ScheduleEvent =
		service === "discord"
			? { source: service, account, channel: channel.trim(), from }
			: { source: service, account, from };
	const ready = Boolean(bot.home && kept && !kept.needsReentry && !scheduleEventProblem(on));
	return (
		<div className="flex flex-col gap-4" data-connector-setup={service}>
			<SetupStep title={t("bots.connectors.messenger.account")}>
				<Hint>{t(`bots.connectors.${service}.credential`)}</Hint>
				{saved.length > 0 && (
					<Select
						label={t("bots.connectors.messenger.botId")}
						value={account}
						onChange={event => setAccount(event.target.value)}
						options={[
							{ value: "", label: t("bots.connectors.messenger.choose") },
							...saved.map(app => ({ value: app.id, label: app.botUserId })),
						]}
					/>
				)}
				{kept?.needsReentry && <Banner variant="warning">{t("bots.connectors.messenger.reenter")}</Banner>}
				<CredentialFileButton
					onImport={async () => {
						const state = await importFor(bot, { action: "importMessenger", service });
						if (!state) return;
						onApps(state);
						if (state.importedId) setAccount(state.importedId);
					}}
				/>
			</SetupStep>
			{service === "discord" && (
				<Input
					label={t("bots.connectors.discord.channel")}
					hint={t("bots.connectors.discord.channelHint")}
					inputMode="numeric"
					mono
					value={channel}
					onChange={event => setChannel(event.target.value)}
				/>
			)}
			<Input
				label={t("bots.connectors.messenger.who")}
				hint={t("bots.connectors.messenger.whoHint")}
				mono
				value={people}
				onChange={event => setPeople(event.target.value)}
			/>
			<Hint>{t(`bots.connectors.answers.${service}`)}</Hint>
			<SetupFooter
				service={service}
				onCancel={onCancel}
				onDone={onDone}
				ready={ready}
				save={async () => (ready ? connect(bot, on, connector) : undefined)}
			/>
		</div>
	);
}

function SlackSetup({
	bot,
	connector,
	apps,
	onApps,
	onCancel,
	onDone,
}: SetupProps<"slack"> & { apps: BotConnectorsState; onApps: (state: BotConnectorsState) => void }) {
	const t = useT();
	const [account, setAccount] = useState(connector?.account ?? "");
	const kept = apps.slack.find(app => app.id === account);
	const [mode, setMode] = useState<"socket" | "url">(
		kept && !kept.socketMode && kept.signingSecret ? "url" : "socket",
	);
	const who = useWho(connector);
	const manifest = slackManifest(bot.name);
	const ready =
		Boolean(bot.home) &&
		who.from.length > 0 &&
		!kept?.needsReentry &&
		Boolean(mode === "socket" ? kept?.socketMode : kept?.signingSecret);
	return (
		<div className="flex flex-col gap-4" data-connector-setup="slack">
			<SegmentedChoice
				aria-label={t("bots.connectors.slack.mode")}
				onChange={setMode}
				optionAttr="data-slack-mode"
				options={[
					{ value: "socket", label: t("bots.connectors.slack.socket") },
					{ value: "url", label: t("bots.connectors.slack.url") },
				]}
				value={mode}
			/>
			<Hint>{mode === "socket" ? t("bots.connectors.slack.socketHint") : t("bots.connectors.slack.urlHint")}</Hint>
			<SetupStep title={t("bots.connectors.slack.step1")}>
				<Card padding="sm" surface="code">
					<pre className="max-h-40 overflow-auto font-mono text-sc-xs" data-slack-manifest>
						{manifest}
					</pre>
				</Card>
				<div className="flex gap-2">
					<CopyButton label={t("bots.connectors.slack.copyManifest")} text={manifest} />
					<Button onClick={() => openExternal(SLACK_APPS_URL)} size="sm" variant="secondary">
						{t("bots.connectors.slack.open")}
					</Button>
				</div>
			</SetupStep>
			<SetupStep title={t("bots.connectors.slack.step2")}>
				<Hint>{t(mode === "socket" ? "bots.connectors.slack.socketFile" : "bots.connectors.slack.urlFile")}</Hint>
				{apps.slack.length > 0 && (
					<Select
						label={t("bots.connectors.slack.workspace")}
						onChange={event => setAccount(event.target.value)}
						options={[
							...apps.slack.map(app => ({ value: app.id, label: app.team })),
							{ value: "", label: t("bots.connectors.slack.newApp") },
						]}
						value={account}
					/>
				)}
				<CredentialFileButton
					onImport={async () => {
						const state = await importFor(bot, {
							action: "importSlack",
							mode,
							...(kept ? { id: kept.id } : {}),
						});
						if (!state) return;
						onApps(state);
						if (state.importedId) setAccount(state.importedId);
					}}
				/>
			</SetupStep>
			<SetupStep title={t("bots.connectors.slack.step3")}>
				<WhoCanAsk hint={t("bots.connectors.who.slackHint")} who={who} />
			</SetupStep>
			<SetupFooter
				onCancel={onCancel}
				onDone={onDone}
				ready={ready}
				save={async () =>
					kept ? connect(bot, { source: "slack", account: kept.id, from: who.from }, connector) : undefined
				}
				service="slack"
			/>
		</div>
	);
}

function GithubSetup({ bot, connector, onCancel, onDone }: SetupProps<"github">) {
	const t = useT();
	// The sign-in kept here is this computer's; a paired host's bot answers with that computer's own.
	const login = useGithubAuthStore(s => (bot.device ? null : (s.state.status?.login ?? null)));
	const refresh = useGithubAuthStore(s => s.refresh);
	useEffect(() => {
		if (!bot.device) void refresh();
	}, [bot.device, refresh]);
	const [repo, setRepo] = useState(connector?.repo ?? "");
	const who = useWho(connector);
	const { setPeople } = who;
	useEffect(() => {
		if (!connector && login) setPeople(current => current || login);
	}, [connector, login, setPeople]);
	const handle = connector?.handle ?? botHandle(bot.name);
	const ready = Boolean(bot.home) && /^[\w.-]+\/[\w.-]+$/.test(repo.trim()) && (who.anyone || who.listed.length > 0);
	return (
		<div className="flex flex-col gap-4" data-connector-setup="github">
			<Input
				hint={t("bots.connectors.github.repoHint")}
				label={t("bots.connectors.github.repo")}
				mono
				onChange={event => setRepo(event.target.value)}
				placeholder="owner/name"
				value={repo}
			/>
			<WhoCanAsk hint={t("bots.connectors.who.githubHint")} who={who} />
			<Hint>
				{bot.device
					? t("bots.connectors.github.asHost", { handle })
					: t("bots.connectors.github.asYou", { login: login ?? "—", handle })}
			</Hint>
			<SetupFooter
				onCancel={onCancel}
				onDone={onDone}
				ready={ready}
				save={() =>
					connect(
						bot,
						{
							source: "github",
							repo: repo.trim(),
							events: [...GITHUB_ASK_EVENTS],
							ask: handle,
							...(who.anyone ? {} : { from: who.listed }),
						},
						connector,
					)
				}
				service="github"
			/>
		</div>
	);
}

function LinearSetup({
	bot,
	connector,
	trackers,
	onTrackers,
	onCancel,
	onDone,
}: SetupProps<"linear"> & { trackers: TrackersState | null; onTrackers: (state: TrackersState) => void }) {
	const t = useT();
	const accounts = (trackers?.accounts ?? []).filter(account => account.provider === "linear");
	const [selected, setAccount] = useState(connector?.account);
	const account = selected ?? trackers?.selected.linear;
	const accountId = accounts.find(known => known.id === account)?.id ?? accounts[0]?.id ?? "";
	const who = useWho(connector, "me");
	const handle = connector?.handle ?? botHandle(bot.name);
	const ready = Boolean(bot.home) && accountId !== "" && who.from.length > 0;
	return (
		<div className="flex flex-col gap-4" data-connector-setup="linear">
			{accounts.length > 0 ? (
				<Select
					label={t("bots.connectors.linear.account")}
					onChange={event => setAccount(event.target.value)}
					options={accounts.map(known => ({ value: known.id, label: known.label }))}
					value={accountId}
				/>
			) : (
				<>
					<Hint>{t("bots.connectors.linear.keyHint")}</Hint>
					<CredentialFileButton
						onImport={async () => {
							const state = await importFor(bot, { action: "importLinear" });
							if (!state?.importedId) return;
							setAccount(state.importedId);
							const trackers = bot.device
								? await window.omp.accountTarget?.(bot.device).serviceAccounts.trackers()
								: await window.omp.trackers.command({ action: "state" });
							if (trackers) onTrackers(trackers);
						}}
					/>
				</>
			)}
			<WhoCanAsk hint={t("bots.connectors.who.linearHint")} who={who} />
			<Hint>{t("bots.connectors.linear.asYou", { handle })}</Hint>
			<SetupFooter
				onCancel={onCancel}
				onDone={onDone}
				ready={ready}
				save={() => connect(bot, { source: "linear", account: accountId, handle, from: who.from }, connector)}
				service="linear"
			/>
		</div>
	);
}

/** Ends a Google sign-in waiting in the browser: its own answer says how it ended; after one that ended, main has none. */
const cancelGoogleSignIn = () => void window.omp.botConnectors.command({ action: "cancelGoogle" }).catch(() => {});

/**
 * Google (Orca `google-setup.md`, `google-scopes.ts:24-68`, `google-trigger-match.ts:173-199`): the person's own
 * Desktop OAuth client signs in from this computer's browser, for a paired computer's bot too; the bot is woken before
 * calendar events, by new Gmail, or both (each its own routine). Editing one changes only that one.
 */
function GoogleSetup({
	bot,
	connector,
	apps,
	onApps,
	onCancel,
	onDone,
}: SetupProps<"google" | "gmail"> & { apps: BotConnectorsState; onApps: (state: BotConnectorsState) => void }) {
	const t = useT();
	const [account, setAccount] = useState(connector?.account ?? apps.google[0]?.email ?? "");
	const [signingIn, runSignIn] = useBusy();
	const [calendar, setCalendar] = useState(connector ? connector.service === "google" : true);
	const [lead, setLead] = useState(String(connector?.service === "google" ? connector.leadMinutes : 10));
	const [gmail, setGmail] = useState(connector?.service === "gmail");
	const [gmailFrom, setGmailFrom] = useState(connector?.service === "gmail" ? (connector.from ?? "") : "");
	const kept = apps.google.find(known => known.email === account);
	const minutes = Number.parseInt(lead, 10);
	const elsewhere = !importsHere();
	const ready =
		Boolean(bot.home) &&
		Boolean(kept) &&
		!kept?.needsReentry &&
		(calendar || gmail) &&
		(!calendar || (minutes >= 0 && minutes <= 1440));
	const signIn = () =>
		void runSignIn(async () => {
			const state = await importFor(bot, { action: "signInGoogle" });
			if (!state) return;
			onApps(state);
			const signed = state.google.find(item => item.id === state.importedId);
			if (signed) setAccount(signed.email);
		}, t("bots.connectors.google.signInFailed"));
	// A sign-in still waiting in the browser when the sheet closes ends with it.
	useEffect(() => (signingIn ? cancelGoogleSignIn : undefined), [signingIn]);
	return (
		<div className="flex flex-col gap-4" data-connector-setup="google">
			{apps.google.length > 0 && (
				<Select
					label={t("bots.connectors.google.account")}
					onChange={event => setAccount(event.target.value)}
					options={[
						...apps.google.map(known => ({ value: known.email, label: known.email })),
						{ value: "", label: t("bots.connectors.google.another") },
					]}
					value={account}
				/>
			)}
			{(!kept || kept.needsReentry) && (
				<>
					{kept?.needsReentry && <Banner variant="warning">{t("bots.connectors.google.reentry")}</Banner>}
					{!kept && (
						<SetupStep title={t("bots.connectors.google.step1")}>
							<Hint>{t("bots.connectors.google.step1Hint")}</Hint>
							<div className="flex gap-2">
								<Button onClick={() => openExternal(GOOGLE_CLOUD_URL)} size="sm" variant="secondary">
									{t("bots.connectors.google.open")}
								</Button>
							</div>
							<Hint>{t("bots.connectors.google.clientFileHint")}</Hint>
						</SetupStep>
					)}
					<SetupStep title={t("bots.connectors.google.step2")}>
						<Hint>
							{t(
								elsewhere
									? "bots.connectors.hostImport"
									: signingIn
										? "bots.connectors.google.waiting"
										: "bots.connectors.google.signInHint",
							)}
						</Hint>
						<div className="flex gap-2">
							<Button disabled={elsewhere} loading={signingIn} onClick={signIn} size="sm" variant="primary">
								{t("bots.connectors.google.signIn")}
							</Button>
							{signingIn && (
								<Button onClick={cancelGoogleSignIn} size="sm" variant="ghost">
									{t("bots.connectors.cancel")}
								</Button>
							)}
						</div>
					</SetupStep>
				</>
			)}
			{kept && !kept.needsReentry && (
				<SetupStep title={t("bots.connectors.google.step3", { name: bot.name })}>
					{connector?.service !== "gmail" && (
						<>
							{!connector && (
								<SwitchField
									checked={calendar}
									description={t("bots.connectors.google.calendarHint")}
									label={t("bots.connectors.google.calendar")}
									onCheckedChange={setCalendar}
								/>
							)}
							{calendar && (
								<Input
									inputMode="numeric"
									label={t("bots.connectors.google.lead")}
									max={1440}
									min={0}
									onChange={event => setLead(event.target.value)}
									type="number"
									value={lead}
								/>
							)}
						</>
					)}
					{connector?.service !== "google" && (
						<>
							{!connector && (
								<SwitchField
									checked={gmail}
									description={t("bots.connectors.google.gmailHint")}
									label={t("bots.connectors.google.gmail")}
									onCheckedChange={setGmail}
								/>
							)}
							{gmail && (
								<Input
									hint={t("bots.connectors.google.gmailFromHint")}
									label={t("bots.connectors.google.gmailFrom")}
									onChange={event => setGmailFrom(event.target.value)}
									value={gmailFrom}
								/>
							)}
						</>
					)}
				</SetupStep>
			)}
			<SetupFooter
				onCancel={onCancel}
				onDone={onDone}
				ready={ready}
				save={async () => {
					let first: string | null = null;
					if (calendar)
						first = await connect(
							bot,
							{ source: "google", account, leadMinutes: minutes },
							connector?.service === "google" ? connector : undefined,
						);
					if (gmail) {
						const made = await connect(
							bot,
							{
								source: "email",
								account: `${GMAIL_ACCOUNT}${account}`,
								...(gmailFrom.trim() ? { from: gmailFrom.trim() } : {}),
							},
							connector?.service === "gmail" ? connector : undefined,
						);
						first ??= made;
					}
					return first;
				}}
				service="google"
			/>
		</div>
	);
}

/**
 * FM64: the card a bot's `momo_bot {"action":"offer_connector","service":…}` leaves in its chat; its button opens the
 * connector's setup for that bot, on this computer or a paired one.
 */
export function ConnectorOfferCard({ bot, service }: { bot: Bot; service: BotConnectorService }) {
	const t = useT();
	const [open, setOpen] = useState(false);
	const [apps, setApps] = useConnectorAccounts(bot.device);
	const [trackers, setTrackers] = useTrackers(bot.device, open);
	return (
		<Card className="flex items-center gap-3" data-connector-offer={service} padding="md">
			<RowIcon icon={ICONS[service]} />
			<div className="flex min-w-0 flex-1 flex-col">
				<span className="text-sc-sm font-medium">{t("bots.connectors.offer.title")}</span>
				<span className="text-sc-xs text-(--sc-text-muted)">{t(`bots.connectors.catalog.${service}`)}</span>
			</div>
			<Button onClick={() => setOpen(true)} size="sm" variant="primary">
				{t("bots.connectors.offer.connect", { service: t(`bots.connectors.service.${service}`) })}
			</Button>
			{open && (
				<ConnectorDialog
					apps={apps}
					bot={bot}
					onApps={setApps}
					onClose={() => setOpen(false)}
					onTrackers={setTrackers}
					service={service}
					trackers={trackers}
				/>
			)}
		</Card>
	);
}
