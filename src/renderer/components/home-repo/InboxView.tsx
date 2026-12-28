/**
 * What the curator does by itself, and what needs a person: waiting proposals with one button to run it now, every
 * commit with its changes and an undo, conflicts to settle, and the gaps in what is written. Nothing here asks for an
 * approval: a proposal is applied by the curator, and a commit is undone by a commit that reverses it.
 */
import { BookCheck, GitCommitHorizontal, HeartPulse, RefreshCw, Settings2, Sparkles, Undo2 } from "lucide-react";
import { type ReactNode, useEffect, useMemo, useRef, useState } from "react";
import type { HomeConflict, HomeCurator, HomeProposal, HomeReceipt } from "../../../shared/home-repo";
import { useShellMode } from "../../hooks/use-shell-mode";
import { formatClock, formatClockFull, uiLocale } from "../../lib/format";
import { openSettingsOf } from "../../lib/settings-device";
import { hidden, pollWhileVisible } from "../../lib/visible-poll";
import { fill, type HomeWords, useHomeWords } from "../../locales/home-repo";
import { type HomeInboxTab, useHomeRepoStore } from "../../stores/home-repo";
import { toast } from "../../stores/toast";
import {
	Badge,
	type BadgeVariant,
	Button,
	Chip,
	EmptyState,
	InlineNotice,
	LinkButton,
	ListRow,
	MasterDetail,
	SectionLabel,
	Tabs,
	Tooltip,
} from "../common";
import { DiffLines, parseRepositoryDiff } from "../panels/scm/DiffLines";
import { BlockedFiles } from "./BlockedFiles";
import { CommitRow, useLearnedCommits } from "./DocumentAside";
import { knowledgeGaps } from "./graph-model";
import { errorText, mayManage, maySave, reportFailure, useHomeAction } from "./home-actions";
import { MergeEditor } from "./MergeEditor";
import { merge3 } from "./merge3";
import { PipelineStatus } from "./PipelineStatus";
import { Rows } from "./Rows";
import { type HomeReading, useHomeRead, useHomeRevision } from "./use-home-read";

const PAGE = 100;
const GAP_NODES = 10_000;

export function InboxView({ leading, onMissing }: { leading: ReactNode; onMissing: (name: string) => void }) {
	const words = useHomeWords();
	const tab = useHomeRepoStore(state => state.inboxTab);
	const pending = useHomeRepoStore(state => state.snapshot?.pendingProposals ?? 0);
	const conflicted = useHomeRepoStore(state => state.snapshot?.sync === "conflict");
	const blocked = useHomeRepoStore(state => state.blocked);
	const action = useHomeAction(words);
	const label: Record<HomeInboxTab, string> = {
		proposals: words.proposals,
		history: words.learning,
		conflicts: words.conflicts,
		gaps: words.gaps,
	};
	return (
		<div className="flex min-h-0 flex-1 flex-col" data-home-inbox={tab}>
			<div className="omp-home-inbox-top flex shrink-0 flex-wrap items-center gap-x-2 gap-y-1 px-1.5 pt-0.5">
				<div className="flex min-w-0 items-center gap-1">
					{leading}
					<div className="min-w-0 flex-1">
						<Tabs
							activeId={tab}
							ariaLabel={words.inbox}
							compact
							onChange={id => useHomeRepoStore.getState().show("inbox", id as HomeInboxTab)}
							tabs={(Object.keys(label) as HomeInboxTab[]).map(id => ({
								id,
								label: label[id],
								badge:
									id === "proposals" && pending > 0
										? pending
										: id === "conflicts" && conflicted
											? "!"
											: undefined,
							}))}
						/>
					</div>
				</div>
				<AutomationChip running={action.busy !== null} />
			</div>
			<HealthBar {...action} />
			{blocked && (
				<div className="max-h-[45%] shrink-0 overflow-y-auto border-b border-(--sc-line) px-3 py-1">
					<BlockedFiles blocked={blocked} />
				</div>
			)}
			{tab === "proposals" && <Proposals {...action} />}
			{tab === "history" && <History />}
			{tab === "conflicts" && <Conflicts />}
			{tab === "gaps" && <Gaps onMissing={onMissing} />}
		</div>
	);
}

