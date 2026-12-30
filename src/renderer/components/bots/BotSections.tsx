/**
 * Sections around the bot's item list and in Settings.
 *
 * - First screen (`BotFirstScreen.tsx:100-214`, FK-B45): Create bot, Start omp, First message (the core's kickoff),
 *   each with its state; a first message whose turn ended without a word has Try again (`bot-kickoff-retry.ts`).
 * - Needs you (`BotNeedsYouSection.tsx:38-422`, FK-B16): its chats' own prompts (approvals first, then questions,
 *   five rows, then Show more). A chat's row opens the chat. Above them, people asking through a connector without being on
 *   its list (Orca's Request access, `bot-access-request.ts:95-107`), each with Allow (they join the list) and Decline.
 * - Workers (`bot-work-store.ts`): the sessions its chats opened or were handed, what each does and its branch.
 * - Automations (`BotUpcomingSection.tsx`, FK-B19): its schedules ranked failed, running, soonest (`botAutomations`);
 *   pause or resume, Run now, open in Settings › Schedules, Delete (asks first); five rows;
 *   "+" opens its home chat with "Set up an automation that " to finish.
 * - Memory (`BotTidyUpReview.tsx:20-160`, FK-B20, FK-B22): the last memory upkeep's changes, one Undo that puts
 *   MEMORY.md back as it was before it, and an Undo per line it took out or put in (Orca's memory History rows). Its memory files open from Settings.
 */
import {
	Check,
	CircleAlert,
	CircleDashed,
	Clock,
	ExternalLink,
	GitBranch,
	Play,
	Plus,
	RotateCcw,
	Trash2,
} from "lucide-react";
import { type ReactNode, useEffect, useMemo, useState } from "react";
import { useShallow } from "zustand/react/shallow";
import { type Bot, type BotFile, type BotMemoryRow, type BotWorker, toBot, workerKey } from "../../../shared/bots";
import { useWorkerItemTitles } from "../../hooks/use-item-links";
import { useQuestionInbox } from "../../hooks/use-question-inbox";
import { useBotFolderName } from "../../lib/bot-folder-name";
import { formatClock } from "../../lib/format";
import { useT } from "../../lib/i18n";
import { openExternal } from "../../lib/open-external";
import type { QuestionRow } from "../../lib/question-inbox";
import { openInboxRow } from "../../lib/question-inbox-view";
import { openSettingsOf } from "../../lib/settings-device";
import { listedBotItems, useBotsStore } from "../../stores/bots";
import { toast, toastError } from "../../stores/toast";
import { Badge, Banner, Button, ConfirmDialog, IconButton, ListRow, Modal, SectionLabel, Spinner } from "../common";
import { automationName, type BotAutomation, botAutomations, useSchedulesOf } from "./bot-automations";
import { toastFailure, useBusy, useShowMore } from "./bot-kit";
import { type LaunchStep, openBotHome, retryKickoff, useBotLaunch } from "./bot-launch";
import { itemWorkerIndex } from "./bot-view";
import { canOpenWorker, openBotWorker, workerDisplayTitle } from "./bot-workers";
import { ItemStatusIcon, itemIndicator, WorkerStatusIcon, workerStateName } from "./items/ItemStatusIcon";
import {
	lastTidy,
	legacyRun,
	legacyTidy,
	type MemoryLineChange,
	rowLineChanges,
	undoMemoryLine,
	undoMemoryRow,
	withUndone,
} from "./memory-lines";
import { WorkerModel } from "./WorkerModel";

const ROWS = 5;

/** One of the bot page's sections: its label (with its count and action) over its rows; `hook` its `data-*` mark. */
function Section({
	hook,
	label,
	count,
	action,
	className = "flex flex-col gap-1",
	children,
}: {
	hook: string;
	label: string;
	count?: number;
	action?: ReactNode;
	className?: string;
	children: ReactNode;
}) {
	return (
		<section aria-label={label} className={className} {...{ [`data-${hook}`]: true }}>
			<SectionLabel action={action} count={count}>
				{label}
			</SectionLabel>
			{children}
		</section>
	);
}

function StepMark({ step }: { step: LaunchStep }) {
	if (step === "done") return <Check aria-hidden className="size-(--sc-icon-md) text-(--sc-success)" />;
	if (step === "failed") return <CircleAlert aria-hidden className="size-(--sc-icon-md) text-(--sc-danger)" />;
	if (step === "running") return <Spinner size="sm" />;
	return <CircleDashed aria-hidden className="size-(--sc-icon-md) text-(--sc-text-subtle)" />;
}

