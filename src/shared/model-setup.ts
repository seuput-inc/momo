/**
 * Model setup assistant: one research run on the focused tab's machine reads
 * public benchmarks for the models the user picked and proposes a model per
 * role plus whether to turn the advisor on. The core that runs it checks the
 * request (`stats/model_setup/request.rs`), builds the prompt and limits the
 * returned plan to the requested roles and models.
 */

/** The research run's whole budget, cancel and timeout included. */
export const MODEL_SETUP_TIMEOUT_MS = 10 * 60_000;

export const ADVISOR_ROLE = "advisor";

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

/** The research pick, as `MODEL_SETUP_PICK_GET|SET` and `host.modelSetup.pick.*` carry it; null = none. */
export interface ModelSetupResearchPick {
	pick: string | null;
}