function AutomationChip({ running }: { running: boolean }) {
	const words = useHomeWords();
	const automation = useHomeRepoStore(state => state.snapshot?.automation);
	// A manual run's lease can start and finish before the next minute tick.
	useEffect(() => {
		const refresh = () => void useHomeRepoStore.getState().refresh();
		if (!hidden()) refresh();
		return pollWhileVisible(refresh, running ? 3_000 : 60_000);
	}, [running]);
	if (!automation) return null;
	const { lastSyncAt, curatorDevice, jitHits, autoSkills } = automation;
	const device = curatorDevice === "local" ? words.localDevice : curatorDevice?.name || "—";
	const hits = jitHits.toLocaleString(uiLocale());
	const skills = autoSkills.toLocaleString(uiLocale());
	const summary = fill(words.automation, { time: formatClockFull(lastSyncAt) || "—", device, hits, skills });
	return (
		<div className="flex min-w-0 max-w-md px-1.5">
			<Chip data-home-automation icon={<RefreshCw aria-hidden />} tooltip={summary}>
				<span aria-label={summary} className="flex items-center gap-1.5 tabular-nums" role="group">
					<span data-home-sync-at>{formatClock(lastSyncAt) || "—"}</span>
					<span aria-hidden>·</span>
					<span>{words.curatorDevice}</span>
					<bdi className="truncate" data-home-device>
						{device}
					</bdi>
					<span aria-hidden>·</span>
					<span data-home-jit>{fill(words.jitHits, { n: hits })}</span>
					<span aria-hidden>·</span>
					<span data-home-skills>{fill(words.autoSkills, { n: skills })}</span>
				</span>
			</Chip>
		</div>
	);
}

function HealthBar({ busy, run }: ReturnType<typeof useHomeAction>) {
	const words = useHomeWords();
	const revision = useHomeRevision();
	const pending = useHomeRepoStore(state => state.snapshot?.pendingProposals);
	const reading = useHomeRead({ op: "health" as const }, `${revision}:${pending}`);
	const health = reading.data;
	if (!health || reading.error !== null)
		return (
			<div className="shrink-0 px-3">
				<Waiting empty={null} reading={reading} rows={1} />
			</div>
		);
	const count = (n: number) => n.toLocaleString(uiLocale());
	const { samples } = health;
	const metrics = [
		["orphans", samples.orphans],
		["brokenLinks", samples.brokenLinks],
		["staleDocs", samples.staleDocs],
		["duplicateCandidates", samples.duplicateCandidates.map(pair => pair.join(" ↔ "))],
	] as const;
	const score = fill(words.health, { n: count(health.score) });
	return (
		<div
			aria-label={score}
			className="flex shrink-0 flex-wrap items-center gap-1.5 border-b border-(--sc-line) px-3 py-1.5 tabular-nums [--hit-gap-x:6px] [--hit-gap-y:12px] max-sm:[&>[data-home-metric]]:px-1"
			data-home-health
			role="group"
		>
			<Badge
				data-home-score
				leading={<HeartPulse aria-hidden />}
				variant={health.score === 100 ? "success" : "info"}
			>
				{score}
			</Badge>
			{metrics.map(([key, paths]) => (
				<Chip data-home-metric={key} key={key} tooltip={paths.join("\n") || undefined}>
					{words[key]} {count(health[key])}
				</Chip>
			))}
			<Chip data-home-metric="proposals" tone={health.quarantined ? "warning" : "default"}>
				{fill(words.proposalCounts, { held: count(health.quarantined), pending: count(health.pending) })}
			</Chip>
			{mayManage() && (
				<Button
					className="ml-auto"
					data-home-refactor
					disabled={busy !== null}
					icon={<BookCheck className="max-sm:hidden" />}
					loading={busy === "runRefactor"}
					onClick={() =>
						void run(
							{ op: "runRefactor" },
							{
								title: words.refactorFailed,
								done: ({ refactored }) =>
									refactored ? fill(words.refactored, { n: count(refactored) }) : words.noRepairs,
							},
						)
					}
					size="sm"
				>
					{busy === "runRefactor" ? words.refactoring : words.refactor}
				</Button>
			)}
		</div>
	);
}

/** The states every list here goes through before it has rows. */
function Waiting({ reading, empty, rows = 5 }: { reading: HomeReading<unknown>; empty: string | null; rows?: number }) {
	const words = useHomeWords();
	if (reading.error !== null)
		return (
			<InlineNotice
				action={
					<Button onClick={reading.retry} size="sm">
						{words.retry}
					</Button>
				}
				title={errorText(words, reading.error, words.readFailed)}
				tone="warning"
			/>
		);
	if (reading.data === null) return <Rows count={rows} />;
	return empty === null ? null : <EmptyState size="sm" title={empty} />;
}