/**
 * While a new bot's first run starts: its steps, until its home chat exists and its first message (the core's kickoff)
 * went out; and whenever that first message got no word, with Try again.
 */
export function BotFirstScreen({ bot }: { bot: Bot }) {
	const t = useT();
	const launch = useBotLaunch(s => (bot.device ? undefined : s.launches[bot.id]));
	const [retrying, retry] = useBusy();
	const sent = (bot.kickoffs?.length ?? 0) > 0;
	const silent = bot.kickoffSilent === true;
	if (bot.peerPending)
		return (
			<Banner compact data-bot-pending={bot.peerPending} variant="neutral">
				{t(`bots.new.pending.${bot.peerPending}`)}
			</Banner>
		);
	if (!bot.firstRun || (!silent && (!launch || (bot.home && sent)))) return null;
	const steps: { label: string; step: LaunchStep }[] = [
		{ label: t("bots.first.create"), step: "done" },
		{ label: t("bots.first.start"), step: launch?.start ?? "done" },
		{
			label: t("bots.first.message"),
			step: silent ? "failed" : sent ? "done" : bot.home ? "running" : "pending",
		},
	];
	return (
		<Section className="flex flex-col gap-2" hook="bot-first-screen" label={t("bots.first.title")}>
			<ol className="flex flex-col gap-1.5">
				{steps.map(({ label, step }) => (
					<li className="flex items-center gap-2 text-sc-sm" data-step={step} key={label}>
						<StepMark step={step} />
						<span>{label}</span>
					</li>
				))}
			</ol>
			{launch?.error && <p className="text-sc-md text-(--sc-danger)">{launch.error}</p>}
			{silent && <p className="text-sc-md text-(--sc-text-muted)">{t("bots.first.silent")}</p>}
			{silent && (
				<Button
					className="self-start"
					data-bot-kickoff-retry
					icon={<RotateCcw />}
					loading={retrying}
					onClick={() => void retry(() => retryKickoff(bot.id))}
					size="sm"
					variant="secondary"
				>
					{t("bots.first.retry")}
				</Button>
			)}
		</Section>
	);
}

export function NeedsYou({ bot }: { bot: Bot }) {
	const t = useT();
	const inbox = useQuestionInbox().filter(row => row.bot?.id === bot.id && row.device === bot.device);
	const askers = inbox.filter(row => row.source === "access");
	// BotItems already lists items that need the owner, including their questions.
	const rows = inbox
		.filter(row => row.source === "approval" || row.source === "ask")
		.sort((a, b) => Number(b.source === "approval") - Number(a.source === "approval"));
	// Approvals never fold away (Orca's BotNeedsYouSection).
	const approvals = rows.filter(row => row.source === "approval").length;
	const { shown, more } = useShowMore(rows, Math.max(ROWS, approvals));
	if (!rows.length && !askers.length) return null;
	return (
		<Section count={rows.length + askers.length} hook="bot-needs-you" label={t("bots.needs.title")}>
			{askers.map(row => (
				<AccessAsk key={row.key} row={row} />
			))}
			{shown.map(row => (
				<ListRow
					actions={
						<Button onClick={() => void openInboxRow(row)} size="sm" variant="ghost">
							{t("bots.needs.open")}
						</Button>
					}
					actionsOnHover
					description={row.detail}
					key={row.key}
					rowProps={{ "data-item-tone": "needs_you" }}
					leading={<ItemStatusIcon live status="needs_you" />}
					meta={
						<Badge size="xs" variant={row.source === "approval" ? "attention" : "default"}>
							{t(row.source === "approval" ? "attention.approval" : "attention.question")}
						</Badge>
					}
					onClick={() => void openInboxRow(row)}
					size="sm"
					title={row.title}
				/>
			))}
			{more}
		</Section>
	);
}

