/**
 * The Resources popover's Memory tab (after Orca's resource usage popover, stablyai/orca
 * `components/status-bar/resources/popover/*` at d75eb51c, MIT; re-implemented): what this computer's work holds now,
 * by workspace, then each chat in it and its processes; the app's own processes; and what closed sessions left
 * running. Read every 2 s while it shows (Orca's `POLL_MS`), each row with its last readings as a small line. Read
 * only: ending or sleeping anything stays with All sessions › Resources.
 */
import { useCallback, useEffect, useState } from "react";
import type { ResourceProcess, ResourceSession, ResourceUsage } from "../../../shared/ipc-types";
import { basename, formatBytes } from "../../lib/format";
import { useT } from "../../lib/i18n";
import { pollWhileVisible } from "../../lib/visible-poll";
import { EmptyState, InlineNotice } from "../common";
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
			{usage.workspaces.length === 0 && (
				<p className="px-1 text-sc-xs text-(--sc-text-muted)">{t("board.resources.none")}</p>
			)}
		</div>
	);
}
