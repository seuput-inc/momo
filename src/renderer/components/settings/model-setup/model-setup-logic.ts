import { z } from "zod";
import type { Billing, BillingBasis, ModelSetupFacts } from "../../../../../resources/gui-bridge/model-setup-contracts";
import {
	ADVISOR_ROLE,
	type ModelSetupModel,
	type ModelSetupPlan,
	type ModelSetupRequest,
	type ModelSetupRole,
} from "../../../../shared/model-setup";
import {
	baseSelector,
	billingOf,
	fullAutoAllows,
	type PlanMode,
	type PlanReason,
	type PlanRoleInput,
	type PlanRow,
} from "../../../../shared/role-plan";
import type { ModelInfo, ModelRoleEntry, UsageReport } from "../../../../shared/rpc-types";
import { formatPricePerMillion } from "../../../lib/format";
import { type CompactModelLabel, compactModelLabel, compactModelText, modelRefOf } from "../providers/provider-marks";
import type { Translate } from "../shared";

export interface SetupModelView {
	provider: string;
	label: CompactModelLabel;
	text: string;
	title: string;
}

export function setupModelView(
	selector: string,
	labels: ReadonlyMap<string, CompactModelLabel>,
	name?: string,
): SetupModelView {
	const ref = modelRefOf(selector, name);
	const label = labels.get(selector) ?? compactModelLabel(ref);
	return {
		provider: ref.provider,
		label,
		text: compactModelText(label),
		title: [name && name !== ref.id ? name : undefined, selector].filter(Boolean).join(" · "),
	};
}

export interface SetupModelOption {
	selector: string;
	provider: string;
	label: string;
	kind: string;
	billing: Billing;
	contextWindow?: number;
}

export function setupModelOptions(roles: readonly ModelRoleEntry[], facts: ModelSetupFacts): SetupModelOption[] {
	const chatPool = roles.find(role => role.id === "default")?.candidates ?? roles.flatMap(role => role.candidates);
	const judgePool = roles
		.find(role => role.id === "judge")
		?.candidates.filter(candidate => candidate.kind === "judge");
	const seen = new Set<string>();
	const options: SetupModelOption[] = [];
	for (const candidate of [...chatPool.filter(entry => entry.kind === "chat"), ...(judgePool ?? [])]) {
		const selector = `${candidate.provider}/${candidate.id}`;
		const model = facts.models[selector];
		if (!model || seen.has(selector)) continue;
		seen.add(selector);
		options.push({
			selector,
			provider: candidate.provider,
			label: candidate.name || candidate.id,
			kind: candidate.kind,
			billing: billingOf(facts, selector),
			...(model.contextWindow !== undefined ? { contextWindow: model.contextWindow } : {}),
		});
	}
	return options;
}

export function currentDefaultModel(
	roles: readonly ModelRoleEntry[],
	options: readonly Pick<SetupModelOption, "selector">[],
	activeModel: ModelInfo | null,
): string | undefined {
	const configured = baseSelector(roles.find(role => role.id === "default")?.model);
	const active = activeModel ? `${activeModel.provider}/${activeModel.id}` : undefined;
	return [configured, active].find(selector => options.some(option => option.selector === selector));
}

export function planRoleInputs(roles: readonly ModelRoleEntry[]): PlanRoleInput[] {
	return roles.map(role => ({
		id: role.id,
		section: role.section,
		...(role.hidden ? { hidden: true } : {}),
		candidates: role.candidates.map(candidate => `${candidate.provider}/${candidate.id}`),
		...(role.model ? { current: role.model } : {}),
		...(role.defaults ? { defaults: role.defaults } : {}),
		...(role.effective?.model ? { effective: role.effective.model } : {}),
	}));
}

export function usageHeadroom(reports: readonly UsageReport[] | null, now: number): Record<string, number> {
	const headroom: Record<string, number> = {};
	for (const report of reports ?? []) {
		if (report.resetAt !== undefined && report.resetAt > now) continue;
		const fractions = report.limits.flatMap(limit => {
			const remaining =
				limit.remainingFraction ?? (limit.usedFraction !== undefined ? 1 - limit.usedFraction : undefined);
			return remaining === undefined ? [] : [Math.min(1, Math.max(0, remaining))];
		});
		if (fractions.length > 0)
			headroom[report.provider] = Math.max(headroom[report.provider] ?? 0, Math.min(...fractions));
	}
	return headroom;
}