const STATE_TONE: Partial<Record<HomeReceipt["state"], BadgeVariant>> = { published: "success", rejected: "warning" };

function ProposalRow({ receipt }: { receipt: HomeReceipt }) {
	const words = useHomeWords();
	const { proposal, state, reason } = receipt;
	const kind: HomeProposal["kind"] = proposal.kind;
	return (
		<ListRow
			description={reason ?? `${proposal.problem} → ${proposal.resolution}`}
			descriptionLines={2}
			leading={
				<span className="flex w-14 shrink-0">
					<Badge size="xs" variant="muted">
						{words.kinds[kind]}
					</Badge>
				</span>
			}
			meta={
				<Badge size="xs" variant={STATE_TONE[state] ?? "info"}>
					{words.states[state]}
				</Badge>
			}
			size="sm"
			title={proposal.title}
			tooltip={[...proposal.appliesTo, ...proposal.evidence].join(" · ") || undefined}
		/>
	);
}

function curatorLabel(words: HomeWords, curator?: HomeCurator) {
	return curator?.mode === "ai" ? fill(words.curatorAi, { model: curator.model }) : words.curatorRules;
}

function Proposals({ busy, run }: ReturnType<typeof useHomeAction>) {
	const words = useHomeWords();
	const revision = useHomeRevision();
	const curator = useHomeRepoStore(state => state.snapshot?.curator);
	const label = curatorLabel(words, curator);
	const settings = `${words.curatorSettings} · ${label}`;
	const pending = useHomeRepoStore(state => state.snapshot?.pendingProposals ?? 0);
	const inbox = useHomeRead({ op: "inbox" as const, limit: PAGE }, `${revision}:${pending}`);
	const learning = useHomeRead({ op: "learning" as const, limit: PAGE }, `${revision}:${pending}`);
	const receipts = inbox.data?.receipts ?? [];
	const refused = (learning.data?.receipts ?? []).filter(({ state }) => state === "rejected");
	return (
		<div className="min-h-0 flex-1 overflow-y-auto p-2">
			<div className="mb-1 flex flex-wrap items-center gap-x-3 gap-y-1.5 px-1 py-1.5 [--hit-gap-x:12px] [--hit-gap-y:12px] max-sm:gap-y-3">
				{mayManage() && (
					<Button
						data-home-curate
						disabled={receipts.length === 0 || busy !== null}
						icon={<Sparkles />}
						loading={busy === "runCurator"}
						onClick={() => void run({ op: "runCurator" }).then(inbox.retry)}
						size="sm"
						variant="primary"
					>
						{busy === "runCurator" ? words.curating : words.curate}
					</Button>
				)}
				<Chip
					actionLabel={settings}
					className="shrink!"
					data-home-curator={curator?.mode ?? "rules"}
					icon={<Settings2 aria-hidden />}
					onClick={() =>
						void openSettingsOf(undefined, "orchestration:curator").catch(error =>
							reportFailure(words, words.failed, error),
						)
					}
					tooltip={settings}
				>
					{label}
				</Chip>
				<PipelineStatus />
			</div>
			<Waiting empty={receipts.length === 0 && refused.length === 0 ? words.noProposals : null} reading={inbox} />
			{receipts.map((receipt, at) => (
				<ProposalRow key={`${receipt.created}:${at}`} receipt={receipt} />
			))}
			{refused.length > 0 && (
				<section aria-label={words.rejected} className="mt-2">
					<SectionLabel className="px-2" count={refused.length}>
						{words.rejected}
					</SectionLabel>
					{refused.map((receipt, at) => (
						<ProposalRow key={`${receipt.created}:${at}`} receipt={receipt} />
					))}
				</section>
			)}
		</div>
	);
}

