/**
 * The Resources popover's Memory tab (after Orca's resource usage popover, stablyai/orca
 * `components/status-bar/resources/popover/*` at d75eb51c, MIT; re-implemented): what this computer's work holds now,
 * by workspace, then each chat in it and its processes; the app's own processes; and what closed sessions left
 * running. Read every 2 s while it shows (Orca's `POLL_MS`), each row with its last readings as a small line. Read
 * only: ending or sleeping anything stays with All sessions › Resources.
 */
import { Moon, Square } from "lucide-react";
import { type ReactNode, useCallback, useEffect, useState } from "react";
import type {
	ResourceProcess,
	ResourceSession,
	ResourcesAction,
	ResourcesActionResult,
	ResourceUsage,
} from "../../../shared/ipc-types";
import { basename, formatBytes } from "../../lib/format";
import { useT } from "../../lib/i18n";
import { pollWhileVisible } from "../../lib/visible-poll";
import { toast } from "../../stores/toast";
import { ConfirmDialog, EmptyState, IconButton, InlineNotice } from "../common";
import { useConfirming } from "./confirming";
import { ResourceRow, Sparkline } from "./ResourceRow";

/** How often the popover reads again while it shows (Orca's `POLL_MS`). */
export const MEMORY_READ_EVERY_MS = 2_000;

type Translate = ReturnType<typeof useT>;

/** `key` for any count, `key.one` for one. */
function counted(t: Translate, key: string, count: number): string {
	return count === 1 ? t(`${key}.one`) : t(key, { count });
}

function sessionName(session: ResourceSession): string {
	return session.label || basename(session.sessionPath) || session.tag.slice(0, 8);
}

function processRows(t: Translate, processes: readonly ResourceProcess[], depth: number) {
	return processes.map(process => (
		<ResourceRow
			attrs={{ "data-resource-process": process.pid }}
			bytes={process.bytes}
			depth={depth}
			detail={String(process.pid)}
			key={process.pid}
			mono
			name={process.omp ? t("board.resources.omp", { name: process.name }) : process.name}
		/>
	));
}

/** An action waiting for the person's confirm: what it stops and what it keeps, by name. */
interface Pending {
	title: string;
	message: ReactNode;
	kept: string;
	confirm: string;
	action: ResourcesAction;
}

/** Names of processes, the first few, then how many more. */
function names(processes: readonly ResourceProcess[]): string {
	const shown = processes.slice(0, 4).map(process => `${process.name} (${process.pid})`);
	return processes.length > 4 ? `${shown.join(", ")} +${processes.length - 4}` : shown.join(", ");
}

function told(t: Translate, result: ResourcesActionResult): void {
	if (result.kind === "slept")
		toast({
			variant: result.kept.length > 0 ? "warning" : "success",
			message: [
				t("resources.sleep.done", { slept: result.slept.length, kept: result.kept.length }),
				...result.kept.map(tab => `${tab.label}: ${t(`resources.sleep.reason.${tab.reason}`)}`),
			].join(" · "),
		});
	else if (result.kind === "ended")
		toast({
			variant: result.left.length > 0 ? "warning" : "success",
			message:
				result.left.length > 0
					? t("resources.end.left", { count: result.ended.length, left: result.left.length })
					: t("resources.end.done", { count: result.ended.length }),
		});
	else if (result.kind === "failed")
		toast({ variant: "warning", message: t("resources.action.failed", { message: result.message }) });
}