/** Someone who asked the bot through a connector without being on its list: Allow adds them, Decline stops asking. */
function AccessAsk({ row }: { row: Extract<QuestionRow, { source: "access" }> }) {
	const t = useT();
	const [busy, run] = useBusy();
	const { person: asker, scheduleId } = row;
	const service = t(`bots.connectors.service.${row.service}`);
	const answer = (allow: boolean) =>
		void run(async () => {
			await window.omp.schedules.command(
				{ action: "answerAsker", id: scheduleId, person: asker.person, allow },
				row.device,
			);
			if (allow) toast({ variant: "success", message: t("bots.needs.accessAllowed", { name: asker.name }) });
		}, t("bots.needs.accessFailed"));
	return (
		<ListRow
			actions={
				<>
					{asker.link && (
						<IconButton
							icon={<ExternalLink />}
							label={t("bots.needs.accessOpen", { service })}
							onClick={() => openExternal(asker.link ?? "")}
							size="sm"
						/>
					)}
					<Button disabled={busy} onClick={() => answer(false)} size="sm" variant="ghost">
						{t("bots.needs.accessDecline")}
					</Button>
					<Button disabled={busy} onClick={() => answer(true)} size="sm" variant="primary">
						{t("bots.needs.accessAllow")}
					</Button>
				</>
			}
			description={row.detail}
			leading={<ItemStatusIcon live status="needs_you" />}
			rowProps={{ "data-bot-access-ask": row.service, "data-item-tone": "needs_you" }}
			size="sm"
			title={row.title}
		/>
	);
}

/** The sessions its chats opened or were handed (Orca's `bot-work-store.ts` rows): what each does, and its branch. */
export function Workers({ bot }: { bot: Bot }) {
	const t = useT();
	const nameOfBot = useBotFolderName();
	const workers = useMemo(() => [...(bot.workers ?? [])].reverse(), [bot.workers]);
	const unresolved = useMemo(() => workers.filter(w => w.itemNumber === undefined), [workers]);
	const itemTitle = useWorkerItemTitles(bot, unresolved);
	const { shown, more } = useShowMore(workers, ROWS);
	const items = useBotsStore(useShallow(s => listedBotItems(s.state, bot.device, bot.id).slice()));
	const phases = new Map<BotWorker, ReturnType<typeof itemIndicator>>();
	const find = itemWorkerIndex(bot.workers ?? []);
	for (const item of items) {
		if (item.status !== "working") continue;
		const indicator = itemIndicator(item, find(item), t, Date.now(), bot.paused);
		if (indicator.worker && indicator.badge) phases.set(indicator.worker, indicator);
	}
	if (workers.length === 0) return null;
	return (
		<Section count={workers.length} hook="bot-workers" label={t("bots.workers.title")}>
			{shown.map(worker => {
				const phase = phases.get(worker);
				return (
					<ListRow
						rowProps={{ "data-bot-worker": worker.state }}
						description={
							<span className="flex min-w-0 items-center gap-1">
								{worker.branch && <GitBranch aria-hidden className="size-(--sc-icon-sm) shrink-0" />}
								<span className="truncate">
									{worker.branch ?? nameOfBot(worker.cwd, worker.device ?? bot.device) ?? worker.cwd}
								</span>
								{worker.state === "working" && !worker.startup && worker.live?.model && (
									<span className="max-w-1/2 min-w-0 shrink-0">
										<WorkerModel model={worker.live.model} speed={worker.live.speed} />
									</span>
								)}
							</span>
						}
						key={workerKey(worker)}
						leading={phase ? <ItemStatusIcon live status={phase.status} /> : <WorkerStatusIcon worker={worker} />}
						meta={
							<Badge size="xs" variant={worker.state === "closed" ? "muted" : "default"}>
								{phase?.label ?? workerStateName(worker, t)}
							</Badge>
						}
						onClick={canOpenWorker(worker, bot) ? () => openBotWorker(worker, bot) : undefined}
						size="sm"
						title={workerDisplayTitle(worker, itemTitle(worker), t("bots.chats.untitled"))}
					/>
				);
			})}
			{more}
		</Section>
	);
}

