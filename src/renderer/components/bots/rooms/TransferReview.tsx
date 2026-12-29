import { useState } from "react";
import type { Room } from "../../../../shared/bots";
import { useT } from "../../../lib/i18n";
import { Button, Checkbox, InlineNotice, Modal, SectionLabel } from "../../common";
import { type matchMembers, ReviewedMembers } from "./TransferMembers";

/** Mounted for one preview only. Going back or getting a new plan discards every acknowledgement. */
export function TransferReview({
	room,
	rows,
	leader,
	target,
	deviceName,
	kept,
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
	kept: string[];
	blockers: string[];
	onBack: () => void;
	onClose: () => void;
	onConfirm: () => void;
}) {
	const t = useT();
	const [ack, setAck] = useState(false);
	const [switches, setSwitches] = useState(new Set<string>());
	const changes = rows.flatMap(({ next, conflict }) => (next && conflict ? [{ bot: next, room: conflict }] : []));
	const blocked = blockers.length > 0;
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
						{deviceName(room.device)} → {deviceName(target)}
					</p>
				</div>
				{blocked && <InlineNotice live tone="danger" title={t("bots.move.blocked")} output={blockers.join("\n")} />}
				<ReviewedMembers rows={rows} leader={leader} deviceName={deviceName} />
				<section>
					<SectionLabel>{t("bots.move.preserve")}</SectionLabel>
					<p className="mt-1 text-(--sc-text-secondary)">{kept.join(" · ")}</p>
				</section>
				{!blocked && (
					<>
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
											group: room.name,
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