function History() {
	const words = useHomeWords();
	const revision = useHomeRevision();
	const phone = useShellMode() === "phone";
	const [limit, setLimit] = useState(PAGE);
	const history = useHomeRead({ op: "history" as const, limit }, revision);
	const learned = useLearnedCommits();
	const picked = useHomeRepoStore(state => state.commit);
	const commits = history.data?.commits ?? [];
	// A document's own history can name a commit older than the rows here.
	const oid = picked ?? (phone ? null : (commits[0]?.oid ?? null));
	const show = (commit: string | null) => useHomeRepoStore.getState().show("inbox", "history", commit);
	return (
		<MasterDetail
			className="min-h-0 flex-1"
			detail={
				oid ? (
					<CommitChanges curator={learned.get(oid)} key={oid} oid={oid} />
				) : (
					<EmptyState size="sm" title={words.pickCommit} />
				)
			}
			label={words.learning}
			list={
				<div className="min-h-0 flex-1 overflow-y-auto p-1.5" data-home-commits>
					<Waiting empty={commits.length === 0 ? words.noHistory : null} reading={history} />
					{commits.map(commit => (
						<CommitRow
							commit={commit}
							key={commit.oid}
							learned={learned.has(commit.oid)}
							onClick={() => show(commit.oid)}
							selected={commit.oid === oid}
						/>
					))}
					{commits.length >= limit && (
						<Button className="w-full" onClick={() => setLimit(limit + PAGE)} size="sm" variant="ghost">
							{words.more}
						</Button>
					)}
				</div>
			}
			onBack={() => show(null)}
			open={phone && picked !== null}
		/>
	);
}

interface FileChange {
	path: string;
	diff: string;
}

/** A commit's diff by file: `diff --git a/x b/x` opens each one. */
export function filesOf(diff: string): FileChange[] {
	return diff
		.split(/^(?=diff --git )/m)
		.filter(part => part.startsWith("diff --git "))
		.map(part => {
			const named = /^\+\+\+ (?:b\/)?(.+?)\t?$/m.exec(part)?.[1];
			const before = /^--- (?:a\/)?(.+?)\t?$/m.exec(part)?.[1];
			const header = / b\/(.+)$/m.exec(part.split("\n", 1)[0] ?? "")?.[1];
			const path = [named, before, header].find(item => item && item !== "/dev/null") ?? "";
			return { path, diff: part };
		});
}

function CommitChanges({ oid, curator }: { oid: string; curator?: HomeCurator }) {
	const words = useHomeWords();
	const engine = curator && curatorLabel(words, curator);
	const revision = useHomeRevision();
	const diff = useHomeRead({ op: "diff" as const, oid }, "");
	const history = useHomeRead({ op: "history" as const, limit: PAGE }, revision);
	const commit = history.data?.commits.find(item => item.oid === oid);
	const head = useHomeRepoStore(state => state.snapshot?.head ?? null);
	const nodes = useHomeRepoStore(state => state.nodes);
	const { busy, run } = useHomeAction(words);
	const files = useMemo(
		() => filesOf(diff.data?.diff ?? "").map(file => ({ path: file.path, lines: parseRepositoryDiff(file.diff) })),
		[diff.data],
	);
	const [scroller, setScroller] = useState<HTMLDivElement | null>(null);
	return (
		<div className="flex min-h-0 min-w-0 flex-1 flex-col" data-home-commit={oid}>
			<div className="flex h-9 shrink-0 items-center gap-2 border-b border-(--sc-line) px-3">
				<GitCommitHorizontal aria-hidden className="size-(--sc-icon-sm) shrink-0 text-(--sc-text-muted)" />
				<span className="min-w-0 flex-1 truncate text-sc-sm font-medium">
					{commit?.subject ?? oid.slice(0, 10)}
				</span>
				{engine && (
					<Tooltip content={engine}>
						<Badge className="max-w-[40%]!" data-home-commit-curator={curator.mode} truncate>
							{engine}
						</Badge>
					</Tooltip>
				)}
				{mayManage() && head && (
					<Button
						data-home-revert
						icon={<Undo2 />}
						loading={busy === oid}
						onClick={() =>
							void run(
								{ op: "revert", oid, expectedHead: head },
								{ title: words.revertFailed, done: words.reverted },
							).then(done => done && useHomeRepoStore.getState().show("inbox", "history", null))
						}
						size="sm"
					>
						{words.revert}
					</Button>
				)}
			</div>
			<div className="min-h-0 flex-1 overflow-y-auto" ref={setScroller}>
				<div>
					<Waiting empty={diff.data && files.length === 0 ? words.noTextChange : null} reading={diff} />
					{files.map(file => (
						<section aria-label={file.path} key={file.path}>
							<div className="px-3 py-1.5 text-sc-sm">
								{nodes.some(node => node.path === file.path) ? (
									<LinkButton onClick={() => useHomeRepoStore.getState().open(file.path)}>
										{file.path}
									</LinkButton>
								) : (
									<span className="text-(--sc-text-muted)">{file.path}</span>
								)}
							</div>
							<DiffLines inFlow lines={file.lines} path={file.path} scroller={scroller} />
						</section>
					))}
				</div>
			</div>
		</div>
	);
}

