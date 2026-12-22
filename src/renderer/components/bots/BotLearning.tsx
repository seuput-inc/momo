import { BrushCleaning, Clock3, RefreshCw, Search, Trash2 } from "lucide-react";
import { useCallback, useEffect, useRef, useState } from "react";
import type { Bot, BotLearningRequest, BotSkill } from "../../../shared/bots";
import {
	type HubSkill,
	type SkillHubCall,
	SkillLearningSchema,
	type SkillPatch,
	type SkillPreview,
} from "../../../shared/skills-hub";
import { useT } from "../../lib/i18n";
import { MarkdownRenderer } from "../../lib/markdown";
import { useSkillHub } from "../../lib/skills-hub";
import { toast } from "../../stores/toast";
import {
	AsyncSection,
	Badge,
	Button,
	Card,
	Collapse,
	ConfirmDialog,
	DisclosureButton,
	EmptyState,
	IconButton,
	PanelErrorBoundary,
	ProgressBar,
	SectionLabel,
	Switch,
	TimeAgo,
} from "../common";
import { SkillVersions } from "../settings/SkillVersions";
import { failureText, useBusy, useShowMore } from "./bot-kit";

type Ask = <R extends BotLearningRequest>(request: R) => ReturnType<typeof window.omp.bots.learning<R>>;

// Read the two sections independently. A damaged MEMORY.md must not disable skill management.
function useRead<T>(read: () => Promise<T>) {
	const [data, setData] = useState<T>();
	const [error, setError] = useState<string | null>(null);
	const [loading, setLoading] = useState(true);
	const generation = useRef(0);
	const refresh = useCallback(async () => {
		const current = ++generation.current;
		setLoading(true);
		setError(null);
		try {
			const result = await read();
			if (current === generation.current) setData(result);
		} catch (error) {
			if (current === generation.current) setError(failureText(error));
		} finally {
			if (current === generation.current) setLoading(false);
		}
	}, [read]);
	useEffect(() => {
		void refresh();
		return () => {
			generation.current++;
		};
	}, [refresh]);
	return { data, setData, refresh, state: { loading, error, hasData: data !== undefined, onRetry: refresh } };
}

const evidenceTone = { passed: "success", failed: "error", stale: "warning", unverified: "default" } as const;

function Evidence({ status }: { status: SkillPatch["evidence"] }) {
	const t = useT();
	return (
		status && (
			<Badge size="xs" variant={evidenceTone[status]}>
				{t(`bots.learning.${status}`)}
			</Badge>
		)
	);
}

// Evidence describes the revision that prompted a patch, not the result of the patch.
function PatchEvidence({ patch }: { patch: SkillPatch }) {
	const t = useT();
	return (
		<span className="flex flex-wrap items-center gap-1.5 text-sc-xs text-(--sc-text-secondary) tabular-nums">
			{patch.fromVersion !== undefined && <span>v{patch.fromVersion}</span>}
			<Evidence status={patch.evidence} />
			{patch.fromVersion !== undefined && <span>→</span>}
			<span>v{patch.version}</span>
			{patch.restoredVersion !== undefined && t("bots.learning.restored", { version: patch.restoredVersion })}
		</span>
	);
}

function PatchRow({ patch }: { patch: SkillPatch & { reason?: string | null; at?: number | null } }) {
	return (
		<div className="flex flex-wrap items-baseline gap-2 text-sc-xs text-(--sc-text-muted)">
			<PatchEvidence patch={patch} />
			{patch.reason && (
				<span className="min-w-0 flex-1 wrap-anywhere text-(--sc-text-secondary)">{patch.reason}</span>
			)}
			{patch.at != null && <TimeAgo className="shrink-0" iso={new Date(patch.at).toISOString()} />}
		</div>
	);
}

function hasPatchDetails(result: unknown): result is Pick<SkillPreview, "patches"> {
	return !!result && typeof result === "object" && "patches" in result && Array.isArray(result.patches);
}

