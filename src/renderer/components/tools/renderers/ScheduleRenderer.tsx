/**
 * `momo_schedule` in the transcript (direct or as `write xd://momo_schedule`): a create or update reads as one
 * line, "Schedule saved: <name> · <when>" with when told from its arguments; a run "Run started"; a cancel "Schedule
 * cancelled". A create or update that makes a webhook routine adds a card with the hook's URL path (from the answer's
 * webhook line) and Copy URL. The key the answer carries is never shown or copied here: Settings › Schedules has it.
 * Any other action, and every failure, keeps the generic view.
 */
import { CalendarClock, Webhook } from "lucide-react";
import {
	GITHUB_EVENT_KINDS,
	type ScheduleEvent,
	type ScheduleFrequency,
	SESSION_EVENT_KINDS,
} from "../../../../shared/schedules";
import { useBotFolderName } from "../../../lib/bot-folder-name";
import { resultText } from "../../../lib/format";
import { useT } from "../../../lib/i18n";
import { frequencySummary, webhookUrl } from "../../../lib/schedule-text";
import { useFocusedTabDevice, usePairedHosts } from "../../../stores/remote";
import { CopyButton } from "../../common";
import type { ToolRendererProps } from "../ToolCard";
import { GenericRenderer } from "./GenericRenderer";
import { asArray, asNumber, asRecord, asString, asTrimmedString, effectiveResult, ToolHeader } from "./tool-frame";

const nonBlank = (value: unknown): string | undefined => (asTrimmedString(value) ? asString(value) : undefined);

/** The known kinds an agent's `events` names; anything else is left out. */
function kindsOf<K extends string>(value: unknown, allowed: readonly K[]): K[] {
	return asArray(value).filter((kind): kind is K => allowed.includes(kind as K));
}

/** The trigger an agent's `on` names, as the shared event shape (enough of it to say in words). */
function eventOf(on: Record<string, unknown>): ScheduleEvent | null {
	switch (on.source) {
		case "webhook":
			return { source: "webhook", key: "" };
		case "github": {
			const from = asString(on.from)
				?.split(",")
				.map(login => login.trim());
			const label = nonBlank(on.label);
			const contains = nonBlank(on.contains);
			return {
				source: "github",
				repo: nonBlank(on.repo) ?? "",
				events: kindsOf(on.events, GITHUB_EVENT_KINDS),
				...(from?.length ? { from } : {}),
				...(label ? { label } : {}),
				...(contains ? { contains } : {}),
			};
		}
		case "files":
			return { source: "files", path: nonBlank(on.path) ?? "" };
		case "git":
			return { source: "git", repo: nonBlank(on.repo) ?? "", branch: nonBlank(on.branch) ?? "" };
		case "session":
			return { source: "session", events: kindsOf(on.events, SESSION_EVENT_KINDS), folder: nonBlank(on.folder) };
		case "email":
			return {
				source: "email",
				account: nonBlank(on.account) ?? "",
				from: nonBlank(on.from),
				subject: nonBlank(on.subject),
				to: nonBlank(on.to),
			};
		case "calendar":
			return {
				source: "calendar",
				url: nonBlank(on.url) ?? "",
				leadMinutes: asNumber(on.lead_minutes) ?? 10,
			};
		default:
			return null;
	}
}

/** When the call says the schedule starts, in the UI language; "" when its arguments name no start. */
function whenOf(
	args: Record<string, unknown>,
	inMinutes: (count: number) => string,
	botName: (path: string) => string | undefined,
): string {
	const on = asRecord(args.on);
	const event = on ? eventOf(on) : null;
	const by = nonBlank(args.by);
	const every = asNumber(args.every_minutes);
	const dailyAt = nonBlank(args.daily_at);
	const cron = nonBlank(args.cron);
	const at = nonBlank(args.at);
	const frequency: ScheduleFrequency | null = event
		? { kind: "event", event, ...(by ? { by } : {}) }
		: every !== undefined
			? { kind: "interval", minutes: every }
			: dailyAt
				? {
						kind: "daily",
						time: dailyAt,
						days: asArray(args.days).filter((day): day is number => typeof day === "number"),
					}
				: cron
					? { kind: "cron", expr: cron }
					: at
						? { kind: "once", at }
						: null;
	if (frequency) return frequencySummary(frequency, botName);
	const minutes = asNumber(args.in_minutes);
	return minutes !== undefined ? inMinutes(minutes) : "";
}

/** A saved call uses the caller's device unless it named one. Match schedule.rs and resolve.rs for display only. */
function useScheduleDevice(args: Record<string, unknown>) {
	const focused = useFocusedTabDevice();
	const hosts = usePairedHosts();
	const target = nonBlank(args.target);
	if (target === "self" || target?.startsWith("bot:")) return undefined;
	const device = nonBlank(args.device);
	if (!device) return focused;
	const name = device.toLowerCase();
	if (name === "local" || name === "this computer") return undefined;
	if (hosts.some(host => host.deviceId === device)) return device;
	const matches = hosts.filter(host => host.name.toLowerCase().includes(name));
	const exact = matches.find(host => host.name.toLowerCase() === name);
	return exact?.deviceId ?? (matches.length === 1 ? matches[0].deviceId : device);
}

export function ScheduleRenderer(props: ToolRendererProps) {
	const { args, isError } = props;
	const t = useT();
	const nameOfBot = useBotFolderName();
	const device = useScheduleDevice(args);
	const action = args.action;
	if (isError || (action !== "create" && action !== "update" && action !== "run" && action !== "cancel"))
		return <GenericRenderer {...props} />;
	if (action === "run" || action === "cancel") {
		return (
			<ToolHeader className="font-sans text-(--sc-text)" data-tool-schedule={action}>
				<CalendarClock className="size-(--sc-icon-sm) shrink-0 text-(--sc-text-muted)" />
				{action === "run" ? t("tools.schedule.run") : t("tools.schedule.cancel")}
			</ToolHeader>
		);
	}
	const when = whenOf(
		args,
		count => t("tools.schedule.inMinutes", { count }),
		path => nameOfBot(path, device),
	);
	const hook = /POST \/hooks\/([A-Za-z0-9_-]+)/.exec(resultText(effectiveResult(props)))?.[1];
	return (
		<div className="flex flex-col gap-1.5" data-tool-schedule={action}>
			<ToolHeader className="min-w-0 font-sans text-(--sc-text)">
				<CalendarClock className="size-(--sc-icon-sm) shrink-0 text-(--sc-text-muted)" />
				<span className="min-w-0 truncate">
					{t("tools.schedule.saved", { name: nonBlank(args.name) ?? "", when }).replace(/ · $/, "")}
				</span>
			</ToolHeader>
			{hook && (
				<div
					className="flex min-w-0 items-center gap-1.5 rounded border border-(--sc-line) px-2 py-1 text-omp-sm"
					data-tool-schedule-webhook
				>
					<Webhook className="size-(--sc-icon-sm) shrink-0 text-(--sc-text-muted)" />
					<span className="shrink-0 text-(--sc-text-muted)">{t("tools.schedule.webhook")}</span>
					<code className="min-w-0 flex-1 truncate font-mono text-(--sc-text)">/hooks/{hook}</code>
					<CopyButton label={t("tools.schedule.copyUrl")} text={webhookUrl(hook)} />
				</div>
			)}
		</div>
	);
}