export const distinctModels = (rows: readonly PlanRow[]): string[] => [
	...new Set(rows.flatMap(row => (row.model ? [row.model] : []))),
];

export const writable = (row: PlanRow): boolean =>
	row.model !== null && !row.follows && baseSelector(row.current) !== row.model;

const KNOWN_BASES = new Set<BillingBasis>([
	"oauth",
	"oauth-and-key",
	"api-key",
	"env",
	"config",
	"runtime",
	"custom-endpoint",
	"base-url-changed",
	"local-keyless",
	"unknown",
]);

function factsLine(t: Translate, reason: PlanReason): string {
	const parts: string[] = [];
	if (reason.int !== undefined) {
		parts.push(
			reason.topInt !== undefined
				? t("modelSetup.reason.facts.score", { int: Math.round(reason.int), top: Math.round(reason.topInt) })
				: t("modelSetup.reason.facts.scoreOnly", { int: Math.round(reason.int) }),
		);
	}
	if (reason.outputPrice !== undefined) {
		parts.push(
			reason.comparePrice !== undefined
				? t("modelSetup.reason.facts.priceVs", {
						out: formatPricePerMillion(reason.outputPrice),
						cmp: formatPricePerMillion(reason.comparePrice),
					})
				: t("modelSetup.reason.facts.price", { out: formatPricePerMillion(reason.outputPrice) }),
		);
	}
	return parts.join(", ");
}

function billingSentence(t: Translate, reason: PlanReason, mode: PlanMode): string {
	if (!reason.billing) return "";
	const label = t(`modelSetup.reason.billing.${reason.billing}`);
	if (mode === "full") return `${label}.`;
	const basis = reason.basis && KNOWN_BASES.has(reason.basis) ? reason.basis : "unknown";
	return `${label}: ${t(`modelSetup.reason.basis.${basis}`)}.`;
}

export function reasonText(
	t: Translate,
	row: PlanRow,
	options: { mode: PlanMode; keepsDefault: boolean; research?: string },
): string {
	const follows = row.follows ? t("modelSetup.reason.follows") : "";
	if (options.research !== undefined) {
		return [
			options.research || t("modelSetup.reason.research"),
			billingSentence(t, row.reason, options.mode),
			follows,
		]
			.filter(Boolean)
			.join(" ");
	}
	const { reason } = row;
	if (reason.rule === "stock") return t("modelSetup.reason.stock");
	if (reason.rule === "no-candidate") {
		return t(options.mode === "full" ? "modelSetup.reason.none.full" : "modelSetup.reason.none.picked");
	}
	const facts = factsLine(t, reason);
	const withFacts = (key: string) => (facts ? `${t(key)}: ${facts}.` : `${t(key)}.`);
	const main =
		reason.rule === "default"
			? options.keepsDefault
				? `${t("modelSetup.reason.default.keep")}.`
				: withFacts("modelSetup.reason.default.strongest")
			: reason.rule === "advisor"
				? withFacts(reason.crossVendor ? "modelSetup.reason.advisor.cross" : "modelSetup.reason.advisor.same")
				: withFacts(`modelSetup.reason.${reason.rule}`);
	const headroom =
		reason.headroom !== undefined
			? t("modelSetup.reason.headroom", { percent: Math.round(reason.headroom * 100) })
			: "";
	return [main, billingSentence(t, reason, options.mode), headroom, follows].filter(Boolean).join(" ");
}

export const RESEARCH_INPUT_TOKENS = 100_000;
export const RESEARCH_OUTPUT_TOKENS = 5_000;
export const RESEARCH_MINUTES = 1;

export function researchEstimate(facts: ModelSetupFacts, selector: string): { billing: Billing; usd?: number } {
	const model = facts.models[selector];
	const billing = billingOf(facts, selector);
	if (model?.inputPrice === undefined || model.outputPrice === undefined) return { billing };
	return {
		billing,
		usd: (RESEARCH_INPUT_TOKENS * model.inputPrice + RESEARCH_OUTPUT_TOKENS * model.outputPrice) / 1_000_000,
	};
}

