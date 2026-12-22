import { RefreshCw } from "lucide-react";
import { useRef, useState } from "react";
import { z } from "zod/mini";
import { type BotDecision, botDecisionTraceSchema, type BotDecisionTrace as Snapshot } from "../../../shared/bots";
import { useT } from "../../lib/i18n";
import { AsyncSection, Badge, Collapse, DisclosureButton, IconButton, SectionLabel } from "../common";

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

const schema = botDecisionTraceSchema(z);

export function BotDecisionTrace() {
	const t = useT();
	const [open, setOpen] = useState(false);
	const revision = useRef(0);
	const [snapshot, setSnapshot] = useState<Snapshot>();
	const [loading, setLoading] = useState(false);
	const [failed, setFailed] = useState(false);
	async function refresh() {
		const current = ++revision.current;
		setLoading(true);
		setFailed(false);
		try {
			const reply = await window.omp.bots.learning("", null, { op: "decisionTrace" });
			const parsed = schema.parse(reply);
			if (current === revision.current) setSnapshot(parsed);
		} catch {
			// Both transport errors and validation details may contain private text.
			if (current === revision.current) setFailed(true);
		} finally {
			if (current === revision.current) setLoading(false);
		}
	}
	function toggle() {
		if (!open) void refresh();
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
						onClick={() => void refresh()}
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
					empty={!snapshot?.records.length}
					emptyLabel={t(snapshot?.enabled ? "bots.trace.empty" : "bots.trace.off")}
				>
					{snapshot && <DecisionList records={snapshot.records} />}
				</AsyncSection>
			</Collapse>
		</section>
	);
}
