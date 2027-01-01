/** Only the source's native owner gets a status reply. The original key may disappear after commit, so keep
 * the reviewed plan until the service resolves it. A fresh window can find a parked group from New group. */
import { useEffect, useRef, useState } from "react";
import type {
	BotsState,
	Room,
	RoomTransferPlan,
	RoomTransferRequest,
	RoomTransferResult,
} from "../../../../shared/bots";
import { useT } from "../../../lib/i18n";
import { roomByKey, roomKey } from "../../../lib/rooms";
import { reloadBotFeeds, useBotsStore } from "../../../stores/bots";
import { useRemoteStore } from "../../../stores/remote";
import { webRuntime } from "../../../web/runtime";
import { failureText } from "../bot-kit";
import { matchMembers } from "./TransferMembers";
import { type Draft, missingMember, TransferPlan } from "./TransferPlan";
import { TransferReview } from "./TransferReview";
import { TransferStatus } from "./TransferStatus";

type Pending = NonNullable<BotsState["roomTransfers"]>[number];
type Rows = ReturnType<typeof matchMembers>;
export type TransferEntry = { kind: "plan"; room: Room } | { kind: "pending"; saved: Pending };

function nativeOwner() {
	const platform = document.documentElement.dataset.platform;
	return !webRuntime() && (platform === "darwin" || platform === "win32");
}
async function request(input: RoomTransferRequest) {
	if (!nativeOwner()) throw Error();
	return window.omp.bots.command(input);
}

const validId = (value: unknown): value is string => typeof value === "string" && value.trim().length > 0;
const ids = (value: unknown) => Array.isArray(value) && value.every(validId);
function pairs(value: unknown) {
	return (
		!!value &&
		typeof value === "object" &&
		!Array.isArray(value) &&
		Object.entries(value).every(([from, to]) => validId(from) && validId(to))
	);
}

export async function readRoomArchive(room: Pick<Room, "id" | "device">) {
	if (room.device) throw Error();
	const { roomArchive } = await request({ action: "roomTransfer", step: "archive", id: room.id });
	if (!roomArchive) return null;
	if (
		!validId(roomArchive.source) ||
		!Array.isArray(roomArchive.boards) ||
		!Array.isArray(roomArchive.questions) ||
		roomArchive.boards.some(
			board =>
				!board ||
				!validId(board.sourceBot) ||
				!validId(board.targetBot) ||
				typeof board.paused !== "boolean" ||
				!Array.isArray(board.items) ||
				!Array.isArray(board.chats) ||
				board.items.some(item => !Array.isArray(item.events)) ||
				board.chats.some(chat => !Array.isArray(chat.messages)),
		)
	)
		throw Error();
	return roomArchive;
}

async function status() {
	const { roomTransfers } = await request({ action: "roomTransfer", step: "status" });
	if (!Array.isArray(roomTransfers) || roomTransfers.length > 1) throw Error();
	if (!roomTransfers.length) return null;
	const saved = roomTransfers[0];
	if (
		!saved ||
		![saved.id, saved.name, saved.token, saved.target, saved.leader].every(validId) ||
		!pairs(saved.mapping) ||
		!Object.keys(saved.mapping).length ||
		!pairs(saved.roles) ||
		!ids(saved.paused) ||
		(saved.moveBots !== undefined && !ids(saved.moveBots)) ||
		(saved.projects !== undefined &&
			(!saved.projects ||
				typeof saved.projects !== "object" ||
				Array.isArray(saved.projects) ||
				!Object.entries(saved.projects).every(
					([key, value]) => validId(key) && (value === null || validId(value)),
				))) ||
		!ids(saved.release)
	)
		throw Error();
	return saved;
}

export function useTransferEntry(edit: string | undefined, room?: Room): TransferEntry | undefined {
	const live = useBotsStore(s => s.live);
	const [available, setAvailable] = useState<Pending | null>();
	const eligible = live && nativeOwner() && (edit === undefined || (!!room && !room.device));
	useEffect(() => {
		if (!eligible) {
			setAvailable(undefined);
			return;
		}
		let active = true;
		void status().then(
			saved => {
				if (active) setAvailable(saved);
			},
			() => {
				if (active) setAvailable(undefined);
			},
		);
		return () => {
			active = false;
		};
	}, [eligible]);
	if (!eligible || available === undefined) return;
	if (available) return { kind: "pending", saved: available };
	if (room) return { kind: "plan", room };
}

function planFor(room: Room, draft: Draft, rows: Rows): RoomTransferPlan {
	const moveBots = rows.filter(r => r.moving).map(r => r.id);
	return {
		id: room.id,
		target: draft.device,
		...(moveBots.length
			? {
					moveBots,
					projects: Object.fromEntries(Object.entries(draft.projects ?? {}).filter(([, value]) => value !== "")),
				}
			: {}),
		leader: draft.leader,
		mapping: Object.fromEntries(rows.flatMap(({ id, role, next }) => (next ? [[id, role ? id : next.id]] : []))),
		roles: Object.fromEntries(rows.flatMap(({ id, role, next }) => (role && next ? [[id, next.id]] : []))),
		paused: [
			...new Set(
				rows.flatMap(({ source, next }) => [source?.bot, next].flatMap(bot => (bot?.paused ? [bot.id] : []))),
			),
		],
		release: [...new Set(rows.flatMap(({ conflict }) => (conflict?.device === draft.device ? [conflict.id] : [])))],
	};
}