export function researchPool(
	options: readonly SetupModelOption[],
	facts: ModelSetupFacts,
	mode: PlanMode,
	picked: readonly string[],
): string[] {
	return options
		.filter(option => option.kind === "chat")
		.filter(option => (mode === "full" ? fullAutoAllows(facts, option.selector) : picked.includes(option.selector)))
		.map(option => option.selector);
}

export interface ResearchModelChoice {
	model: string | undefined;
	remembered: boolean;
	unavailable?: string;
}

export function resolveResearchModel(input: {
	remembered: string | undefined;
	defaultModel: string | undefined;
	options: readonly Pick<SetupModelOption, "selector" | "kind">[];
}): ResearchModelChoice {
	const { remembered, defaultModel } = input;
	if (remembered === undefined) return { model: defaultModel, remembered: false };
	if (input.options.some(option => option.kind === "chat" && option.selector === remembered)) {
		return { model: remembered, remembered: true };
	}
	return { model: defaultModel, remembered: false, unavailable: remembered };
}

export function researchRequest(input: {
	researchModel: string;
	defaultModel?: string;
	pool: readonly string[];
	facts: ModelSetupFacts;
	roles: readonly ModelRoleEntry[];
	rows: readonly PlanRow[];
	language: string;
}): ModelSetupRequest {
	const models = input.pool.flatMap((selector): ModelSetupModel[] => {
		const model = input.facts.models[selector];
		if (!model) return [];
		const cost = {
			...(model.inputPrice !== undefined ? { input: model.inputPrice } : {}),
			...(model.outputPrice !== undefined ? { output: model.outputPrice } : {}),
		};
		return [
			{
				selector,
				provider: model.provider,
				...(model.name && model.name !== model.id ? { name: model.name } : {}),
				...(model.contextWindow !== undefined ? { contextWindow: model.contextWindow } : {}),
				...(Object.keys(cost).length > 0 ? { cost } : {}),
				...(model.int !== undefined ? { intelligence: model.int } : {}),
			},
		];
	});
	const rowIds = new Set(input.rows.map(row => row.role));
	const roles: ModelSetupRole[] = input.roles
		.filter(role => role.section === "chat" && rowIds.has(role.id))
		.map(role => ({ id: role.id, name: role.name, section: role.section }));
	return {
		researchModel: input.researchModel,
		...(input.defaultModel ? { defaultModel: input.defaultModel } : {}),
		models,
		roles,
		language: input.language,
	};
}

export interface ProposalRow extends PlanRow {
	research?: string;
}

export function withResearch(
	rows: readonly PlanRow[],
	plan: ModelSetupPlan | undefined,
	pool: ReadonlySet<string>,
	roles: readonly PlanRoleInput[],
): ProposalRow[] {
	return rows.map(row => {
		const assignment = plan?.assignments.find(entry => entry.role === row.role);
		const role = roles.find(entry => entry.id === row.role);
		if (
			!assignment ||
			row.reason.rule === "stock" ||
			!pool.has(assignment.model) ||
			!(role?.candidates.includes(assignment.model) ?? false)
		) {
			return row;
		}
		const follows = role?.current === undefined && baseSelector(role?.effective) === assignment.model;
		return {
			...row,
			model: assignment.model,
			follows,
			checked: !row.manual && !follows && assignment.model !== baseSelector(row.current),
			research: assignment.reason,
		};
	});
}

export function effectiveAdvisorModel(
	roles: readonly ModelRoleEntry[],
): { model: string; via: typeof ADVISOR_ROLE | "slow" } | undefined {
	const own = roles.find(role => role.id === ADVISOR_ROLE)?.model?.trim();
	if (own) return { model: own, via: ADVISOR_ROLE };
	const slow = roles.find(role => role.id === "slow")?.model?.trim();
	return slow ? { model: slow, via: "slow" } : undefined;
}

const OptionalNumber = z.number().optional();
const FactsSchema = z.object({
	providers: z.record(
		z.string(),
		z.object({
			billing: z.enum(["subscription", "free", "metered"]),
			basis: z.string().transform(value => value as BillingBasis),
		}),
	),
	models: z.record(
		z.string(),
		z.object({
			provider: z.string(),
			id: z.string(),
			name: z.string(),
			kind: z.string(),
			family: z.string().optional(),
			int: OptionalNumber,
			tps: OptionalNumber,
			contextWindow: OptionalNumber,
			inputPrice: OptionalNumber,
			outputPrice: OptionalNumber,
			image: z.boolean(),
		}),
	),
	roles: z.record(z.string(), z.object({ persisted: z.string().optional() })),
	judgePins: z.array(z.string()),
});

