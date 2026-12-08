/**
 * Ephemeral VMs from local recipes: commands the person configures on this computer (or approves from a project's
 * `.momo/vm-recipes.json`) that create, stop, resume and destroy a VM. Momo connects no cloud provider and needs no
 * account for one; what a recipe's commands start, and what that costs, is the person's own tooling. The core owns the
 * recipes, the ledger of owned VMs, the trust check, the runner and its generation fence
 * (`native/momo/crates/services/src/vms`); this is the page's contract with it.
 *
 * `VMS_COMMAND` is served by the core for this computer's own windows only: a paired page is refused by its policy
 * (`boundary`) and again by the core, as is a caller main acts for. `VMS_CHANGED` tells every desktop window after
 * any change, including an operation finishing in the background.
 */

export const VMS_COMMAND = "vms:command";
/** Pushed to every desktop window after any change: a `VmsState`. */
export const VMS_CHANGED = "vms:changed";
export const VM_RECIPE_NAME_MAX = 60;

export type VmStatus = "creating" | "running" | "stopped" | "destroying" | "failed";
export type VmOp = "create" | "resume" | "stop" | "destroy" | "status";

export interface VmRecipeCommands {
	create: string[];
	destroy: string[];
	status?: string[];
	stop?: string[];
	resume?: string[];
}

export interface VmRecipe {
	id: string;
	name: string;
	/** `user`: saved here, approved as saved. `repo`: imported from a project, runs only once approved. */
	source: "user" | "repo";
	origin?: string;
	commands: VmRecipeCommands;
	timeoutSecs: number;
	maxInstances: number;
	/** What an approval must name: the SHA-256 of the commands and timeout as shown. */
	fingerprint: string;
	trusted: boolean;
	/** VMs of this recipe that may exist. */
	owned: number;
}

export interface VmInstance {
	id: string;
	recipe: string;
	status: VmStatus;
	/** The step in flight. */
	op?: VmOp;
	/** The attempt token: an answer under an older one is refused by the core. */
	generation: number;
	/** Whether a resource of it may exist (counted against the limit). */
	owned: boolean;
	handle?: string;
	error?: string;
	/** Made for a create that answered after it was cancelled: destroyed at once. */
	orphan: boolean;
	createdAt: number;
	updatedAt: number;
}

export interface VmsState {
	recipes: VmRecipe[];
	instances: VmInstance[];
	owned: number;
	maxOwned: number;
}

/** A recipe as the page saves it: each command one typed line, split into argv by the core (no shell). */
export interface VmRecipeDraft {
	id?: string;
	name: string;
	create: string;
	destroy: string;
	status?: string;
	stop?: string;
	resume?: string;
	timeoutSecs?: number;
	maxInstances?: number;
}

export type VmsRequest =
	| { action: "list" }
	| { action: "saveRecipe"; recipe: VmRecipeDraft }
	| { action: "importRepo"; project: string }
	| { action: "approve"; id: string; fingerprint: string }
	| { action: "deleteRecipe"; id: string }
	| { action: "create"; recipe: string }
	| { action: "cancel"; id: string }
	| { action: "stop"; id: string }
	| { action: "resume"; id: string }
	| { action: "refresh"; id: string }
	/** `confirm` repeats the id: a destroy is for good, nothing is archived. */
	| { action: "destroy"; id: string; confirm: string }
	| { action: "dismiss"; id: string };

export interface VmsChange {
	state: VmsState;
	/** `saveRecipe`/`create`: the new recipe's or instance's id. */
	id?: string;
	/** `importRepo`: the recipes read from the project. */
	ids?: string[];
}

export interface VmsApi {
	command(request: { action: "list" }): Promise<VmsState>;
	command(request: Exclude<VmsRequest, { action: "list" }>): Promise<VmsChange>;
	onChanged(callback: (state: VmsState) => void): () => void;
}

