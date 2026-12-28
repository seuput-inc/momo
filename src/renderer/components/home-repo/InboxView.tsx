/**
 * What needs a person, and what the curator does by itself, as one list: conflicts to settle, waiting proposals with one
 * button to run it now, and the gaps in what is written. A part with nothing in it takes no room. Nothing here asks for
 * an approval: a proposal is applied by the curator, and the history undoes a commit by one that reverses it.
 */
import { BookCheck, HeartPulse, Settings2, Sparkles } from "lucide-react";
import { type ReactNode, useEffect, useMemo, useRef, useState } from "react";
import type { HomeConflict, HomeHealth, HomeReceipt } from "../../../shared/home-repo";
import { formatClockFull, uiLocale } from "../../lib/format";
import { openSettingsOf } from "../../lib/settings-device";
import { hidden, pollWhileVisible } from "../../lib/visible-poll";
import { fill, type HomeWords, useHomeWords } from "../../locales/home-repo";
import { homeError, useHomeRepoStore } from "../../stores/home-repo";
import { toast } from "../../stores/toast";
import { Badge, Button, Chip, EmptyState, ListRow, SectionLabel, Tooltip } from "../common";
import { BlockedFiles } from "./BlockedFiles";
import { ObservationBadge, useNodesByPath } from "./CommitRow";
import { curatorLabel, errorText, mayManage, maySave, reportFailure, useHomeAction } from "./home-actions";
import { MergeEditor } from "./MergeEditor";
import { merge3 } from "./merge3";
import { NextRun, PipelineFlow } from "./PipelineStatus";
import { RowText } from "./RowText";
import { useHomeRead, useHomeRevision } from "./use-home-read";
import type { DocumentFinding, HomeWork } from "./use-home-work";
import { Waiting } from "./Waiting";

const PAGE = 100;
const count = (n: number) => n.toLocaleString(uiLocale());