export function parseSetupFacts(data: unknown): ModelSetupFacts | undefined {
	const parsed = FactsSchema.safeParse(data);
	return parsed.success ? (parsed.data as ModelSetupFacts) : undefined;
}

export const MODEL_SETUP_PREFS_KEY = "modelSetup";
const LOCAL_DEVICE = "local";

const AppliedSchema = z.object({
	at: z.number(),
	values: z.record(z.string(), z.string()),
	before: z.record(z.string(), z.string().nullable()),
});
export type AppliedSetup = z.infer<typeof AppliedSchema>;

const SetupRecordSchema = z.object({
	applied: AppliedSchema.optional(),
	signature: z.string().optional(),
});
export type SetupRecord = z.infer<typeof SetupRecordSchema>;
const Records = z.record(z.string(), z.unknown());

async function readRecords(): Promise<Record<string, unknown>> {
	const parsed = Records.safeParse(await window.omp.prefs.get(MODEL_SETUP_PREFS_KEY));
	return parsed.success ? parsed.data : {};
}

export async function loadSetupRecord(device: string | undefined): Promise<SetupRecord | undefined> {
	const parsed = SetupRecordSchema.safeParse((await readRecords())[device ?? LOCAL_DEVICE]);
	if (!parsed.success || (parsed.data.applied === undefined && parsed.data.signature === undefined)) return undefined;
	return parsed.data;
}

export async function saveSetupRecord(device: string | undefined, record: SetupRecord | undefined): Promise<void> {
	const { [device ?? LOCAL_DEVICE]: _replaced, ...others } = await readRecords();
	await window.omp.prefs.set(MODEL_SETUP_PREFS_KEY, record ? { ...others, [device ?? LOCAL_DEVICE]: record } : others);
}

export function mergeApplied(
	previous: AppliedSetup | undefined,
	roles: readonly Pick<ModelRoleEntry, "id" | "model">[],
	writes: readonly { role: string; model: string }[],
	at: number,
): AppliedSetup {
	const values: Record<string, string> = {};
	const before: Record<string, string | null> = {};
	const stillOurs = (role: string) => {
		const written = previous?.values[role];
		return (
			written !== undefined && baseSelector(roles.find(entry => entry.id === role)?.model) === baseSelector(written)
		);
	};
	for (const role of Object.keys(previous?.values ?? {})) {
		if (!stillOurs(role)) continue;
		values[role] = previous?.values[role] ?? "";
		before[role] = previous?.before[role] ?? null;
	}
	for (const write of writes) {
		values[write.role] = write.model;
		if (!stillOurs(write.role)) before[write.role] = roles.find(entry => entry.id === write.role)?.model ?? null;
	}
	return { at, values, before };
}

export function undoSteps(
	applied: AppliedSetup,
	roles: readonly Pick<ModelRoleEntry, "id" | "model">[],
): { restore: Array<{ role: string; model: string | null }>; skipped: string[] } {
	const restore: Array<{ role: string; model: string | null }> = [];
	const skipped: string[] = [];
	for (const [role, value] of Object.entries(applied.values)) {
		const current = roles.find(entry => entry.id === role);
		if (current && baseSelector(current.model) === baseSelector(value)) {
			restore.push({ role, model: applied.before[role] ?? null });
		} else {
			skipped.push(role);
		}
	}
	return { restore, skipped };
}

export const offersNewSetup = (record: SetupRecord | undefined, signature: string): boolean =>
	record?.signature !== undefined && record.signature !== signature;

export async function applyRoleWrites(
	setModelRole: (role: string, model: string | null) => Promise<{ success: boolean }>,
	writes: readonly { role: string; model: string | null }[],
): Promise<Array<{ role: string; error: unknown }>> {
	const failures: Array<{ role: string; error: unknown }> = [];
	for (const write of writes) {
		try {
			const res = await setModelRole(write.role, write.model);
			if (!res.success) failures.push({ role: write.role, error: res });
		} catch (error) {
			failures.push({ role: write.role, error });
		}
	}
	return failures;
}
