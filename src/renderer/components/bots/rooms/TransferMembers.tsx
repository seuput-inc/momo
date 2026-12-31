/** Explicit choices for one destination. A name is never an identity or an automatic match. */
import type { Bot, Room } from "../../../../shared/bots";
import { useT } from "../../../lib/i18n";
import { holdsBot, roomKey, roomMembers } from "../../../lib/rooms";
import { Badge, InlineNotice, SectionLabel, Select } from "../../common";
import { BotAvatar } from "../BotAvatar";

export type Matches = ReadonlyMap<string, string>;
const MOVE = "move";
const KEEP = "keep";
const mapped = (id: string) => `map:${id}`;

export function matchMembers(
	room: Room,
	destination: string | undefined,
	choices: Matches,
	bots: readonly Bot[],
	rooms: readonly Room[] | undefined,
) {
	const current = roomMembers(room, bots);
	const targets = bots.filter(bot => bot.device === destination);
	// The local owner's roster includes cached paired bots even while offline.
	// Without that roster, an unresolved id must still block the preview.
	const members = !room.device && room.roster ? current.map(member => member.id) : room.members;
	return members.map(id => {
		const source = current.find(bot => bot.id === id);
		const fixed = source?.bot && source.device === destination;
		const value = fixed ? KEEP : (choices.get(id) ?? "");
		const moving = value === MOVE && !!source?.bot && !source.device && !!destination;
		const next =
			moving && source?.bot
				? { ...source.bot, device: destination }
				: value === KEEP
					? source?.bot
					: source?.bot && targets.find(bot => mapped(bot.id) === value);
		const role = !!next && !moving && !fixed && next !== source?.bot && holdsBot(room, next);
		const conflict =
			next && !moving && !role
				? rooms?.find(other => roomKey(other) !== roomKey(room) && holdsBot(other, next))
				: undefined;
		return {
			id,
			moving,
			source,
			value,
			next,
			conflict,
			targets,
			fixed,
			role,
			remote: next && next.device !== destination,
		};
	});
}

export function TransferMembers({
	rows,
	deviceName,
	onPick,
	duplicate,
}: {
	rows: ReturnType<typeof matchMembers>;
	deviceName: (id?: string) => string;
	onPick: (id: string, value: string) => void;
	duplicate: boolean;
}) {
	const t = useT();
	const label = (bot: Bot) => [bot.name, bot.id, bot.paused && t("bots.row.paused")].filter(Boolean).join(" · ");
	return (
		<section>
			<SectionLabel count={rows.length}>{t("bots.move.map")}</SectionLabel>
			{rows.map(({ id, source, value, next, conflict, targets, fixed, remote }) => {
				const from = deviceName(source?.device);
				return (
					<div
						className="grid items-center gap-1.5 border-b border-(--sc-line) py-2 sm:grid-cols-[minmax(0,2fr)_minmax(0,3fr)]"
						key={id}
					>
						<div className="flex min-w-0 items-center gap-2">
							{source && <BotAvatar bot={source} size={24} mark={source.bot?.paused ? "paused" : null} />}
							<div className="min-w-0">
								<div className="flex flex-wrap items-center gap-1 font-medium">
									{source?.name ?? id}
									{source?.bot?.paused && <Badge size="xs">{t("bots.row.paused")}</Badge>}
								</div>
								<p className="text-sc-xs text-(--sc-text-muted)">
									{from} · {id}
								</p>
							</div>
						</div>
						<div className="min-w-0">
							{fixed ? (
								<span className="text-sc-sm text-(--sc-text-secondary)">{t("bots.move.stay")}</span>
							) : (
								<Select
									aria-label={t("bots.move.match", { name: source?.name ?? id, id })}
									controlSize="sm"
									data-match={id}
									disabled={!source?.bot}
									value={next ? value : ""}
									onChange={event => onPick(id, event.target.value)}
									options={[
										{ value: "", label: t("bots.move.pick") },
										{ value: KEEP, label: t("bots.move.keep", { device: from }) },
										...(!source?.device ? [{ value: MOVE, label: t("bots.move.withBot") }] : []),
										...targets.map(bot => ({
											value: mapped(bot.id),
											label: rows.some(r => r.fixed && r.id === bot.id)
												? t("bots.move.role", { bot: label(bot) })
												: label(bot),
										})),
									]}
								/>
							)}
							{remote && (
								<Badge size="xs" className="mt-1">
									{t("bots.move.remote")}
								</Badge>
							)}
							{conflict && <Conflict room={conflict} />}
						</div>
					</div>
				);
			})}
			{rows.some(row => row.role) && <InlineNotice tone="info" title={t("bots.move.roleHint")} />}
			{duplicate && <InlineNotice tone="danger" live title={t("bots.move.duplicate")} />}
		</section>
	);
}

type Row = ReturnType<typeof matchMembers>[number];
function Conflict({ room }: { room: Room }) {
	const t = useT();
	return (
		<p className="mt-1 text-sc-xs text-(--sc-warning)">
			{t("bots.move.other", { room: `${room.name} · ${room.id}` })}
		</p>
	);
}

export function ReviewedMembers({
	rows,
	deviceName,
	leader,
}: {
	rows: Row[];
	deviceName: (id?: string) => string;
	leader: string;
}) {
	const t = useT();
	return (
		<section>
			<SectionLabel count={rows.length}>{t("bots.groups.members")}</SectionLabel>
			{rows.map(({ id, source, next, remote, conflict, role, moving }) => (
				<div className="border-b border-(--sc-line) py-2" key={id}>
					<div className="flex flex-wrap items-center gap-1.5">
						{next && (
							<BotAvatar bot={next} size={20} mark={source?.bot?.paused || next.paused ? "paused" : null} />
						)}
						<span className="font-medium">
							{source?.name ?? id} · {id}
						</span>
						{next && !moving && next !== source?.bot && (
							<span>
								→ {next.name} · {next.id}
							</span>
						)}
						{moving && <Badge size="xs">{t("bots.move.withBot")}</Badge>}
						{role && <Badge size="xs">{t("bots.move.roleBadge")}</Badge>}
						{!role && next?.id === leader && (
							<Badge variant="accent" size="xs">
								{t("bots.move.lead")}
							</Badge>
						)}
						{remote && <Badge size="xs">{t("bots.move.remote")}</Badge>}
						{(source?.bot?.paused || next?.paused) && <Badge size="xs">{t("bots.row.paused")}</Badge>}
					</div>
					<p className="text-sc-xs text-(--sc-text-muted)">
						{deviceName(source?.device)}
						{source?.device !== next?.device && ` → ${deviceName(next?.device)}`}
					</p>
					{conflict && <Conflict room={conflict} />}
				</div>
			))}
		</section>
	);
}