function Conflicts() {
	const words = useHomeWords();
	const revision = useHomeRevision();
	const sync = useHomeRepoStore(state => state.snapshot?.sync);
	const reading = useHomeRead({ op: "conflicts" as const }, `${revision}:${sync}`);
	const conflicts = reading.data?.conflicts ?? [];
	return (
		<div className="min-h-0 flex-1 overflow-y-auto p-3">
			<Waiting empty={conflicts.length === 0 ? words.noConflicts : null} reading={reading} />
			{conflicts.map(conflict => (
				<Conflict conflict={conflict} key={`${conflict.path}:${conflict.remoteHead}`} onDone={reading.retry} />
			))}
		</div>
	);
}

function Conflict({ conflict, onDone }: { conflict: HomeConflict; onDone: () => void }) {
	const words = useHomeWords();
	const { path, base, remote } = conflict;
	// Words typed over this computer's version and refused since are its newest text: they are settled here too.
	const local = useHomeRepoStore(state => state.drafts[path]?.text) ?? conflict.local;
	const [busy, setBusy] = useState(false);
	const alive = useRef(true);
	useEffect(() => {
		alive.current = true;
		return () => {
			alive.current = false;
		};
	}, []);
	const parts = useMemo(() => {
		// A version that is gone has nothing to merge line by line: the choice is the whole document.
		if (local === null || remote === null || base === null)
			return [{ kind: "conflict" as const, base: base ?? "", local: local ?? "", remote: remote ?? "" }];
		return merge3(base, local, remote);
	}, [base, local, remote]);
	const resolve = async (markdown: string) => {
		setBusy(true);
		try {
			await useHomeRepoStore.getState().resolveConflict(conflict, markdown);
			toast({ variant: "success", message: words.resolved });
			if (alive.current) onDone();
		} catch (error) {
			reportFailure(words, words.failed, error);
		} finally {
			if (alive.current) setBusy(false);
		}
	};
	return (
		<section aria-label={path} className="mb-3" data-home-conflict={path}>
			<h3 className="mb-1 truncate text-sc-sm font-medium">{path}</h3>
			{maySave() && <MergeEditor busy={busy} onResolve={text => void resolve(text)} parts={parts} path={path} />}
		</section>
	);
}

function Gaps({ onMissing }: { onMissing: (name: string) => void }) {
	const words = useHomeWords();
	const revision = useHomeRevision();
	const graph = useHomeRead({ op: "graph" as const, limit: GAP_NODES }, revision);
	const gaps = useMemo(() => graph.data && knowledgeGaps(graph.data.nodes, graph.data.edges), [graph.data]);
	const open = useHomeRepoStore.getState().open;
	const nothing = gaps && gaps.missing.length + gaps.orphans.length + gaps.unreadable.length === 0;
	const documents = (label: string, items: { path: string; title: string }[], name: string) =>
		items.length > 0 && (
			<section aria-label={label} data-home-gap={name}>
				<SectionLabel className="px-2 pt-2" count={items.length}>
					{label}
				</SectionLabel>
				{items.slice(0, PAGE).map(({ path, title }) => (
					<ListRow key={path} meta={path} onClick={() => open(path)} size="sm" title={title} />
				))}
			</section>
		);
	return (
		<div className="min-h-0 flex-1 overflow-y-auto p-1.5">
			<Waiting empty={nothing ? words.noGaps : null} reading={graph} />
			{gaps && gaps.missing.length > 0 && (
				<section aria-label={words.wanted} data-home-gap="missing">
					<SectionLabel className="px-2 pt-1" count={gaps.missing.length}>
						{words.wanted}
					</SectionLabel>
					{gaps.missing.slice(0, PAGE).map(({ name, sources }) => (
						<ListRow
							description={sources.slice(0, 4).join(", ")}
							key={name}
							meta={fill(words.wantedBy, { n: sources.length })}
							onClick={maySave() ? () => onMissing(name) : undefined}
							size="sm"
							title={maySave() ? fill(words.createLinked, { name }) : name}
						/>
					))}
				</section>
			)}
			{gaps && documents(words.unlinked, gaps.orphans, "orphans")}
			{gaps && documents(words.unreadable, gaps.unreadable, "unreadable")}
		</div>
	);
}
