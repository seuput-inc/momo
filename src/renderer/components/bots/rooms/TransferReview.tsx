import { useState } from "react";
import type { Room, RoomTransferPlan, RoomTransferResult } from "../../../../shared/bots";
import { uiLocale } from "../../../lib/format";
import { useT } from "../../../lib/i18n";
import { Button, Checkbox, InlineNotice, Modal, SectionLabel } from "../../common";
import { type matchMembers, ReviewedMembers } from "./TransferMembers";

/** The host can send several attachment failures as lines of one blocker. */
function blockerText(t: ReturnType<typeof useT>, blockers: string[]) {
	return blockers
		.join("\n")
		.split("\n")
		.map(line => {
			const missing = /^(.+): a board attachment is missing or unavailable\.$/.exec(line);
			if (missing) return t("bots.move.attachmentMissing", { bot: missing[1] });
			const single = /^(.+): a board attachment exceeds (\d+) MiB\.$/.exec(line);
			if (single) return t("bots.move.attachmentTooLarge", { bot: single[1], limit: single[2] });
			const total = /^(.+): combined board attachments exceed (\d+) MiB\.$/.exec(line);
			if (total) return t("bots.move.attachmentsTooLarge", { bots: total[1], limit: total[2] });
			return line;
		})
		.join("\n");
}

/** Mounted for one preview only. Going back or getting a new plan discards every acknowledgement. */
export function TransferReview({
	room,
	rows,
	leader,
	target,
	deviceName,
	warnings,
	online,
	conversations,
	schedules,
	projects,
	blockers,
	onBack,
	onClose,
	onConfirm,
}: {
	room: Room;
	rows: ReturnType<typeof matchMembers>;
	leader: string;
	target: string;
	deviceName: (id?: string) => string;
	warnings: string[];
	online: boolean;
	blockers: string[];
	conversations?: RoomTransferResult["conversations"];
	schedules?: RoomTransferResult["schedules"];
	projects?: RoomTransferPlan["projects"];
	onBack: () => void;
	onClose: () => void;
	onConfirm: () => void;
}) {
	const t = useT();
	const [ack, setAck] = useState(false);
	const [switches, setSwitches] = useState(new Set<string>());
	const changes = rows.flatMap(({ next, conflict }) => (next && conflict ? [{ bot: next, room: conflict }] : []));
	const blocked = !online || blockers.length > 0;
	const ready = !blocked && ack && changes.every(({ bot }) => switches.has(bot.id));
	return (
		<Modal
			open
			title={t("bots.move.review")}
			onClose={onClose}
			footer={
				<>
					<Button data-dialog-autofocus="always" variant="ghost" onClick={onBack}>
						{t("bots.move.back")}
					</Button>
					{!blocked && (
						<Button
							variant="primary"
							disabled={!ready}
							onClick={() => {
								if (ready) onConfirm();
							}}
						>
							{t("bots.move.confirm")}
						</Button>
					)}
				</>
			}
		>
			<div className="flex flex-col gap-3 text-sc-sm [overflow-wrap:anywhere]">
				<div>
					<p className="font-medium">
						{room.name} · {room.id}
					</p>
					<p className="text-(--sc-text-muted)">
						{deviceName(room.device)} → {deviceName(target)} · {target}
					</p>
				</div>
				{blocked && (
					<InlineNotice
						live
						tone="danger"
						title={t("bots.move.blocked")}
						output={online ? blockerText(t, blockers) : t("bots.move.unavailable")}
					/>
				)}
				{warnings.length > 0 && <InlineNotice tone="warning" title={warnings.join(" ")} />}
				{rows.some(row => row.role) && <InlineNotice tone="info" title={t("bots.move.roleHint")} />}
				<p className="font-medium">
					{t("bots.move.rolesCount", { total: rows.length, active: rows.filter(row => !row.role).length })}
				</p>
				<ReviewedMembers rows={rows} leader={leader} deviceName={deviceName} />
				{conversations?.length ? (
					<section className="space-y-2">
						<SectionLabel>{t("bots.move.chats")}</SectionLabel>
						{conversations.map(({ bot, name, chats, homeReason }) => (
							<div key={bot}>
								<p className="font-medium">
									{name} · {bot}
								</p>
								{homeReason === "notSet" ? (
									<p>{t("bots.move.missingHome")}</p>
								) : (
									(homeReason === "unverified" || !chats.some(chat => chat.kind === "home")) && (
										<p>{t("bots.move.unverifiedHome")}</p>
									)
								)}
								<ul>
									{chats.map(chat => (
										<li key={chat.key}>
											{[
												chat.kind === "home"
													? t("bots.move.home")
													: chat.kind === "room"
														? t("bots.move.room")
														: t("bots.move.otherChat"),
												chat.provider === "claude_code"
													? "Claude Code"
													: chat.provider === "antigravity"
														? "Antigravity"
														: chat.provider,
												chat.open && t("bots.move.openChat"),
												chat.unavailable && t("bots.move.noAccess"),
												chat.key.slice(0, 8),
											]
												.filter(Boolean)
												.join(" · ")}
										</li>
									))}
								</ul>
							</div>
						))}
						{Object.entries(projects ?? {}).map(([source, destination]) => (
							<p key={source}>
								{source} → {destination ?? t("bots.move.disconnected")}
							</p>
						))}
						{!!schedules?.length && (
							<>
								<SectionLabel>{t("bots.move.scheduleNotice")}</SectionLabel>
								<ul>
									{schedules.map(s => (
										<li key={`${s.bot}:${s.id}`}>
											{s.bot} · {s.id} ·{" "}
											{s.nextMs === null ? "—" : new Date(s.nextMs).toLocaleString(uiLocale())}
										</li>
									))}
								</ul>
							</>
						)}
					</section>
				) : null}
				<section>
					<SectionLabel>{t("bots.move.preserve")}</SectionLabel>
					<p className="mt-1 text-(--sc-text-secondary)">{t("bots.move.kept")}</p>
				</section>
				{!blocked && (
					<>
						<p className="text-sc-xs text-(--sc-text-muted)">{t("bots.move.recoveryHint")}</p>
						{changes.length > 0 && (
							<section className="space-y-2">
								<SectionLabel>{t("bots.move.changes")}</SectionLabel>
								{changes.map(({ bot, room: other }) => (
									<label className="flex items-start gap-2" key={bot.id}>
										<Checkbox
											checked={switches.has(bot.id)}
											onChange={e => {
												const checked = new Set(switches);
												if (e.target.checked) checked.add(bot.id);
												else checked.delete(bot.id);
												setSwitches(checked);
											}}
										/>
										{t("bots.move.switch", {
											bot: `${bot.name} · ${bot.id}`,
											room: `${other.name} · ${other.id}`,
											group: `${room.name} · ${room.id}`,
										})}
									</label>
								))}
							</section>
						)}
						<label className="flex items-start gap-2">
							<Checkbox checked={ack} onChange={e => setAck(e.target.checked)} />
							{t("bots.move.ack")}
						</label>
					</>
				)}
			</div>
		</Modal>
	);
}