type View =
	| TransferEntry
	| {
			kind: "review";
			room: Room;
			rows: Rows;
			plan: RoomTransferPlan;
			token: string;
			warnings: string[];
			blockers: string[];
			conversations?: RoomTransferResult["conversations"];
			schedules?: RoomTransferResult["schedules"];
	  }
	| { kind: "uncertain" | "finished"; message: string };

export function GroupTransfer({
	entry,
	onBack,
	onClose,
}: {
	entry: TransferEntry;
	onBack: () => void;
	onClose: () => void;
}) {
	const t = useT();
	const [draft, setDraft] = useState<Draft>({ device: "", choices: new Map(), leader: "" });
	const [view, setView] = useState<View>(entry);
	const [error, setError] = useState<string>();
	const [task, setTask] = useState<"preview" | "check" | "commit" | "abort" | "resume">();
	const busy = task !== undefined;
	const inFlight = useRef(false);
	const local = useRemoteStore(s => s.state?.host.name) || t("resources.thisDevice");
	const {
		state: { remote, bots, rooms },
		live,
		hostLive,
	} = useBotsStore();
	const deviceName = (id?: string) => (id ? remote?.find(host => host.device === id)?.name || id : local);
	const devices = (remote ?? []).map(({ device, name, online }) => ({
		value: device,
		label: [name, device, !online && t("resources.offline")].filter(Boolean).join(" · "),
		disabled: !live || !online || !hostLive(device),
	}));
	const unavailable = t("bots.move.old");
	const run = async (action: NonNullable<typeof task>, work: () => Promise<void>) => {
		if (inFlight.current) return;
		inFlight.current = true;
		setTask(action);
		setError(undefined);
		try {
			await work();
		} catch (cause) {
			setError(failureText(cause) || unavailable);
			if (action !== "preview") setView({ kind: "uncertain", message: t("bots.move.uncertain") });
		} finally {
			inFlight.current = false;
			setTask(undefined);
		}
	};
	const preview = (room: Room, rows: Rows) =>
		void run("preview", async () => {
			const plan = planFor(room, draft, rows);
			const { roomTransfer: answer } = await request({ action: "roomTransfer", step: "preview", ...plan });
			if (answer?.phase !== "preview" || !Array.isArray(answer.warnings) || !Array.isArray(answer.blockers))
				throw Error(unavailable);
			const { warnings, blockers, token, conversations, schedules } = answer;
			if (plan.moveBots?.length && (conversations !== undefined || !blockers.length)) {
				if (
					!Array.isArray(conversations) ||
					conversations.length !== plan.moveBots.length ||
					!plan.moveBots.every(id =>
						conversations.some(
							row =>
								row?.bot === id &&
								validId(row.name) &&
								Array.isArray(row.chats) &&
								row.chats.every(
									chat =>
										chat &&
										validId(chat.key) &&
										["home", "room", "other"].includes(chat.kind) &&
										(chat.provider === null || validId(chat.provider)) &&
										typeof chat.open === "boolean" &&
										typeof chat.unavailable === "boolean",
								),
						),
					)
				)
					throw Error(unavailable);
				if (
					!blockers.length &&
					conversations.some(row => {
						if (row.chats.some(c => c.unavailable)) return true;
						const homes = row.chats.filter(c => c.kind === "home").length;
						if (row.homeReason === "notSet") {
							const source = rows.find(member => member.id === row.bot)?.source?.bot;
							return homes !== 0 || !source || !!source.home;
						}
						return row.homeReason != null || homes !== 1;
					})
				)
					throw Error(unavailable);
				if (
					schedules !== undefined &&
					(!Array.isArray(schedules) ||
						!schedules.every(
							s =>
								s &&
								plan.moveBots?.includes(s.bot) &&
								validId(s.id) &&
								(s.nextMs === null || Number.isSafeInteger(s.nextMs)),
						))
				)
					throw Error(unavailable);
				if (answer.projects?.length && ids(answer.projects)) {
					const projects = Object.fromEntries(
						answer.projects.map(path => [
							path,
							Object.hasOwn(plan.projects ?? {}, path) ? (plan.projects?.[path] ?? null) : "",
						]),
					);
					setDraft(old => ({ ...old, projects }));
				}
			}
			setView(current =>
				current.kind !== "plan"
					? current
					: {
							kind: "review",
							room,
							rows,
							plan,
							warnings,
							conversations,
							schedules,
							token,
							blockers: !validId(token) && blockers.length === 0 ? [unavailable] : blockers,
						},
			);
		});
	const submit = (step: "commit" | "resume" | "abort", saved: Pending) =>
		void run(step, async () => {
			const { token, id, target, mapping, leader, release, roles, paused } = saved;
			if (!validId(token)) throw Error(unavailable);
			setView({ kind: "pending", saved });
			const { roomTransfer: answer } = await request({
				action: "roomTransfer",
				step,
				...(saved.moveBots?.length ? { moveBots: saved.moveBots, projects: saved.projects ?? {} } : {}),
				token,
				id,
				target,
				mapping,
				leader,
				release,
				roles,
				paused,
			});
			reloadBotFeeds();
			if (
				!answer ||
				answer.token !== token ||
				!Array.isArray(answer.warnings) ||
				!Array.isArray(answer.blockers) ||
				answer.blockers.length
			)
				throw Error(unavailable);
			if (answer.phase === "pending") {
				setError(answer.warnings.join(" ") || undefined);
				return;
			}
			if (answer.phase !== "moved" && answer.phase !== "aborted") throw Error(unavailable);
			setView({
				kind: "finished",
				message:
					answer.phase === "moved" ? t("bots.move.moved", { device: deviceName(target) }) : t("bots.move.aborted"),
			});
		});
	const check = () =>
		void run("check", async () => {
			const saved = await status();
			reloadBotFeeds();
			setView(saved ? { kind: "pending", saved } : { kind: "finished", message: t("bots.move.noPending") });
		});

	// Never reuse a token after the source disappears, even if another group later takes its key.
	if (view.kind === "plan" || view.kind === "review") {
		const current = roomByKey(rooms, roomKey(view.room));
		if (!live || !current || current.createdAt !== view.room.createdAt) {
			setView({ kind: "uncertain", message: !live ? unavailable : t("bots.groups.gone") });
			return null;
		}
		if (view.kind === "plan")
			return (
				<TransferPlan
					room={current}
					draft={draft}
					change={next => {
						setDraft(next);
						setError(undefined);
					}}
					devices={devices}
					deviceName={deviceName}
					busy={busy}
					error={error}
					onBack={onBack}
					onClose={onClose}
					onPreview={rows => preview(current, rows)}
				/>
			);

		const online = devices.some(device => device.value === view.plan.target && !device.disabled);
		const rows = matchMembers(current, draft.device, draft.choices, bots, rooms);
		const changed =
			current.name !== view.room.name ||
			current.lastSeq !== view.room.lastSeq ||
			current.replyMode !== view.room.replyMode ||
			rows.length !== view.rows.length ||
			rows.some(({ id, source, next, role, conflict }, i) => {
				const before = view.rows[i];
				return (
					before.id !== id ||
					source?.device !== before.source?.device ||
					source?.name !== before.source?.name ||
					source?.bot?.paused !== before.source?.bot?.paused ||
					next?.id !== before.next?.id ||
					next?.paused !== before.next?.paused ||
					next?.name !== before.next?.name ||
					role !== before.role ||
					conflict?.device !== before.conflict?.device ||
					conflict?.id !== before.conflict?.id ||
					conflict?.name !== before.conflict?.name
				);
			});
		if (!online || changed || missingMember(rows, devices)) {
			setView({ kind: "plan", room: current });
			setError(t("bots.move.previewAgain"));
			return null;
		}
		return (
			<TransferReview
				{...view}
				projects={view.plan.projects}
				leader={view.plan.leader}
				target={view.plan.target}
				deviceName={deviceName}
				onBack={() => setView({ kind: "plan", room: view.room })}
				online={online}
				onClose={onClose}
				onConfirm={() => submit("commit", { ...view.plan, token: view.token, name: view.room.name })}
			/>
		);
	}
	const saved = view.kind === "pending" ? view.saved : undefined;
	const canResume = saved?.paused?.every(id => {
		const matches = bots.filter(bot => bot.id === id);
		if (!matches.length && saved.sealed === true && saved.moveBots?.includes(id)) return true;
		return matches.length === 1 && matches[0].paused === true;
	});
	const canRecover = !busy && saved && devices.some(device => device.value === saved.target && !device.disabled);
	return (
		<TransferStatus
			key={`${canRecover}:${canResume}`}
			canResume={canResume}
			name={
				saved
					? `${saved.name} · ${saved.id} → ${deviceName(saved.target)}`
					: entry.kind === "plan"
						? entry.room.name
						: entry.saved.name
			}
			busy={busy}
			stage={
				task === "check"
					? t("bots.move.checking")
					: task === "abort"
						? t("bots.move.restoring")
						: busy
							? t("bots.move.progress")
							: view.kind === "pending"
								? t("bots.move.pending")
								: view.message
			}
			saved={saved}
			error={error}
			onClose={onClose}
			onCheck={!busy && view.kind !== "finished" ? check : undefined}
			onRecover={canRecover ? step => submit(step, saved) : undefined}
		/>
	);
}