export function InboxView({
	leading,
	onMissing,
	work: { health, conflicts, graph, documents },
}: {
	leading: ReactNode;
	onMissing: (name: string) => void;
	work: HomeWork;
}) {
	const words = useHomeWords();
	const revision = useHomeRevision();
	const blocked = useHomeRepoStore(state => state.blocked);
	const pending = useHomeRepoStore(state => state.snapshot?.pendingProposals ?? 0);
	const action = useHomeAction(words);
	const inbox = useHomeRead({ op: "inbox" as const, limit: PAGE }, `${revision}:${pending}`);
	// A turn that saved nothing changes no document, only the counters.
	const turns = useHomeRepoStore(({ snapshot }) => {
		const pipeline = snapshot?.automation?.pipeline;
		return pipeline && `${pipeline.completedTurns}:${pipeline.rejected}:${pipeline.published}`;
	});
	const learning = useHomeRead({ op: "learning" as const, limit: PAGE }, `${revision}:${pending}:${turns}`);
	const known = useNodesByPath();
	const receipts = inbox.data?.receipts ?? [];
	const refused = (learning.data?.receipts ?? []).filter(({ state }) => state === "rejected");
	const settling = conflicts.data?.conflicts ?? [];
	const found = health.data;
	const open = useHomeRepoStore.getState().open;
	const titleOf = (path: string) => known.get(path)?.title ?? path;
	const readings = graph ? [inbox, conflicts, graph] : [inbox, conflicts];
	const nothing =
		readings.every(({ data }) => data !== null) &&
		health.data !== null &&
		settling.length + receipts.length + refused.length + documents.count === 0;
	return (
		<div className="flex min-h-0 flex-1 flex-col" data-home-inbox>
			<div
				data-home-bar
				className="flex shrink-0 flex-wrap items-center gap-x-2.5 gap-y-1 border-b border-(--sc-line) px-1.5 py-1.5 [--hit-gap-x:10px] [--hit-gap-y:4px]"
			>
				{leading}
				<Health health={found} running={action.busy !== null} />
				<PipelineFlow summary={learning.data?.summary} />
				<span className="ml-auto flex items-center gap-1.5">
					<CuratorChip />
					{mayManage() && found && health.error === null && <Refactor {...action} />}
				</span>
			</div>
			<div className="omp-home-dense min-h-0 flex-1 overflow-y-auto px-1.5 pb-1.5">
				{blocked && (
					<div className="px-2 pt-1">
						<BlockedFiles blocked={blocked} />
					</div>
				)}
				{health.error !== null && <Waiting empty={null} reading={health} rows={1} />}
				{readings.map(
					(reading, at) => reading.error !== null && <Waiting empty={null} key={at} reading={reading} rows={1} />,
				)}
				{readings.some(({ data, error }) => data === null && error === null) && (
					<Waiting empty={null} reading={{ data: null, error: null, retry: () => {} }} />
				)}
				{nothing && !blocked && <EmptyState size="sm" title={words.nothingWaits} />}
				<Part count={settling.length} label={words.conflicts} name="conflicts">
					{settling.map(conflict => (
						<Conflict
							conflict={conflict}
							key={`${conflict.path}:${conflict.remoteHead}`}
							onDone={conflicts.retry}
						/>
					))}
				</Part>
				<Part
					action={
						mayManage() && (
							<Button
								data-home-curate
								disabled={action.busy !== null}
								icon={<Sparkles />}
								loading={action.busy === "runCurator"}
								onClick={() => void action.run({ op: "runCurator" }).then(inbox.retry)}
								size="sm"
								variant="primary"
							>
								{action.busy === "runCurator" ? words.curating : words.curate}
							</Button>
						)
					}
					count={receipts.length}
					label={words.proposals}
					name="proposals"
				>
					<NextRun />
					{receipts.map((receipt, at) => (
						<ProposalRow key={`${receipt.created}:${at}`} receipt={receipt} />
					))}
				</Part>
				<Part
					count={documents.count}
					label={words.document}
					name="documents"
					rows={documents.count - documents.unnamed}
				>
					{documents.missing.map(({ name, sources }) => (
						<Finding
							detail={sources.slice(0, 4).map(titleOf).join(", ")}
							findings={["brokenLinks"]}
							key={`missing:${name}`}
							onClick={maySave() ? () => onMissing(name) : undefined}
							title={maySave() ? fill(words.createLinked, { name }) : name}
						/>
					))}
					{documents.documents.map(({ path, findings }) => (
						<Finding
							detail={known.has(path) ? path : undefined}
							findings={findings}
							key={path}
							onClick={known.has(path) ? () => open(path) : undefined}
							title={titleOf(path)}
						/>
					))}
					{documents.duplicates.map(([one, other]) => (
						<Finding
							detail={`${one} ↔ ${other}`}
							findings={["duplicateCandidates"]}
							key={`${one}:${other}`}
							onClick={known.has(one) ? () => open(one) : undefined}
							title={`${titleOf(one)} ↔ ${titleOf(other)}`}
						/>
					))}
				</Part>
				<Part count={refused.length} label={words.rejected} name="rejected">
					{refused.map((receipt, at) => (
						<ProposalRow key={`${receipt.created}:${at}`} receipt={receipt} />
					))}
				</Part>
			</div>
		</div>
	);
}

/** One kind of thing to settle under its count; with nothing in it, it is not there. */
function Part({
	name,
	label,
	count: total,
	rows = total,
	action,
	children,
}: {
	name: string;
	label: string;
	count: number;
	/** How many of them are listed, when that is fewer. */
	rows?: number;
	action?: ReactNode;
	children: ReactNode;
}) {
	const words = useHomeWords();
	if (total === 0) return null;
	return (
		<section aria-label={label} data-home-part={name}>
			<SectionLabel action={action} className="px-2 pt-1.5" count={total}>
				{label}
			</SectionLabel>
			{children}
			{total > rows && (
				<p className="px-2 text-sc-xs text-(--sc-text-muted)">
					{fill(words.blockedMore, { n: count(total - rows) })}
				</p>
			)}
		</section>
	);
}

/** A document or a missing page with what is wrong with it. */
function Finding({
	title,
	detail,
	findings,
	onClick,
}: {
	title: string;
	detail?: string;
	findings: readonly (DocumentFinding | "duplicateCandidates")[];
	onClick?: () => void;
}) {
	const words = useHomeWords();
	return (
		<ListRow
			accessibleName="row"
			meta={
				<span className="flex gap-1">
					{findings.map(finding => (
						<Badge data-home-finding={finding} key={finding} size="xs" variant="muted">
							{words[finding]}
						</Badge>
					))}
				</span>
			}
			onClick={onClick}
			size="sm"
			title={<RowText detail={detail} title={title} />}
		/>
	);
}

