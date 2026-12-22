import { RefreshCw } from "lucide-react";
import { useRef, useState } from "react";
import {
	type BotDecision,
	BotDecisionTraceSchema,
	type BotDecisionTrace as Snapshot,
} from "../../../shared/bot-decision-trace";
import { useT } from "../../lib/i18n";
import {
	AsyncSection,
	Badge,
	Button,
	Collapse,
	DisclosureButton,
	EmptyState,
	IconButton,
	SectionLabel,
} from "../common";

function DecisionResult({ row }: { row: BotDecision }) {
	const t = useT();
	switch (row.event) {
		case "cachePrefix":
			return (
				<code className="ml-auto select-text break-all text-right text-balance font-mono text-sc-xs text-(--sc-text-muted)">
					{row.hash}
				</code>
			);
		case "finishCheck":
		case "completionEvidence":
			return (
				<Badge variant={row.accepted ? "success" : "warning"}>
					{t(row.accepted ? "bots.trace.accepted" : "bots.trace.rejected")}
				</Badge>
			);
		case "continuation":
			return <Badge variant={row.phase === "replan" ? "attention" : "info"}>{t(`bots.trace.${row.phase}`)}</Badge>;
		case "schedule":
			return (
				<Badge variant={row.outcome === "fired" ? "success" : "default"}>{t(`bots.trace.${row.outcome}`)}</Badge>
			);
		case "memory":
			return (
				<Badge variant={row.distilled ? "success" : "default"}>
					{t(row.distilled ? "bots.trace.distilled" : "bots.trace.unchanged")}
				</Badge>
			);
		case "toolSearch":
			return <Badge>{t(row.hit ? "bots.trace.hit" : "bots.trace.miss")}</Badge>;
		case "turn":
			return <Badge>{t(row.resume ? "bots.trace.resume" : "bots.trace.new")}</Badge>;
	}
}

function DecisionList({ records }: { records: BotDecision[] }) {
	const t = useT();
	return (
		<ol className="max-h-96 overflow-y-auto divide-y divide-(--sc-line) pr-2">
			{records.toReversed().map(row => (
				<li className="flex flex-wrap items-center gap-x-3 gap-y-1 py-2 text-sc-sm" key={row.sequence}>
					<span className="min-w-[4ch] text-right font-mono text-sc-xs text-(--sc-text-muted)">
						#{row.sequence}
					</span>
					<span className="mr-auto">{t(`bots.trace.${row.event}`)}</span>
					<DecisionResult row={row} />
				</li>
			))}
		</ol>
	);
}

export function BotDecisionTrace() {
	const t = useT();
	const [open, setOpen] = useState(false);
	const revision = useRef(0);
	const [snapshot, setSnapshot] = useState<Snapshot>();
	const [loading, setLoading] = useState(false);
	const [failed, setFailed] = useState(false);
	async function load(action: "read" | "start") {
		const current = ++revision.current;
		setLoading(true);
		setFailed(false);
		try {
			const reply = await (action === "start"
				? window.omp.bots.startDecisionTrace()
				: window.omp.bots.decisionTrace());
			const parsed = BotDecisionTraceSchema.parse(reply);
			if (current === revision.current) setSnapshot(parsed);
		} catch {
			// Both transport errors and validation details may contain private text.
			if (current === revision.current) setFailed(true);
		} finally {
			if (current === revision.current) setLoading(false);
		}
	}
	function toggle() {
		if (!open) void load("read");
		setOpen(!open);
	}
	const title = t("bots.trace.title");
	return (
		<section aria-label={title} data-bot-decision-trace="">
			<div className="flex items-center gap-2">
				<DisclosureButton className="min-h-8 flex-1" open={open} onToggle={toggle}>
					<SectionLabel as="div" count={open && snapshot?.enabled ? snapshot.records.length : undefined}>
						{title}
					</SectionLabel>
				</DisclosureButton>
				{open && (
					<IconButton
						icon={<RefreshCw />}
						label={t("common.refresh")}
						loading={loading}
						onClick={() => void load("read")}
					/>
				)}
			</div>
			<Collapse open={open}>
				<AsyncSection
					className="h-28"
					loading={loading}
					hasData={Boolean(snapshot?.records.length)}
					error={failed ? t("common.loadFailed") : null}
					errorDescription={false}
					empty={snapshot?.enabled && !snapshot.records.length}
					emptyLabel={t("bots.trace.empty")}
				>
					{snapshot?.enabled ? (
						<DecisionList records={snapshot.records} />
					) : (
						<EmptyState
							size="row"
							title={t("bots.trace.off")}
							actions={
								<Button size="sm" disabled={loading} onClick={() => void load("start")}>
									{t("bots.trace.start")}
								</Button>
							}
						/>
					)}
				</AsyncSection>
			</Collapse>
		</section>
	);
}
