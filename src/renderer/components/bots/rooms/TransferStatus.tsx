import { useState } from "react";
import type { RoomTransferPlan } from "../../../../shared/bots";
import { useT } from "../../../lib/i18n";
import { useBotsStore } from "../../../stores/bots";
import { Button, Checkbox, InlineNotice, Modal, Select } from "../../common";

/** Status checks are reads. Only an explicit choice for the current operation can request recovery. */
export function TransferStatus({
	name,
	stage,
	saved,
	error,
	busy,
	onCheck,
	canResume = true,
	onRecover,
	onClose,
}: {
	name: string;
	stage?: string;
	saved?: RoomTransferPlan;
	error?: string;
	busy: boolean;
	onCheck?: () => void;
	canResume?: boolean;
	onRecover?: (step: "resume" | "abort") => void;
	onClose: () => void;
}) {
	const t = useT();
	const bots = useBotsStore(s => s.state.bots);
	const member = (id: string) => {
		const matches = bots.filter(bot => bot.id === id);
		return matches.length === 1 ? `${matches[0].name} · ${id}` : id;
	};
	const [step, choose] = useState<"resume" | "abort">("resume");
	const [ack, setAck] = useState(false);
	const blocked = step === "resume" && !canResume;
	return (
		<Modal
			open
			title={t("bots.move.title")}
			onClose={onClose}
			footer={
				<>
					<Button variant="ghost" onClick={onClose}>
						{t("common.close")}
					</Button>
					{onCheck && (
						<Button
							disabled={busy}
							onClick={() => {
								setAck(false);
								onCheck();
							}}
						>
							{t("bots.move.check")}
						</Button>
					)}
					{onRecover && (
						<Button
							variant="primary"
							disabled={busy || !ack || blocked}
							onClick={() => {
								if (!busy && ack && !blocked) {
									setAck(false);
									onRecover(step);
								}
							}}
						>
							{t(step === "resume" ? "bots.move.resume" : "bots.move.abort")}
						</Button>
					)}
				</>
			}
		>
			<div className="space-y-2 text-sc-sm [overflow-wrap:anywhere]">
				<p className="font-medium">{name}</p>
				<InlineNotice
					live
					tone={error ? "warning" : busy ? "pending" : "info"}
					title={stage ?? t("bots.move.uncertain")}
					detail={error}
				/>
				{saved && (
					<>
						<p>
							{t("bots.move.target")} · {saved.target}
						</p>
						<ul>
							{Object.entries(saved.mapping).map(([from, to]) => (
								<li key={from}>
									{member(from)} {saved.moveBots?.includes(from) && t("bots.move.withBot")}
									{saved.roles && Object.hasOwn(saved.roles, from)
										? ` → ${t("bots.move.role", { bot: member(saved.roles[from]) })}`
										: from === to
											? ""
											: ` → ${member(to)}`}
								</li>
							))}
						</ul>
						<p>
							{t("bots.move.leader")} · {member(saved.leader)}
						</p>
						{!!saved.paused?.length && (
							<p>
								{t("bots.move.pausedMembers")} · {saved.paused.map(member).join(", ")}
							</p>
						)}
						{!!saved.release.length && (
							<p>
								{t("bots.move.release")} · {saved.release.join(", ")}
							</p>
						)}
						{!busy && !onRecover && <InlineNotice tone="warning" title={t("bots.move.unavailable")} />}
					</>
				)}
				{onRecover && (
					<Select
						label={t("bots.move.recoveryChoice")}
						value={step}
						data-recovery-step
						onChange={e => {
							choose(e.target.value === "abort" ? "abort" : "resume");
							setAck(false);
						}}
						options={[
							{ value: "resume", label: t("bots.move.resume") },
							{ value: "abort", label: t("bots.move.abort") },
						]}
						hint={t("bots.move.abortHint")}
					/>
				)}
				{onRecover && blocked && <InlineNotice tone="warning" title={t("bots.move.noPause")} />}
				{onRecover && !blocked && (
					<label className="flex items-start gap-2">
						<Checkbox checked={ack} disabled={busy} onChange={e => setAck(e.target.checked)} />
						{t("bots.move.recoverAck")}
					</label>
				)}
			</div>
		</Modal>
	);
}