/** How sound the repository is. Its last sync, the computer that curates it and what was of use are its tooltip. */
function Health({ health, running }: { health: HomeHealth | null; running: boolean }) {
	const words = useHomeWords();
	const automation = useHomeRepoStore(state => state.snapshot?.automation);
	// A manual run's lease can start and finish before the next minute tick.
	useEffect(() => {
		const refresh = () => void useHomeRepoStore.getState().refresh();
		if (!hidden()) refresh();
		return pollWhileVisible(refresh, running ? 3_000 : 60_000);
	}, [running]);
	if (!health) return null;
	const score = fill(words.health, { n: count(health.score) });
	const badge = (
		<Badge data-home-score leading={<HeartPulse aria-hidden />} variant={health.score === 100 ? "success" : "info"}>
			{score}
		</Badge>
	);
	if (!automation) return badge;
	const { lastSyncAt, curatorDevice, jitHits, autoSkills } = automation;
	const summary = fill(words.automation, {
		time: formatClockFull(lastSyncAt) || "—",
		device: curatorDevice === "local" ? words.localDevice : curatorDevice?.name || "—",
		hits: count(jitHits),
		skills: count(autoSkills),
	});
	return (
		<Tooltip content={<span className="whitespace-pre-line">{summary}</span>}>
			<span aria-label={`${score}\n${summary}`} className="flex" data-home-automation role="group" tabIndex={0}>
				{badge}
			</span>
		</Tooltip>
	);
}

function CuratorChip() {
	const words = useHomeWords();
	const curator = useHomeRepoStore(state => state.snapshot?.curator);
	const label = curatorLabel(words, curator);
	const settings = `${words.curatorSettings} · ${label}`;
	return (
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
			{fill(words.curatorIs, { engine: label })}
		</Chip>
	);
}

function Refactor({ busy, run }: ReturnType<typeof useHomeAction>) {
	const words = useHomeWords();
	return (
		<Button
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
	);
}

const EVIDENCE = new Set(["invalid_evidence", "no_verified_check", "failed_check", "evidence_expired"]);

/** The service keeps a code for its own refusals, and a sentence where the curator gave one. */
function reasonText(words: HomeWords, reason: string): string {
	if (EVIDENCE.has(reason)) return words.invalidEvidence;
	// Here it is the chat that may not be saved, not the repository.
	if (reason === "forbidden") return words.outcomes.accessDenied;
	const code = homeError(reason);
	return code === reason ? errorText(words, reason) : reason;
}

function ProposalRow({ receipt }: { receipt: HomeReceipt }) {
	const words = useHomeWords();
	const { proposal, state, reason, evidenceKind } = receipt;
	const moving = state !== "queued" && state !== "rejected";
	return (
		<ListRow
			leading={
				<span className="flex w-14 shrink-0">
					<Badge size="xs" variant="muted">
						{words.kinds[proposal.kind]}
					</Badge>
				</span>
			}
			// The part's own name says that a row waits or was refused.
			meta={
				moving || evidenceKind === "observation" ? (
					<span className="flex gap-1">
						{evidenceKind === "observation" && <ObservationBadge />}
						{moving && (
							<Badge size="xs" variant="info">
								{words.states[state]}
							</Badge>
						)}
					</span>
				) : undefined
			}
			size="sm"
			title={
				<RowText
					detail={
						reason === undefined ? `${proposal.problem} → ${proposal.resolution}` : reasonText(words, reason)
					}
					title={proposal.title}
				/>
			}
			tooltip={[...proposal.appliesTo, ...proposal.evidence].join(" · ") || undefined}
		/>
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
		<section aria-label={path} className="px-2" data-home-conflict={path}>
			<h3 className="mb-1 truncate text-sc-sm font-medium">{path}</h3>
			{maySave() && <MergeEditor busy={busy} onResolve={text => void resolve(text)} parts={parts} path={path} />}
		</section>
	);
}
