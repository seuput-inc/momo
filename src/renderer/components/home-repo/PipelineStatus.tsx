/**
 * Why the inbox holds what it holds: how far finished turns got and what stopped them, on the inbox's own bar, and over
 * the waiting proposals when they go next and which votes that needs. The counters are the host's anonymous ones
 * (`HomePipeline`). An older host sends none, and then nothing is drawn.
 */
import { useState } from "react";
import type { HomeDropReason, HomePipeline } from "../../../shared/home-repo";
import { formatClockFull, formatSpan, uiLocale } from "../../lib/format";
import { useAgeLabels } from "../../lib/now-tick";
import { fill, useHomeWords } from "../../locales/home-repo";
import { useHomeRepoStore } from "../../stores/home-repo";
import { Badge, Chip, Collapse, DisclosureButton } from "../common";

const MINUTE = 60_000;
/** The reasons that stand beside the folded line. A phone has room for the first. */
const TOP = 2;

/** Whole minutes left, rounded up. Empty once the time has come. */
const untilRun = (at: string | number | null | undefined): string => {
	const left = Number(at ?? 0) - Date.now();
	return left > 0 ? formatSpan(Math.ceil(left / MINUTE) * MINUTE) : "";
};

type Figure = readonly [key: string, label: string, count: number];

function Figures({ label, items }: { label: string; items: readonly Figure[] }) {
	return (
		<>
			<dt className="text-(--sc-text-muted)">{label}</dt>
			<dd className="flex flex-wrap gap-x-3">
				{items.map(([key, name, count]) => (
					<span data-home-figure={key} key={key}>
						{name} {count.toLocaleString(uiLocale())}
					</span>
				))}
			</dd>
		</>
	);
}

/** When the waiting proposals go next, and which votes that needs. */
export function NextRun() {
	const words = useHomeWords();
	const pipeline = useHomeRepoStore(state => state.snapshot?.automation?.pipeline);
	const at = pipeline?.nextCuratorAt ?? null;
	const quorum = pipeline?.quorumStatus;
	const left = useAgeLabels([at], untilRun)[0];
	if (at === null && !quorum) return null;
	return (
		<div className="flex flex-wrap items-center gap-1.5 px-2 pb-1">
			{at !== null && (
				<Chip data-home-next-run tooltip={formatClockFull(at)}>
					{left ? fill(words.nextRun, { time: left }) : words.nextRunDue}
				</Chip>
			)}
			{quorum && (
				<Badge data-home-quorum={quorum.reason ?? "reached"} variant={quorum.reason ? "warning" : "success"}>
					{fill(words.votes, { n: quorum.receivedVotes, need: quorum.requiredVotes })}
					{quorum.reason && ` · ${words.quorum[quorum.reason]}`}
				</Badge>
			)}
		</div>
	);
}

/** How far finished turns got, folded into one line. */
export function PipelineFlow() {
	const pending = useHomeRepoStore(state => state.snapshot?.pendingProposals ?? 0);
	const pipeline = useHomeRepoStore(state => state.snapshot?.automation?.pipeline);
	return pipeline ? <Flow pending={pending} pipeline={pipeline} /> : null;
}

function Flow({ pipeline, pending }: { pipeline: HomePipeline; pending: number }) {
	const words = useHomeWords();
	const [open, setOpen] = useState(false);
	const { stages } = words;
	const dropped = pipeline.droppedByReason;
	// A missed vote is tried again, so it is a wait and never a loss.
	const drops = (Object.keys(words.drops) as Exclude<HomeDropReason, "waiting_for_quorum">[])
		.map((reason): Figure => [reason, words.drops[reason], dropped[reason] ?? 0])
		.filter(([, , count]) => count > 0)
		.sort((a, b) => b[2] - a[2]);
	if (pending > 0 && drops.length === 0 && pipeline.rejected === 0) return null;
	const flow = (["completedTurns", "checksVerified", "candidatesCreated", "published"] as const)
		.map(stage => `${stages[stage]} ${pipeline[stage].toLocaleString(uiLocale())}`)
		.join(" · ");
	const all: Figure[] = [
		["completedTurns", stages.completedTurns, pipeline.completedTurns],
		["trackerPreserved", stages.trackerPreserved, pipeline.trackerPreserved],
		["checksVerified", stages.checksVerified, pipeline.checksVerified],
		["candidatesCreated", stages.candidatesCreated, pipeline.candidatesCreated],
		["queued", stages.queued, pipeline.queued],
		["waiting_for_quorum", stages.voteWaits, dropped.waiting_for_quorum ?? 0],
		["published", stages.published, pipeline.published],
		["rejected", stages.rejected, pipeline.rejected],
	];
	return (
		<>
			<DisclosureButton
				chevron="end"
				className="h-6 gap-1! rounded-(--sc-radius-full) border border-(--sc-line) px-2 text-sc-xs whitespace-nowrap text-(--sc-text-secondary) tabular-nums hover:bg-(--sc-hover) hover:text-(--sc-text)"
				data-home-pipeline
				inline
				onToggle={() => setOpen(!open)}
				open={open}
			>
				{flow}
			</DisclosureButton>
			{!open && drops.length > 0 && (
				<span className="flex items-center gap-1.5 text-sc-xs text-(--sc-text-muted) tabular-nums">
					{words.dropped}
					{drops.slice(0, TOP).map(([reason, label, count]) => (
						<Badge className="max-sm:not-first:hidden" data-home-drop={reason} key={reason}>
							{label} {count.toLocaleString(uiLocale())}
						</Badge>
					))}
				</span>
			)}
			<Collapse className="order-last basis-full" open={open}>
				<dl
					className="grid grid-cols-[auto_minmax(0,1fr)] gap-x-3 px-1 text-sc-xs text-(--sc-text-secondary) tabular-nums"
					data-home-pipeline-detail
				>
					<Figures items={all} label={words.sinceStart} />
					{drops.length > 0 && <Figures items={drops} label={words.dropped} />}
				</dl>
			</Collapse>
		</>
	);
}