function VersionedSkill({
	skill,
	summary,
	hub,
	refresh,
}: {
	skill: HubSkill;
	summary: SkillPatch[];
	hub: SkillHubCall;
	refresh: () => Promise<void>;
}) {
	const t = useT();
	const [details, setDetails] = useState<SkillPreview["patches"]>([]);
	// Use the same preview for the annotated history and the version controls.
	const ask = useCallback<SkillHubCall>(
		async params => {
			const result = await hub(params);
			if (params.action !== "preview" || !hasPatchDetails(result)) return result;
			setDetails(result.patches);
			return { ...result, patches: [] };
		},
		[hub],
	);
	const patches = new Map(summary.filter(p => p.evidence || p.restoredVersion).map(p => [p.version, p]));
	for (const patch of details) patches.set(patch.version, { ...patches.get(patch.version), ...patch });
	const { shown, more } = useShowMore(
		[...patches.values()].sort((a, b) => b.version - a.version),
		3,
	);
	return (
		<>
			{shown.length > 0 && (
				<div className="flex flex-col gap-1.5 py-2">
					<SectionLabel as="h4">{t("bots.learning.history")}</SectionLabel>
					{shown.map(patch => (
						<PatchRow key={patch.version} patch={patch} />
					))}
					{more}
				</div>
			)}
			<SkillVersions skill={skill} ask={ask} refresh={refresh} />
		</>
	);
}

function Preview({ ask, skill: { name, digest } }: { ask: Ask; skill: BotSkill }) {
	const t = useT();
	const { data, state } = useRead(useCallback(() => ask({ op: "preview", name, digest }), [ask, name, digest]));
	return (
		<AsyncSection {...state} className="py-2">
			{data && (
				<div className="flex min-w-0 flex-col gap-3 pb-3">
					<PanelErrorBoundary>
						<Card className="max-h-60 overflow-auto wrap-anywhere text-sc-sm" padding="sm">
							<MarkdownRenderer content={data.content} />
						</Card>
					</PanelErrorBoundary>
					<SectionLabel as="h4" count={data.patches.length}>
						{t("bots.learning.history")}
					</SectionLabel>
					{data.patches.map(patch => (
						<PatchRow key={patch.version} patch={patch} />
					))}
				</div>
			)}
		</AsyncSection>
	);
}

function Skills({ ask, device }: { ask: Ask; device: string | null }) {
	const hub = useSkillHub(device);
	const t = useT();
	const { data, state, refresh } = useRead(useCallback(() => ask({ op: "skills" }), [ask]));
	const [open, setOpen] = useState<string | null>(null);
	const [deleting, setDeleting] = useState<BotSkill | null>(null);
	const [busy, run] = useBusy();
	const { shown, more } = useShowMore(data?.skills ?? [], 6);
	const locked = busy || state.loading;
	function change({ name, digest }: BotSkill, enabled?: boolean) {
		void run(async () => {
			await ask(enabled === undefined ? { op: "delete", name, digest } : { op: "toggle", name, digest, enabled });
			if (enabled === undefined && open === name) setOpen(null);
			setDeleting(null);
			refresh();
		}, t("bots.settings.saveFailed"));
	}
	return (
		<section className="min-w-0 [&_button]:min-h-9 [&_button]:min-w-9" data-learning-skills="">
			<SectionLabel
				action={
					<IconButton
						disabled={locked}
						icon={<RefreshCw />}
						label={t("common.refresh")}
						onClick={refresh}
						size="sm"
					/>
				}
				count={data?.skills.length}
			>
				{t("bots.learning.skills")}
			</SectionLabel>
			<AsyncSection {...state} className="py-2">
				{data?.skills.length === 0 && <EmptyState size="row" title={t("bots.learning.empty")} />}
				<ul className="min-w-0 divide-y divide-(--sc-line)">
					{shown.map(skill => {
						const { name } = skill;
						if (skill.unavailable)
							return (
								<li className="py-2 wrap-anywhere text-sc-sm text-(--sc-text-muted)" key={name}>
									{name} · {t("bots.learning.unavailable")}
								</li>
							);
						const expanded = open === name;
						const learning = skill.version === undefined ? undefined : SkillLearningSchema.safeParse(skill).data;
						const stats = t("bots.learning.stats", {
							uses: skill.uses,
							rate: skill.successRate === null ? "—" : `${Math.round(100 * skill.successRate)}%`,
						});
						return (
							<li data-learning-skill={name} key={name}>
								<div className="flex min-w-0 items-center gap-2 py-1">
									<DisclosureButton
										className="min-h-11 min-w-0 flex-1 py-1 text-left"
										onToggle={() => setOpen(expanded ? null : name)}
										open={expanded}
									>
										<span className="flex min-w-0 flex-col gap-0.5">
											<span className="flex min-w-0 items-center gap-2">
												<span className="truncate text-sc-sm font-medium text-(--sc-text)" title={name}>
													{name}
												</span>
												{skill.version !== undefined && (
													<Badge size="xs" variant="muted">
														v{skill.version}
													</Badge>
												)}
												<Badge size="xs" variant={skill.generated ? "accent" : "default"}>
													{t(skill.generated ? "bots.learning.auto" : "bots.learning.manual")}
												</Badge>
											</span>
											<span className="flex flex-wrap items-center gap-x-2 gap-y-1 text-sc-xs text-(--sc-text-muted) tabular-nums">
												<span>{stats}</span>
												<Evidence status={learning?.evidence} />
												{learning?.rollbackCandidate !== undefined && (
													<span className="text-(--sc-text-secondary)">
														{t("bots.learning.rollbackCandidate", {
															version: learning.rollbackCandidate,
														})}
													</span>
												)}
											</span>
										</span>
									</DisclosureButton>
									<Switch
										checked={skill.enabled}
										disabled={locked}
										label={t("bots.learning.toggle", { name })}
										onCheckedChange={enabled => change(skill, enabled)}
									/>
									<IconButton
										disabled={locked}
										icon={<Trash2 />}
										label={t("bots.learning.delete", { name })}
										onClick={() => setDeleting(skill)}
									/>
								</div>
								<Collapse open={expanded}>
									{skill.version !== undefined ? (
										<VersionedSkill
											key={skill.digest}
											skill={skill}
											summary={learning?.patches ?? []}
											hub={hub}
											refresh={refresh}
										/>
									) : (
										<Preview ask={ask} key={skill.digest} skill={skill} />
									)}
								</Collapse>
							</li>
						);
					})}
				</ul>
				{more}
			</AsyncSection>
			<ConfirmDialog
				busy={busy}
				consequence={t("bots.learning.consequence")}
				onCancel={busy ? null : () => setDeleting(null)}
				onConfirm={deleting ? () => change(deleting) : undefined}
				open={!!deleting}
				title={t("bots.learning.delete", { name: deleting?.name ?? "" })}
			/>
		</section>
	);
}

