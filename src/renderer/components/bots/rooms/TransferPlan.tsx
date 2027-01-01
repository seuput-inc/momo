import type { Room } from "../../../../shared/bots";
import { useT } from "../../../lib/i18n";
import { useBotsStore } from "../../../stores/bots";
import { Button, Checkbox, InlineNotice, Input, Modal, Select } from "../../common";
import { type Matches, matchMembers, TransferMembers } from "./TransferMembers";

export interface Draft {
	device: string;
	choices: Matches;
	projects?: Record<string, string | null>;
	leader: string;
}

type Device = { value: string; label: string; disabled?: boolean };

export function missingMember(rows: ReturnType<typeof matchMembers>, devices: Device[]) {
	return rows.some(
		({ source }) =>
			!source?.bot || (source.device && !devices.some(entry => entry.value === source.device && !entry.disabled)),
	);
}

export function TransferPlan({
	room,
	devices,
	draft,
	change,
	deviceName,
	onPreview,
	onBack,
	onClose,
	error,
	busy,
}: {
	room: Room;
	devices: Device[];
	draft: Draft;
	change: (next: Draft) => void;
	deviceName: (id?: string) => string;
	onPreview: (rows: ReturnType<typeof matchMembers>) => void;
	onBack: () => void;
	onClose: () => void;
	error?: string;
	busy: boolean;
}) {
	const t = useT();
	const { bots, rooms } = useBotsStore(s => s.state);
	const { device, choices, leader } = draft;
	const rows = matchMembers(room, device, choices, bots, rooms);
	const matched = rows.flatMap(row => (row.next && !row.role ? row.next : []));
	const roles = rows.filter(row => row.role);
	const unknownPause = rows.some(
		({ source, next }) =>
			(source?.bot && typeof source.bot.paused !== "boolean") || (next && typeof next.paused !== "boolean"),
	);
	const pauseMismatch = rows.some(row => row.next && row.source?.bot?.paused !== row.next.paused);
	const duplicate =
		new Set(matched.map(bot => bot.id)).size !== matched.length ||
		new Set(roles.map(row => row.next?.id)).size !== roles.length;
	const moving = rows.filter(r => r.moving);
	const mixed = moving.length > 0 && rows.some(r => r.next && r.next.id !== r.id);
	const eligible = matched.filter(
		bot =>
			(!moving.length || moving.some(row => row.id === bot.id)) &&
			bot.device === device &&
			!bot.paused &&
			!rows.some(row => row.next === bot && row.source?.bot?.paused),
	);
	const leaders = [...new Map(eligible.map(bot => [bot.id, bot])).values()];
	const target = devices.find(entry => entry.value === device && !entry.disabled);
	const missing = missingMember(rows, devices);
	const ready =
		target &&
		!missing &&
		!mixed &&
		!duplicate &&
		!pauseMismatch &&
		!unknownPause &&
		matched.length + roles.length === rows.length &&
		leaders.some(bot => bot.id === leader);
	return (
		<Modal
			open
			size="md"
			title={t("bots.move.title")}
			onClose={onClose}
			footer={
				<>
					<Button variant="ghost" onClick={onBack} disabled={busy}>
						{t("bots.move.back")}
					</Button>
					<Button
						variant="primary"
						loading={busy}
						disabled={!ready}
						onClick={() => {
							if (ready && !busy) onPreview(rows);
						}}
					>
						{t("bots.move.preview")}
					</Button>
				</>
			}
		>
			<div className="flex flex-col gap-3 text-sc-sm [overflow-wrap:anywhere]">
				<div>
					<p className="font-medium">
						{room.name} · {room.id}
					</p>
					<p className="text-(--sc-text-muted)">
						{t("bots.move.owner")} · {deviceName(room.device)}
					</p>
				</div>
				<fieldset className="flex min-w-0 flex-col gap-3" disabled={busy}>
					<Select
						label={t("bots.move.target")}
						data-transfer-target
						value={device}
						onChange={event => change({ device: event.target.value, choices: new Map(), leader: "" })}
						options={[{ value: "", label: t("bots.move.choose") }, ...devices]}
					/>
					{!devices.some(entry => !entry.disabled) || (device && !target) ? (
						<InlineNotice tone="warning" title={t("bots.move.unavailable")} />
					) : null}
					{target && (
						<>
							<TransferMembers
								rows={rows}
								duplicate={duplicate}
								deviceName={deviceName}
								onPick={(id, value) =>
									change({
										...draft,
										projects: undefined,
										choices: new Map(choices).set(id, value),
										leader: "",
									})
								}
							/>
							{mixed && <InlineNotice tone="warning" title={t("bots.move.mixed")} />}
							{moving.length > 0 &&
								Object.entries(draft.projects ?? {}).map(([path, value]) => (
									<div key={path} className="space-y-1">
										<Input
											label={t("bots.move.project", { path })}
											value={value ?? ""}
											disabled={value === null}
											onChange={event =>
												change({ ...draft, projects: { ...draft.projects, [path]: event.target.value } })
											}
										/>
										<label className="flex items-center gap-2">
											<Checkbox
												checked={value === null}
												onChange={e =>
													change({
														...draft,
														projects: { ...draft.projects, [path]: e.target.checked ? null : "" },
													})
												}
											/>
											{t("bots.move.disconnected")}
										</label>
									</div>
								))}
							{unknownPause ? (
								<InlineNotice tone="warning" title={t("bots.move.noPause")} />
							) : (
								pauseMismatch && <InlineNotice tone="warning" title={t("bots.move.paused")} />
							)}
							{missing && <InlineNotice tone="warning" title={t("bots.move.missing")} />}
							<Select
								label={t("bots.move.leader")}
								data-transfer-leader
								value={leader}
								disabled={duplicate || leaders.length === 0}
								onChange={event => change({ ...draft, leader: event.target.value })}
								options={[
									{ value: "", label: t("bots.move.chooseLeader") },
									...leaders.map(bot => ({ value: bot.id, label: `${bot.name} · ${bot.id}` })),
								]}
								hint={rows.some(row => row.remote) ? t("bots.move.hold") : undefined}
							/>
						</>
					)}
				</fieldset>
				{error && <InlineNotice tone="danger" live title={error} />}
			</div>
		</Modal>
	);
}
