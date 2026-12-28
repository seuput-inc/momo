/**
 * Memory › Sessions: the recent captured sessions with their observation counts. A session opens its raw
 * observations (prompts, tool calls, stops) read-only, 50 a page.
 */
import { ListTree } from "lucide-react";
import { useState } from "react";
import type {
	AiMemoryObservation,
	AiMemoryObservations,
	AiMemoryProjectRef,
	AiMemorySession,
} from "../../../../shared/ai-memory";
import { pathBaseName } from "../../../../shared/project-origin";
import { useBotFolderName } from "../../../lib/bot-folder-name";
import { formatTimeAgo } from "../../../lib/format";
import { useT } from "../../../lib/i18n";
import { Badge, Button, CopyButton, ListRow, TimeAgo } from "../../common";
import { HOME_AGENT, knownLabel, MemoryMasterDetail, MemoryReadState } from "./memory-ui";
import { projectKey, useMemoryRead } from "./use-memory-read";

const PAGE = 50;
const LONG = 400;

/** ai-memory's observation kinds with a label of their own; a kind a newer server adds shows as is. */
const OBSERVATION_KINDS = new Set([
	"session-start",
	"user-prompt",
	"pre-tool-use",
	"post-tool-use",
	"pre-compact",
	"post-compaction",
	"notification",
	"stop",
	"session-end",
	"other",
]);

export function MemorySessions({ project }: { project: AiMemoryProjectRef }) {
	const t = useT();
	const botFolderName = useBotFolderName();
	const read = useMemoryRead<AiMemorySession[]>(`sessions/${projectKey(project)}`, () =>
		window.omp.aiMemory.sessions(project),
	);
	const [openId, setOpenId] = useState<string | null>(null);
	const chosen = (read.data ?? []).find(session => session.id === openId) ?? null;

	const list = (
		<div className="flex flex-col gap-0.5" data-memory-sessions-list>
			<p className="flex items-center gap-1 px-1 pb-3 text-sc-md text-(--sc-text-muted)">
				{t("memory.sessions.title")}
			</p>
			<MemoryReadState
				empty={Boolean(read.data && read.data.length === 0)}
				emptyText={t("memory.sessions.empty")}
				read={read}
			/>
			{(read.data ?? []).map(session => {
				const botName = botFolderName(session.cwd);
				const name = botName ?? pathBaseName(session.cwd);
				const count = t("memory.sessions.total", { count: session.observations });
				return (
					<ListRow
						key={session.id}
						meta={
							<span className="flex items-center gap-2">
								{!session.endedAt && <Badge variant="info">{t("memory.sessions.open")}</Badge>}
								{session.consolidation &&
									session.consolidation !== "completed" &&
									session.consolidation !== "superseded" && (
										<Badge variant={session.consolidation === "failed" ? "error" : "muted"}>
											{t(`memory.sessions.job.${session.consolidation}`)}
										</Badge>
									)}
								<span className="flex items-center gap-0.5" title={count}>
									<ListTree aria-hidden className="size-(--sc-icon-sm)" />
									<span aria-hidden>{session.observations}</span>
									<span className="sr-only">{count}</span>
								</span>
								{session.startedAt && <TimeAgo iso={session.startedAt} />}
							</span>
						}
						onClick={() => setOpenId(session.id)}
						rowProps={{ "data-memory-session": session.id }}
						selected={session.id === openId}
						title={session.agent === HOME_AGENT ? name : `${session.agent} · ${name}`}
						titleText={botName ?? session.cwd}
					/>
				);
			})}
		</div>
	);

	return (
		<MemoryMasterDetail
			backLabel={t("memory.tab.sessions")}
			detail={
				chosen ? (
					<Observations
						folderLabel={botFolderName(chosen.cwd) ?? chosen.cwd}
						key={chosen.id}
						project={project}
						session={chosen}
					/>
				) : null
			}
			label={t("memory.tab.sessions")}
			list={list}
			onBack={() => setOpenId(null)}
			open={chosen !== null}
			pickText={t("memory.sessions.pick")}
		/>
	);
}

function Observations({
	folderLabel,
	project,
	session,
}: {
	folderLabel: string;
	project: AiMemoryProjectRef;
	session: AiMemorySession;
}) {
	const t = useT();
	const [offset, setOffset] = useState(0);
	const read = useMemoryRead<AiMemoryObservations>(`observations/${projectKey(project)}/${session.id}/${offset}`, () =>
		window.omp.aiMemory.observations(project, session.id, offset),
	);
	const data = read.data;
	const total = data?.total ?? session.observations;
	return (
		<section className="flex min-w-0 flex-col gap-2 p-3" data-memory-observations={session.id}>
			<header className="flex min-w-0 flex-wrap items-center gap-x-2 gap-y-1 text-sc-xs text-(--sc-text-muted)">
				<span className="font-mono">{session.id.slice(0, 8)}</span>
				<CopyButton label={t("memory.sessions.copyId")} text={session.id} />
				{session.agent !== HOME_AGENT && <span>{session.agent}</span>}
				<span className="min-w-0 truncate" title={folderLabel}>
					{folderLabel}
				</span>
			</header>
			<MemoryReadState read={read} widths={[90, 70, 80]} />
			{data?.observations.map(observation => (
				<ObservationBlock key={observation.id} observation={observation} />
			))}
			{data && total > PAGE && (
				<div className="flex items-center gap-2" data-memory-observations-pager>
					<Button
						disabled={offset === 0}
						onClick={() => setOffset(Math.max(0, offset - PAGE))}
						size="sm"
						variant="secondary"
					>
						{t("memory.sessions.previous")}
					</Button>
					<span className="text-sc-xs tabular-nums text-(--sc-text-muted)">
						{offset + 1}–{Math.min(total, offset + PAGE)} / {total}
					</span>
					<Button
						disabled={offset + PAGE >= total}
						onClick={() => setOffset(offset + PAGE)}
						size="sm"
						variant="secondary"
					>
						{t("memory.sessions.next")}
					</Button>
				</div>
			)}
		</section>
	);
}

function ObservationBlock({ observation }: { observation: AiMemoryObservation }) {
	const t = useT();
	const [more, setMore] = useState(false);
	const long = observation.body.length > LONG;
	const shown = long && !more ? `${observation.body.slice(0, LONG)}…` : observation.body;
	return (
		<div
			className="flex min-w-0 flex-col gap-0.5 border-b border-(--sc-line) pb-2"
			data-memory-observation={observation.id}
		>
			<p className="flex min-w-0 items-center gap-2 text-sc-md text-(--sc-text-muted)">
				<Badge variant="muted">
					{knownLabel(t, "memory.observation.kind", OBSERVATION_KINDS, observation.kind)}
				</Badge>
				<span>{formatTimeAgo(observation.createdAt)}</span>
				<span className="min-w-0 truncate text-sc-sm text-(--sc-text)">{observation.title}</span>
			</p>
			{observation.body && (
				<pre className="max-h-48 overflow-auto font-mono text-sc-xs break-words whitespace-pre-wrap text-(--sc-text-secondary)">
					{shown}
				</pre>
			)}
			{long && (
				<Button
					className="self-start"
					aria-expanded={more}
					onClick={() => setMore(value => !value)}
					size="sm"
					variant="ghost"
				>
					{t(more ? "memory.sessions.less" : "memory.sessions.more")}
				</Button>
			)}
		</div>
	);
}