export const EMPTY_VMS_STATE: VmsState = { recipes: [], instances: [], owned: 0, maxOwned: 0 };

const STATUSES: readonly VmStatus[] = ["creating", "running", "stopped", "destroying", "failed"];
const OPS: readonly VmOp[] = ["create", "resume", "stop", "destroy", "status"];

function record(value: unknown): Record<string, unknown> | null {
	return value && typeof value === "object" && !Array.isArray(value) ? (value as Record<string, unknown>) : null;
}

function strings(value: unknown): string[] {
	return Array.isArray(value) ? value.filter((item): item is string => typeof item === "string") : [];
}

function count(value: unknown): number {
	return typeof value === "number" && Number.isFinite(value) && value >= 0 ? value : 0;
}

function text(value: unknown): string | undefined {
	return typeof value === "string" && value ? value : undefined;
}

function parseRecipe(value: unknown): VmRecipe | null {
	const entry = record(value);
	const commands = record(entry?.commands);
	if (!entry || !commands || typeof entry.id !== "string" || !entry.id) return null;
	const optional = (name: string) => (Array.isArray(commands[name]) ? strings(commands[name]) : undefined);
	return {
		id: entry.id,
		name: typeof entry.name === "string" ? entry.name : entry.id,
		source: entry.source === "repo" ? "repo" : "user",
		origin: text(entry.origin),
		commands: {
			create: strings(commands.create),
			destroy: strings(commands.destroy),
			status: optional("status"),
			stop: optional("stop"),
			resume: optional("resume"),
		},
		timeoutSecs: count(entry.timeoutSecs),
		maxInstances: count(entry.maxInstances),
		fingerprint: typeof entry.fingerprint === "string" ? entry.fingerprint : "",
		trusted: entry.trusted === true,
		owned: count(entry.owned),
	};
}

function parseInstance(value: unknown): VmInstance | null {
	const entry = record(value);
	if (!entry || typeof entry.id !== "string" || typeof entry.recipe !== "string") return null;
	const status = STATUSES.find(status => status === entry.status);
	if (!status) return null;
	return {
		id: entry.id,
		recipe: entry.recipe,
		status,
		op: OPS.find(op => op === entry.op),
		generation: count(entry.generation),
		owned: entry.owned === true,
		handle: text(entry.handle),
		error: text(entry.error),
		orphan: entry.orphan === true,
		createdAt: count(entry.createdAt),
		updatedAt: count(entry.updatedAt),
	};
}

/** A state read back from the core or a push: anything malformed falls away. */
export function parseVmsState(value: unknown): VmsState {
	const state = record(value);
	if (!state) return EMPTY_VMS_STATE;
	const list = (items: unknown) => (Array.isArray(items) ? items : []);
	return {
		recipes: list(state.recipes)
			.map(parseRecipe)
			.filter((recipe): recipe is VmRecipe => recipe !== null),
		instances: list(state.instances)
			.map(parseInstance)
			.filter((instance): instance is VmInstance => instance !== null),
		owned: count(state.owned),
		maxOwned: count(state.maxOwned),
	};
}

/** What the person may do with an instance now (the core checks again). */
export function vmActions(
	instance: VmInstance,
	recipe: VmRecipe | undefined,
): { cancel: boolean; stop: boolean; resume: boolean; refresh: boolean; destroy: boolean; dismiss: boolean } {
	const settled = instance.op === undefined;
	const live = settled && instance.owned && !instance.orphan && recipe?.trusted === true;
	return {
		cancel: instance.op === "create",
		stop: live && instance.status === "running" && recipe?.commands.stop !== undefined,
		resume:
			live &&
			(instance.status === "stopped" || instance.status === "failed") &&
			recipe?.commands.resume !== undefined,
		refresh: live && instance.status !== "creating" && recipe?.commands.status !== undefined,
		destroy: instance.owned && instance.op !== "destroy",
		dismiss: settled && !instance.owned,
	};
}
