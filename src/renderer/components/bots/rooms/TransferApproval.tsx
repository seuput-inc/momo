/** An agent can request a same-ID move. Role handoffs and membership changes still need individual consent. */
import { useRef, useState } from "react";
import type { RoomApproval } from "../../../../shared/bots";
import { uiLocale } from "../../../lib/format";
import { useT } from "../../../lib/i18n";
import { reloadBotFeeds, useBotsStore } from "../../../stores/bots";
import { useRemoteStore } from "../../../stores/remote";
import { toast, toastError } from "../../../stores/toast";
import { Button, InlineNotice, Modal, SectionLabel } from "../../common";
import { useBotDialogs } from "../bot-launch";
import { request } from "./room-transfer";

function complete(plan: RoomApproval) {
	const named = (value: string) => typeof value === "string" && value.trim().length > 0;
	if (
		plan.source !== "local" ||
		plan.target === "local" ||
		![plan.id, plan.name, plan.target, plan.token, plan.leader].every(named) ||
		!Number.isSafeInteger(plan.expiresAt) ||
		plan.expiresAt <= Date.now() ||
		typeof plan.ready !== "boolean" ||
		![
			plan.moveBots,
			plan.moving,
			plan.remoteMembers,
			plan.workers,
			plan.schedules,
			plan.warnings,
			plan.blockers,
			plan.paused,
		].every(Array.isArray)
	)
		return false;
	const members = [...plan.moving, ...plan.remoteMembers];
	return (
		members.every(
			member => member && named(member.name) && named(member.id) && plan.mapping?.[member.id] === member.id,
		) &&
		new Set(members.map(member => member.id)).size === members.length &&
		members.length === Object.keys(plan.mapping ?? {}).length &&
		Array.isArray(plan.release) &&
		!plan.release.length &&
		!Object.keys(plan.roles ?? {}).length &&
		Object.entries(plan.projects ?? {}).every(([from, to]) => named(from) && (to === null || named(to))) &&
		plan.moving.length === plan.moveBots.length &&
		plan.moving.every(bot => plan.moveBots.includes(bot.id)) &&
		plan.moveBots.includes(plan.leader) &&
		!plan.paused.includes(plan.leader) &&
		plan.remoteMembers.every(bot => named(bot.device)) &&
		plan.workers.every(
			worker =>
				worker &&
				plan.moveBots.includes(worker.bot) &&
				named(worker.item) &&
				!plan.paused.includes(worker.bot) &&
				Number.isSafeInteger(worker.number) &&
				Number.isSafeInteger(worker.generation) &&
				(worker.device === null || named(worker.device)),
		) &&
		plan.schedules.every(schedule => schedule && plan.moveBots.includes(schedule.bot) && named(schedule.id)) &&
		[...plan.warnings, ...plan.blockers].every(named)
	);
}

