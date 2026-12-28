/** Every commit beside its changes, with an undo that makes a reversing commit. */
import { Undo2 } from "lucide-react";
import { type ReactNode, useMemo, useState } from "react";
import type { HomeCommit } from "../../../shared/home-repo";
import { useShellMode } from "../../hooks/use-shell-mode";
import { useHomeWords } from "../../locales/home-repo";
import { readHome, useHomeRepoStore } from "../../stores/home-repo";
import { Badge, Button, EmptyState, LinkButton, MasterDetail, Tooltip } from "../common";
import { DiffLines, parseRepositoryDiff } from "../panels/scm/DiffLines";
import {
	CommitRow,
	commitWords,
	type LearnedCommit,
	ObservationBadge,
	useLearnedCommits,
	useNodesByPath,
} from "./CommitRow";
import { filesOf } from "./commit-changes";
import { curatorLabel, mayManage, reportFailure, useHomeAction } from "./home-actions";
import { useHomeRead, useHomeRevision } from "./use-home-read";
import { Waiting } from "./Waiting";

const PAGE = 100;

export function HistoryView({ leading }: { leading: ReactNode }) {
	const words = useHomeWords();
	const revision = useHomeRevision();
	const phone = useShellMode() === "phone";
	const history = useHomeRead({ op: "history" as const, limit: PAGE }, revision);
	const { busy, run } = useOlder();
	const [older, setOlder] = useState<{ commits: HomeCommit[]; next?: number } | null>(null);
	const learned = useLearnedCommits();
	const nodes = useNodesByPath();
	const picked = useHomeRepoStore(state => state.commit);
	const commits = useMemo(() => {
		// A newer first page pushes its last rows down, into the older ones that were read before it.
		const newest = history.data?.commits ?? [];
		const known = new Set(newest.map(({ oid }) => oid));
		return [...newest, ...(older?.commits.filter(({ oid }) => !known.has(oid)) ?? [])];
	}, [history.data, older]);
	const next = older ? older.next : history.data?.nextOffset;
	// A document's own history can name a commit older than the rows here.
	const oid = picked ?? (phone ? null : (commits[0]?.oid ?? null));
	const show = (commit: string | null) => useHomeRepoStore.getState().show("history", commit);
	return (
		<MasterDetail
			className="omp-home-history min-h-0 flex-1"
			detail={
				oid ? (
					<CommitChanges
						commit={commits.find(item => item.oid === oid)}
						key={oid}
						learned={learned.get(oid)}
						oid={oid}
					/>
				) : (
					<EmptyState size="sm" title={words.pickCommit} />
				)
			}
			label={words.changes}
			list={
				<>
					<div className="flex h-9 shrink-0 items-center gap-1 border-b border-(--sc-line) px-1.5">
						{leading}
						<h2 className="px-1 text-sc-sm font-medium">{words.changes}</h2>
					</div>
					<div className="omp-home-dense min-h-0 flex-1 overflow-y-auto p-1" data-home-commits>
						<Waiting empty={commits.length === 0 ? words.noHistory : null} reading={history} />
						{commits.map(commit => (
							<CommitRow
								commit={commit}
								key={commit.oid}
								learned={learned.get(commit.oid)}
								nodes={nodes}
								onClick={() => show(commit.oid)}
								selected={commit.oid === oid}
							/>
						))}
						{next !== undefined && (
							<Button
								className="w-full"
								loading={busy}
								onClick={() =>
									void run(next).then(
										page =>
											page && setOlder({ commits: [...commits, ...page.commits], next: page.nextOffset }),
									)
								}
								size="sm"
								variant="ghost"
							>
								{words.more}
							</Button>
						)}
					</div>
				</>
			}
			onBack={() => show(null)}
			open={phone && picked !== null}
		/>
	);
}

/** Reads the commits after the first page, one page at a time. */
function useOlder() {
	const words = useHomeWords();
	const binding = useHomeRepoStore(state => state.snapshot?.binding);
	const [busy, setBusy] = useState(false);
	const run = async (offset: number) => {
		setBusy(true);
		try {
			return await readHome({ op: "history", binding, limit: PAGE, offset });
		} catch (error) {
			reportFailure(words, words.readFailed, error);
			return null;
		} finally {
			setBusy(false);
		}
	};
	return { busy, run };
}

function CommitChanges({ oid, commit, learned }: { oid: string; commit?: HomeCommit; learned?: LearnedCommit }) {
	const words = useHomeWords();
	const engine = learned?.curator && curatorLabel(words, learned.curator);
	const diff = useHomeRead({ op: "diff" as const, oid }, "");
	const head = useHomeRepoStore(state => state.snapshot?.head ?? null);
	const nodes = useNodesByPath();
	const { busy, run } = useHomeAction(words);
	const files = useMemo(
		() => filesOf(diff.data?.diff ?? "").map(file => ({ path: file.path, lines: parseRepositoryDiff(file.diff) })),
		[diff.data],
	);
	const said = commitWords(
		words,
		commit ?? { subject: oid.slice(0, 10) },
		learned,
		files.map(file => file.path),
		nodes,
	);
	const [scroller, setScroller] = useState<HTMLDivElement | null>(null);
	const receipts = learned?.receipts ?? [];
	return (
		<div className="flex h-full min-h-0 min-w-0 flex-1 flex-col" data-home-commit={oid}>
			<div className="flex min-h-9 shrink-0 flex-wrap items-center gap-x-2 gap-y-1 border-b border-(--sc-line) px-3 py-1">
				<h2 className="min-w-0 flex-[1_1_7rem] text-sc-sm font-medium break-words">{said.title}</h2>
				{said.kind && (
					<Badge className="shrink-0" data-home-commit-kind variant="muted">
						{said.kind}
					</Badge>
				)}
				{engine && (
					<Tooltip content={engine}>
						<Badge className="max-w-[40%]!" data-home-commit-curator={learned.curator?.mode} truncate>
							{engine}
						</Badge>
					</Tooltip>
				)}
				{mayManage() && head && (
					<Button
						className="ml-auto"
						data-home-revert
						icon={<Undo2 />}
						loading={busy === oid}
						onClick={() =>
							void run(
								{ op: "revert", oid, expectedHead: head },
								{ title: words.revertFailed, done: words.reverted },
							).then(done => done && useHomeRepoStore.getState().show("history", null))
						}
						size="sm"
					>
						{words.revert}
					</Button>
				)}
			</div>
			<div className="min-h-0 flex-1 overflow-y-auto" ref={setScroller}>
				<div>
					{receipts.map(({ proposal: { title, problem, resolution }, created, evidenceKind }) => (
						<p
							className="px-3 pt-1.5 text-sc-sm break-words text-(--sc-text-secondary)"
							data-home-lesson
							key={`${created}:${title}`}
						>
							{receipts.length > 1 && <strong className="font-medium text-(--sc-text)">{title} </strong>}
							{problem} → {resolution}
							{evidenceKind === "observation" && (
								<>
									{" "}
									<ObservationBadge />
								</>
							)}
						</p>
					))}
					<Waiting empty={diff.data && files.length === 0 ? words.noTextChange : null} reading={diff} />
					{files.map(file => (
						<section aria-label={file.path} key={file.path}>
							<div className="truncate px-3 py-1 text-sc-xs" title={file.path}>
								{nodes.has(file.path) ? (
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
