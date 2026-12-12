/**
 * Model setup assistant: one research run on the focused tab's machine reads
 * public benchmarks for the models the user picked and proposes a model per
 * role plus whether to turn the advisor on. The paired host validates this
 * request shape. The core repeats that check where it runs, builds the
 * prompt and limits the returned plan to the requested roles and models.
 */
import { z } from "zod";

/** The research run's whole budget, cancel and timeout included. */
export const MODEL_SETUP_TIMEOUT_MS = 10 * 60_000;

export const ADVISOR_ROLE = "advisor";
/** A sanity bound on the candidate list of one request (validated on the machine that runs it); the picker has no cap. */
const MAX_REQUEST_MODELS = 500;

export interface ModelSetupModel {
	/** `provider/id`, the value a role is set to. */
	selector: string;
	provider: string;
	name?: string;
	contextWindow?: number;
	/** $ per 1M tokens. */
	cost?: { input?: number; output?: number };
	/** The catalog's intelligence score, when it has one. */
	intelligence?: number;
}

export interface ModelSetupRole {
	id: string;
	name: string;
	/** Stock's section of the role; the prompt describes a role it has no stated purpose for by it. */
	section?: "chat" | "kind";
}

export interface ModelSetupRequest {
	/** The model that does the research (`provider/id`). */
	researchModel: string;
	/** The current default model, so the advisor can come from another vendor. */
	defaultModel?: string;
	models: ModelSetupModel[];
	roles: ModelSetupRole[];
	/** English name of the language reasons and notes are written in. */
	language?: string;
}

export interface ModelSetupAssignment {
	role: string;
	model: string;
	reason: string;
}

export interface ModelSetupPlan {
	assignments: ModelSetupAssignment[];
	advisor: { enable: boolean; reason: string };
	sources: Array<{ title: string; url: string }>;
	notes?: string;
}

/** The tool call the research run is on, for the progress line. */
export interface ModelSetupActivity {
	tool: string;
	detail?: string;
}

export interface ModelSetupStatus {
	running: boolean;
	startedAt?: number;
	activity?: ModelSetupActivity;
}

const SELECTOR = /^[^\s/-][^\s/]*\/\S+$/;
const Selector = z.string().max(200).regex(SELECTOR, "Invalid model selector");
const RoleId = z
	.string()
	.max(64)
	.regex(/^[A-Za-z0-9_.-]+$/, "Invalid role id");
const OptionalNumber = z.number().finite().nonnegative().optional();

export const ModelSetupRequestSchema: z.ZodType<ModelSetupRequest> = z.object({
	researchModel: Selector,
	defaultModel: Selector.optional(),
	models: z
		.array(
			z.object({
				selector: Selector,
				provider: z.string().min(1).max(100),
				name: z.string().max(200).optional(),
				contextWindow: OptionalNumber,
				cost: z.object({ input: OptionalNumber, output: OptionalNumber }).optional(),
				intelligence: z.number().finite().optional(),
			}),
		)
		.min(1)
		.max(MAX_REQUEST_MODELS),
	roles: z
		.array(
			z.object({
				id: RoleId,
				name: z.string().max(100),
				section: z.enum(["chat", "kind"]).optional(),
			}),
		)
		.min(1)
		.max(40),
	language: z
		.string()
		.max(40)
		.regex(/^[\p{L} ()-]+$/u)
		.optional(),
});

/**
 * Pref of the machine the research runs on: the model the person picked beside "Find more evidence" (absent: the
 * default role's). It lives on that machine, so its own window, its phone page and a paired computer viewing it
 * read and write the one value (`MODEL_SETUP_PICK_GET|SET`, `host.modelSetup.pick.*`).
 */
export const MODEL_SETUP_RESEARCH_PICK_PREF = "modelSetupResearchPick";

/** The research pick, as `MODEL_SETUP_PICK_GET|SET` and `host.modelSetup.pick.*` carry it; null = none. */
export interface ModelSetupResearchPick {
	pick: string | null;
}

export const ModelSetupResearchPickSchema: z.ZodType<ModelSetupResearchPick> = z.object({
	pick: Selector.nullable(),
});

/** A stored pick, or null when nothing (or something unreadable) is stored. */
export function parseResearchPick(value: unknown): string | null {
	const parsed = Selector.safeParse(value);
	return parsed.success ? parsed.data : null;
}
