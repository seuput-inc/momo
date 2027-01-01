import { z } from "zod/mini";

const revision = z.int().check(z.positive());
const evidence = z.optional(z.enum(["passed", "failed", "stale", "unverified"]));
export const SkillPatchSchema = z.object({
	version: revision,
	fromVersion: z.optional(revision),
	restoredVersion: z.optional(revision),
	evidence,
});
export type SkillPatch = z.infer<typeof SkillPatchSchema>;

// A paired host can predate verification or only have legacy revisions on disk.
export const SkillLearningSchema = z.object({
	evidence,
	rollbackCandidate: z.optional(revision),
	patches: z.optional(z.array(SkillPatchSchema)),
});
export type SkillLearning = z.infer<typeof SkillLearningSchema>;

export type SkillScope = "bot" | "project" | "global";
export type SkillSource = { scope: SkillScope; bot?: string | null };
type ReadOnlySkill = {
	name: string;
	location: string;
	enabled: true;
	description: string;
};
export type HomeSkill = ReadOnlySkill & { scope: "home" };
export type BuiltinSkill = ReadOnlySkill & {
	scope: "builtin";
	pack: string;
	hidden: boolean;
};
export type HubSkill = SkillSource &
	SkillLearning & {
		name: string;
		location: string;
		enabled: boolean;
		description: string | null;
		digest: string;
		tags: string;
		version: number;
		learned: boolean;
		generated: boolean;
		pinned?: boolean;
		stale?: boolean;
		archived?: boolean;
		duplicateOf?: string;
		uses: number;
		successRate: number | null;
		successes: number;
		failures: number;
	};
export type CatalogEntry = {
	name: string;
	source: string;
	group: "recommended" | "official" | "community";
	category: "quality" | "design" | "tools";
};
export type SkillInventory = {
	skills: HubSkill[];
	home?: HomeSkill[];
	builtins?: BuiltinSkill[];
	catalog: CatalogEntry[];
	bots: { id: string; name: string }[];
	unavailable: string[];
};
export type SkillReview = {
	name: string;
	digest: string;
	content: string;
	review: {
		risk: "pass" | "warning" | "danger";
		findings: {
			line: number;
			text: string;
			risk: "warning" | "danger";
			rule:
				| "injection"
				| "control"
				| "unicode"
				| "hidden"
				| "erase"
				| "decode"
				| "execute"
				| "upload"
				| "network"
				| "credential";
		}[];
	};
};
export type SkillPreview = {
	content: string;
	markdown?: string;
	versions: { version: number; at: number | null; available: boolean; successes: number; failures: number }[];
	patches: (SkillPatch & { reason: string | null; at: number | null })[];
};
export type SkillReviewReceipt = SkillSource & {
	id: string;
	action: "create" | "patch";
	name: string;
	added: string;
	reason?: string;
	cwd: string;
	digest: string;
	pinned: boolean;
};

export type SkillHubParams = { cwd?: string } & (
	| { action: "list" }
	| { action: "reviewReceipt"; tabId: string; sessionPath?: string }
	| { action: "undoReview"; tabId: string; sessionPath?: string; id: string }
	| { action: "preview"; scope: "home" | "builtin"; name: string }
	| { action: "scan"; source: string }
	| (SkillSource & { action: "create"; name: string; description: string; body: string })
	| (SkillSource & { action: "install"; source: string; digest: string; acceptWarning: boolean; expected?: string })
	| (SkillSource & { name: string; digest: string } & (
				| { action: "delete" | "promote" | "preview" }
				| { action: "toggle"; enabled: boolean }
				| { action: "pin"; pinned: boolean }
				| { action: "rollback"; version: number }
				| { action: "save"; content: string }
			))
);

export type SkillHubAnswer<P extends SkillHubParams> = P extends { action: "list" }
	? SkillInventory
	: P extends { action: "reviewReceipt" }
		? SkillReviewReceipt | { pending: true } | null
		: P extends { action: "scan" }
			? SkillReview
			: P extends { action: "preview" }
				? SkillPreview
				: unknown;
export type SkillHubCall = <P extends SkillHubParams>(params: P) => Promise<SkillHubAnswer<P>>;