export function TransferApproval({
	plan,
	onStart,
	onFinish,
}: {
	plan: RoomApproval;
	onStart: () => void;
	onFinish: () => void;
}) {
	const t = useT();
	const [decision, setDecision] = useState<"approve" | "deny">();
	const busy = decision !== undefined;
	const submitted = useRef(false);
	const dialogOpen = useBotDialogs(s => s.dialog !== null);
	const local = useRemoteStore(s => s.state?.host?.name) || t("resources.thisDevice");
	const remote = useBotsStore(s => s.state.remote);
	const deviceName = (id: string | null) => {
		if (!id || id === "local") return local;
		const name = remote?.find(host => host.device === id)?.name;
		return name && name !== id ? `${name} · ${id}` : id;
	};
	if (dialogOpen || (!busy && !complete(plan))) return null;

	const canApprove = plan.ready && !plan.blockers.length && plan.expiresAt > Date.now();
	const decide = async (step: "approve" | "deny") => {
		if (submitted.current || (step === "approve" && (!canApprove || plan.expiresAt <= Date.now()))) return;
		submitted.current = true;
		setDecision(step);
		onStart();
		try {
			const { roomTransfer } = await request({ action: "roomTransfer", step, token: plan.token });
			if (step === "approve") {
				if (
					!roomTransfer ||
					roomTransfer.token !== plan.token ||
					roomTransfer.blockers.length ||
					!["moved", "pending"].includes(roomTransfer.phase)
				)
					throw Error(t("bots.move.uncertain"));
				const moved = roomTransfer.phase === "moved";
				toast({
					variant: moved ? "success" : "warning",
					message: moved ? t("bots.move.moved", { device: deviceName(plan.target) }) : t("bots.move.pending"),
					detail: roomTransfer.warnings.join("\n") || undefined,
				});
			}
		} catch (error) {
			toastError({ title: t(step === "approve" ? "bots.move.uncertain" : "bots.move.previewAgain"), error });
		} finally {
			onFinish();
			if (step === "approve") reloadBotFeeds();
		}
	};
	const deny = () => void decide("deny");
	const label = (id: string, name: string) =>
		[name, id, plan.leader === id && t("bots.move.lead"), plan.paused.includes(id) && t("bots.move.handoffPaused")]
			.filter(Boolean)
			.join(" · ");
	return (
		<Modal
			title={t("bots.move.agentRequest")}
			open
			onClose={deny}
			footer={
				<>
					<Button variant="ghost" data-dialog-autofocus="always" disabled={busy} onClick={deny}>
						{t("approval.deny")}
					</Button>
					{canApprove && (
						<Button variant="primary" disabled={busy} onClick={() => void decide("approve")}>
							{t("bots.move.approve")}
						</Button>
					)}
				</>
			}
		>
			<div className="space-y-3 text-sc-sm [overflow-wrap:anywhere]">
				<div>
					<p className="font-medium">
						{plan.name} · {plan.id}
					</p>
					<p>
						{local} → {deviceName(plan.target)}
					</p>
				</div>
				{busy ? (
					<InlineNotice
						live
						tone="pending"
						title={t(decision === "approve" ? "bots.move.progress" : "common.loading")}
					/>
				) : plan.blockers.length ? (
					<InlineNotice live tone="danger" title={t("bots.move.blocked")} output={plan.blockers.join("\n")} />
				) : (
					!plan.ready && <InlineNotice live tone="pending" title={t("bots.move.waiting")} />
				)}
				{plan.warnings.length > 0 && <InlineNotice tone="warning" title={plan.warnings.join(" ")} />}
				<section>
					<SectionLabel count={plan.moving.length}>{t("bots.move.movingBots")}</SectionLabel>
					{plan.moving.map(({ id, name }) => (
						<p key={id}>{label(id, name)}</p>
					))}
					{plan.remoteMembers.map(({ id, name, device }) => (
						<p key={id}>
							{label(id, name)} · {t("bots.move.keep", { device: deviceName(device) })}
						</p>
					))}
				</section>
				{plan.workers.length > 0 && (
					<section>
						<p>{t("bots.move.workerPause")}</p>
						{plan.workers.map(worker => (
							<p key={worker.item}>
								{t("bots.move.worker", {
									bot: plan.moving.find(bot => bot.id === worker.bot)?.name ?? worker.bot,
									number: worker.number,
									generation: worker.generation,
									device: deviceName(worker.device),
								})}
							</p>
						))}
					</section>
				)}
				{Object.entries(plan.projects ?? {}).map(([from, to]) => (
					<p key={from}>
						{from} → {to ?? t("bots.move.disconnected")}
					</p>
				))}
				{plan.schedules.length > 0 && (
					<section>
						<SectionLabel>{t("bots.move.scheduleNotice")}</SectionLabel>
						{plan.schedules.map(({ bot, id }) => (
							<p key={`${bot}:${id}`}>
								{bot} · {id}
							</p>
						))}
					</section>
				)}
				<section>
					<SectionLabel>{t("bots.move.preserve")}</SectionLabel>
					<p>{t("bots.move.kept")}</p>
				</section>
				<p className="text-sc-xs text-(--sc-text-muted)">
					{t("bots.move.recoveryHint")}{" "}
					{t("bots.move.expires", { time: new Date(plan.expiresAt).toLocaleTimeString(uiLocale()) })}
				</p>
			</div>
		</Modal>
	);
}