export function Automations({ bot }: { bot: Bot }) {
	const t = useT();
	const schedules = useSchedulesOf(bot.device);
	const [all, setAll] = useState(false);
	const [deleting, setDeleting] = useState<BotAutomation | null>(null);
	const rows = botAutomations(bot, schedules);
	const shown = all ? rows : rows.slice(0, ROWS);
	const run = (request: Parameters<typeof window.omp.schedules.command>[0], done?: string) =>
		void window.omp.schedules
			.command(request, bot.device)
			.then(() => (done ? toast({ variant: "success", message: done }) : undefined))
			.catch(toastFailure(t("bots.automations.failed")));
	const label = (row: BotAutomation) => automationName(row.schedule.name, bot.name);
	const startDraft = () =>
		void openBotHome(bot, t("bots.automations.draft")).catch(toastFailure(t("bots.automations.failed")));
	const add = <IconButton icon={<Plus />} label={t("bots.automations.new")} onClick={startDraft} size="sm" />;
	return (
		<Section action={add} count={rows.length} hook="bot-automations" label={t("bots.automations.title")}>
			{shown.map(row => {
				// A template's routine waits to be turned on once; until then its computer refuses a run.
				const waiting = row.schedule.needsHostActivation;
				return (
					<ListRow
						actionsAtRest
						actions={
							<>
								{!waiting && (
									<IconButton
										icon={<Play />}
										label={t("bots.automations.runNow")}
										onClick={() =>
											run({ action: "runNow", id: row.schedule.id }, t("bots.automations.queued"))
										}
										size="sm"
									/>
								)}
								<IconButton
									icon={<ExternalLink />}
									label={t("bots.automations.open")}
									onClick={() => void openSettingsOf(bot.device, "schedules").catch(() => {})}
									size="sm"
								/>
								<IconButton
									icon={<Trash2 />}
									label={t("bots.automations.delete")}
									onClick={() => setDeleting(row)}
									size="sm"
								/>
							</>
						}
						rowProps={{ "data-bot-automation": row.state }}
						description={
							row.state === "failed"
								? (row.last?.error ?? t("bots.automations.lastFailed"))
								: row.next
									? t("bots.automations.next", { when: formatClock(row.next) })
									: undefined
						}
						key={row.schedule.id}
						leading={
							row.state === "failed" ? (
								<CircleAlert aria-hidden className="size-(--sc-icon-md) text-(--sc-danger)" />
							) : row.state === "running" ? (
								<Spinner size="sm" />
							) : (
								<Clock aria-hidden className="size-(--sc-icon-md) text-(--sc-text-muted)" />
							)
						}
						meta={
							<Badge
								size="xs"
								variant={row.state === "paused" ? "muted" : row.state === "failed" ? "error" : "default"}
							>
								{t(`bots.automations.state.${row.state}`)}
							</Badge>
						}
						onClick={() => run({ action: "setEnabled", id: row.schedule.id, enabled: !row.schedule.enabled })}
						size="sm"
						title={label(row)}
						tooltip={row.schedule.enabled ? t("bots.automations.pause") : t("bots.automations.resume")}
					/>
				);
			})}
			{!all && rows.length > ROWS && (
				<Button className="self-start" onClick={() => setAll(true)} size="sm" variant="ghost">
					{t("bots.automations.all", { count: rows.length })}
				</Button>
			)}
			<ConfirmDialog
				confirmLabel={t("bots.automations.delete")}
				consequence={t("bots.automations.deleteMessage", { name: deleting ? label(deleting) : "" })}
				onCancel={() => setDeleting(null)}
				onConfirm={() => {
					if (deleting) run({ action: "delete", id: deleting.schedule.id });
					setDeleting(null);
				}}
				open={deleting !== null}
				title={t("bots.automations.deleteTitle")}
			/>
		</Section>
	);
}

/** What the review shows of the newest upkeep: its history row, or an older version's copy and change list. */
interface TidyRun {
	stamp: string;
	lines: string[];
	changes: MemoryLineChange[];
	/** The history row and the rows after it; absent for an older version's upkeep. */
	row?: BotMemoryRow;
	later: BotMemoryRow[];
	undoable: boolean;
}