export function MemoryPane({ initial }: { initial?: ResourceUsage | null }) {
	const t = useT();
	const [usage, setUsage] = useState<ResourceUsage | null>(initial ?? null);
	const [failed, setFailed] = useState(false);
	const [open, setOpen] = useState<ReadonlySet<string>>(new Set());
	const read = useCallback(() => {
		window.omp.sessions.use("workspaces").then(
			next => {
				setFailed(next === null);
				if (next) setUsage(next);
			},
			() => setFailed(true),
		);
	}, []);
	useEffect(() => {
		read();
		return pollWhileVisible(read, MEMORY_READ_EVERY_MS);
	}, [read]);
	const [pending, setPending] = useState<Pending | null>(null);
	const [busy, setBusy] = useState(false);
	useConfirming(pending !== null);
	const run = async (action: ResourcesAction) => {
		setBusy(true);
		const result = await window.omp.sessions
			.act(action)
			.catch((error: unknown) => ({ kind: "failed" as const, message: String(error) }));
		setBusy(false);
		setPending(null);
		told(t, result);
		read();
	};
	const toggle = (key: string) =>
		setOpen(current => {
			const next = new Set(current);
			if (next.has(key)) next.delete(key);
			else next.add(key);
			return next;
		});

	if (!usage)
		return failed ? (
			<InlineNotice title={t("resources.memory.unreadable")} tone="warning" />
		) : (
			<EmptyState size="sm" title={t("resources.memory.reading")} />
		);
	const largest = Math.max(1, usage.app.bytes, usage.closed.bytes, ...usage.workspaces.map(w => w.bytes));
	return (
		<div className="flex min-h-0 flex-col gap-1" data-resources-memory>
			<div className="flex items-center gap-2 px-1 pb-1 text-sc-xs text-(--sc-text-secondary)">
				<span className="min-w-0 flex-1 truncate">
					{t("resources.memory.total", { size: formatBytes(usage.totalBytes) })}
				</span>
				<Sparkline className="w-16" values={usage.history} />
			</div>
			{failed && <InlineNotice title={t("resources.memory.unreadable")} tone="warning" />}
			<ul className="flex flex-col">
				{usage.workspaces.map(workspace => {
					const key = `w:${workspace.path}`;
					return (
						<ResourceRow
							actions={
								workspace.known && workspace.sessions.length > 0 ? (
									<IconButton
										data-resource-sleep={workspace.path}
										icon={<Moon />}
										label={t("resources.sleep.action")}
										onClick={() =>
											setPending({
												title: t("resources.sleep.title", { name: workspace.name || workspace.path }),
												message: t("resources.sleep.message"),
												kept: t("resources.sleep.kept"),
												confirm: t("resources.sleep.confirm"),
												action: { kind: "sleep", path: workspace.path },
											})
										}
										size="sm"
									/>
								) : undefined
							}
							attrs={{ "data-resource-workspace": workspace.path }}
							bytes={workspace.bytes}
							detail={
								workspace.known
									? workspace.repoName && workspace.repoName !== workspace.name
										? workspace.repoName
										: counted(t, "resources.memory.chats", workspace.sessions.length)
									: t("resources.memory.loose")
							}
							history={workspace.history}
							key={key}
							name={workspace.name || workspace.path || t("resources.memory.loose")}
							onToggle={() => toggle(key)}
							open={open.has(key)}
							share={workspace.bytes / largest}
						>
							{workspace.sessions.map(session => {
								const sessionKey = `s:${session.tag}`;
								return (
									<ResourceRow
										actions={
											session.childCount > 0 ? (
												<IconButton
													data-resource-end-session={session.tag}
													icon={<Square />}
													label={t("resources.end.session")}
													onClick={() =>
														setPending({
															title: t("resources.end.sessionTitle", { name: sessionName(session) }),
															message: t("resources.end.sessionMessage", {
																list: names(session.topProcesses.filter(process => !process.omp)),
															}),
															kept: t("resources.end.sessionKept"),
															confirm: t("resources.end.confirm"),
															action: {
																kind: "endSession",
																tag: session.tag,
																picked: true,
																...(session.ompPid !== undefined ? { ompPid: session.ompPid } : {}),
															},
														})
													}
													size="sm"
												/>
											) : undefined
										}
										attrs={{ "data-resource-session": session.tag }}
										bytes={session.totalBytes}
										depth={1}
										detail={counted(t, "resources.processes", session.processCount)}
										history={session.history}
										key={sessionKey}
										name={sessionName(session)}
										onToggle={() => toggle(sessionKey)}
										open={open.has(sessionKey)}
									>
										{processRows(t, session.topProcesses, 2)}
									</ResourceRow>
								);
							})}
						</ResourceRow>
					);
				})}
				{usage.app.processCount > 0 && (
					<ResourceRow
						attrs={{ "data-resource-app": true }}
						bytes={usage.app.bytes}
						detail={counted(t, "resources.processes", usage.app.processCount)}
						history={usage.app.history}
						name={t("resources.memory.app")}
						onToggle={() => toggle("app")}
						open={open.has("app")}
						share={usage.app.bytes / largest}
					>
						{processRows(t, usage.app.topProcesses, 1)}
					</ResourceRow>
				)}
				{usage.closed.processCount > 0 && (
					<ResourceRow
						actions={
							<IconButton
								data-resource-end-closed
								icon={<Square />}
								label={t("resources.end.closed")}
								onClick={() =>
									setPending({
										title: t("resources.end.closedTitle"),
										message: t("resources.end.closedMessage", {
											list: names(usage.closed.groups.flatMap(group => group.topProcesses)),
										}),
										kept: t("resources.end.closedKept"),
										confirm: t("resources.end.confirm"),
										action: { kind: "endAll" },
									})
								}
								size="sm"
							/>
						}
						attrs={{ "data-resource-closed": true }}
						title={t("resources.memory.closedDetail")}
						bytes={usage.closed.bytes}
						detail={counted(t, "resources.processes", usage.closed.processCount)}
						history={usage.closed.history}
						name={t("resources.memory.closed")}
						onToggle={() => toggle("closed")}
						open={open.has("closed")}
						share={usage.closed.bytes / largest}
					>
						{processRows(
							t,
							usage.closed.groups.flatMap(group => group.topProcesses),
							1,
						)}
					</ResourceRow>
				)}
			</ul>
			<ConfirmDialog
				busy={busy}
				confirmLabel={pending?.confirm}
				message={
					pending ? (
						<span className="flex flex-col gap-1" data-resource-confirm>
							<span>{pending.message}</span>
							<span>{pending.kept}</span>
						</span>
					) : null
				}
				onCancel={busy ? null : () => setPending(null)}
				onConfirm={pending ? () => void run(pending.action) : undefined}
				open={pending !== null}
				title={pending?.title ?? ""}
			/>
			{usage.workspaces.length === 0 && (
				<p className="px-1 text-sc-xs text-(--sc-text-muted)">{t("board.resources.none")}</p>
			)}
		</div>
	);
}