function Memory({ ask }: { ask: Ask }) {
	const t = useT();
	const { data, state, setData } = useRead(useCallback(() => ask({ op: "memory" }), [ask]));
	const [busy, run] = useBusy();
	const curate = () =>
		void run(async () => {
			const memory = await ask({ op: "curate" });
			setData(memory);
			toast({
				message: memory.archived
					? t("bots.learning.archived", { count: memory.archived })
					: t("bots.learning.unchanged"),
			});
		}, t("bots.settings.saveFailed"));
	const capacity = data && t("bots.learning.capacity", { lines: data.lines, budget: data.lineBudget });
	return (
		<section className="flex min-w-0 flex-col gap-2" data-learning-memory="">
			<SectionLabel
				action={
					<Button
						disabled={!data || state.loading}
						icon={<BrushCleaning />}
						loading={busy}
						onClick={curate}
						size="sm"
						variant="secondary"
					>
						{t("bots.learning.curate")}
					</Button>
				}
			>
				<span className="normal-case">MEMORY.md</span>
			</SectionLabel>
			<AsyncSection {...state} className="py-2">
				{data && (
					<>
						<ProgressBar
							ariaValueText={capacity}
							label={t("bots.learning.entries", { count: data.count })}
							labelCase="keep"
							value={data.lines / data.lineBudget}
							valueText={capacity}
						/>
						{data.recall && (
							<div className="mt-2 flex min-w-0 items-center gap-2 text-sc-xs text-(--sc-text-muted)">
								<Search aria-hidden className="size-(--sc-icon-sm) shrink-0" />
								<span className="shrink-0">{t("bots.learning.recall")}</span>
								<span className="truncate text-sc-sm text-(--sc-text-secondary)" title={data.recall}>
									{data.recall}
								</span>
							</div>
						)}
						{data.recent.length > 0 && (
							<>
								<SectionLabel as="h4" className="mt-2">
									{t("bots.learning.recent")}
								</SectionLabel>
								{data.recent.map(({ date, text }, i) => (
									<div
										className="flex min-w-0 items-center gap-2 text-sc-xs text-(--sc-text-muted)"
										key={`${date}-${i}`}
									>
										<Clock3 aria-hidden className="size-(--sc-icon-sm) shrink-0" />
										<span
											className="min-w-0 flex-1 truncate text-sc-sm text-(--sc-text-secondary)"
											title={text}
										>
											{text}
										</span>
										<time className="shrink-0 tabular-nums" dateTime={date}>
											{date}
										</time>
									</div>
								))}
							</>
						)}
					</>
				)}
			</AsyncSection>
		</section>
	);
}

export function BotLearning({ bot: { id, device } }: { bot: Pick<Bot, "id" | "device"> }) {
	const ask: Ask = useCallback(
		<R extends BotLearningRequest>(request: R) => window.omp.bots.learning(id, device ?? null, request),
		[id, device],
	);
	return (
		<>
			<Skills ask={ask} device={device ?? null} />
			<Memory ask={ask} />
		</>
	);
}