export function TidyUp({ bot }: { bot: Bot }) {
	const t = useT();
	const [memory, setMemory] = useState<BotFile | null>(null);
	const [run, setRun] = useState<TidyRun | null>(null);
	const [reviewing, setReviewing] = useState(false);
	const [undone, setUndone] = useState(false);
	useEffect(() => {
		let live = true;
		const load = async () => {
			const target = { id: bot.id, device: bot.device ?? null };
			const read = await window.omp.bots.file({ ...target, file: "MEMORY.md" });
			if (!live) return;
			setMemory(read);
			// What the newest upkeep changed is its row of the bot's memory history; no copy of MEMORY.md is kept.
			const { history } = await window.omp.bots.memoryHistory(target.id, target.device);
			const found = lastTidy(history);
			if (found) {
				if (live)
					setRun({
						stamp: found.row.by.stamp ?? "",
						lines: found.row.notes ?? [],
						changes: rowLineChanges(found.row),
						row: found.row,
						later: found.later,
						undoable: found.row.undoable !== false,
					});
				return;
			}
			// An upkeep an older version ran left its copy and change list in memory/history/.
			const legacy = legacyTidy(read.history);
			if (!legacy) return;
			const [changes, copy] = await Promise.all([
				window.omp.bots.file({ ...target, file: `memory/history/${legacy.changes}` }),
				window.omp.bots.file({ ...target, file: `memory/history/${legacy.copy}` }),
			]);
			if (live)
				setRun({
					stamp: legacy.stamp,
					...legacyRun(copy.exists ? copy.content : read.content, read.content, changes.content),
					later: [],
				});
		};
		load().catch(() => {});
		return () => {
			live = false;
		};
	}, [bot.id, bot.device]);
	const lines = run?.lines ?? null;
	const canUndo = run?.undoable === true;
	// An Undo writes MEMORY.md as it is now with its change; a file changed meanwhile is kept. What it wrote counts for
	// the next one: a line comes back once. `whole`: the upkeep's one Undo.
	const undoWith = async (change: (content: string, run: TidyRun) => string, whole = false) => {
		if (!memory || !run) return;
		try {
			const content = change(memory.content, run);
			const written = await window.omp.bots.file({
				...toBot(bot),
				file: "MEMORY.md",
				content,
				expectedMtimeMs: memory.mtimeMs,
			});
			setMemory(written);
			if (written.changed) {
				toast({ variant: "warning", message: t("bots.tidy.changedMeanwhile") });
				return;
			}
			if (whole) setUndone(true);
			setRun({ ...run, later: withUndone(run.later, memory.content, content) });
		} catch (error) {
			toastError({ title: t("bots.tidy.undoFailed"), error });
		}
	};
	const undoLine = (change: MemoryLineChange) =>
		undoWith((content, { row, later }) => undoMemoryLine(content, change, row, later));
	const undo = () =>
		undoWith(
			(content, { row, later, changes }) =>
				row
					? undoMemoryRow(content, row, later)
					: changes.reduce((text, change) => undoMemoryLine(text, change), content),
			true,
		);
	const lineChanges = run?.changes ?? [];
	const groups = ["Learned", "Merged", "Replaced", "Filed", "Archived"] as const;
	return (
		<>
			{run && lines ? (
				<ListRow
					description={t("bots.tidy.changes", { count: lines.length })}
					onClick={() => setReviewing(true)}
					size="sm"
					title={t("bots.tidy.tidied", { stamp: run.stamp })}
				/>
			) : null}
			{reviewing && run && lines && (
				<Modal
					footer={
						<>
							<Button
								disabled={undone || !canUndo}
								icon={<RotateCcw />}
								onClick={() => void undo()}
								variant="ghost"
							>
								{t("bots.tidy.undo")}
							</Button>
							<Button data-dialog-autofocus onClick={() => setReviewing(false)} variant="primary">
								{t("common.done")}
							</Button>
						</>
					}
					onClose={() => setReviewing(false)}
					open
					size="md"
					title={t("bots.tidy.reviewTitle")}
				>
					<div className="flex flex-col gap-3 text-sc-sm" data-bot-tidy-review>
						<p className="text-sc-md text-(--sc-text-muted)">
							{run.stamp} · {t("bots.tidy.changes", { count: lines.length })}
						</p>
						{groups.map(group => {
							const of = lines.filter(line => line.replace(/^[-*]\s*/, "").startsWith(`${group}:`));
							if (of.length === 0) return null;
							return (
								<div key={group}>
									<SectionLabel as="h4">{t(`bots.tidy.group.${group.toLowerCase()}`)}</SectionLabel>
									<ul className="mt-1 flex list-disc flex-col gap-0.5 pl-5">
										{of.map(line => (
											<li key={line}>
												{line
													.replace(/^[-*]\s*/, "")
													.slice(group.length + 1)
													.trim()}
											</li>
										))}
									</ul>
								</div>
							);
						})}
						{lineChanges.length > 0 && (
							<div data-bot-tidy-lines>
								<SectionLabel as="h4">{t("bots.tidy.lines")}</SectionLabel>
								<ul className="mt-1 flex flex-col gap-0.5">
									{lineChanges.map(change => (
										<li className="flex min-w-0 items-center gap-2" key={`${change.kind}:${change.line}`}>
											<Badge size="xs" variant={change.kind === "added" ? "success" : "muted"}>
												{t(`bots.tidy.line.${change.kind}`)}
											</Badge>
											<span className="min-w-0 flex-1 truncate" title={change.line}>
												{change.line}
											</span>
											<IconButton
												disabled={!canUndo}
												icon={<RotateCcw />}
												label={t("bots.tidy.undoLine")}
												onClick={() => void undoLine(change)}
												size="sm"
											/>
										</li>
									))}
								</ul>
							</div>
						)}
						<p className="text-sc-md text-(--sc-text-muted)">
							{undone ? t("bots.tidy.undone") : t("bots.tidy.undoNote")}
						</p>
					</div>
				</Modal>
			)}
		</>
	);
}
