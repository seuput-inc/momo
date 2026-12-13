/**
 * Upstream resumes fail closed when a session's saved model cannot be restored:
 * `switch_session`/`open_session` answer `Could not restore model <provider/id>`
 * and a `--session` boot exits with it on stderr (never silently re-routing the
 * transcript to another model). Both surfaces are recovered by re-opening with
 * an explicit model the user agreed to.
 */

/** Selector characters only — Bun's stderr also echoes the template-literal source line. */
const MODEL_RESTORE_RE = /Could not restore model ([\w.:@/+-]+)/;

/** The unavailable model selector, or null when `text` is not a model-restore failure. */
export function parseModelRestoreFailure(text: string | undefined | null): string | null {
	if (!text) return null;
	const match = MODEL_RESTORE_RE.exec(text);
	return match ? match[1].replace(/[.:]+$/, "") : null;
}

/** A stock role selector, never the id of a selected or answering model. */
export const DEFAULT_ROLE_MODEL_SELECTOR = "@default";

// Claude Code can also send a bare alias or the alias's label instead of an id.
// A real model on a router may end in "/default". Only "/@default" is reserved.
const DEFAULT_LABEL = /^(?:@?default(?:\s+model)?|기본값|기본\s*모델)(?:\s*\([^)]*\))?$/i;

export function concreteModelId(value: unknown): string | undefined {
	const id = typeof value === "string" ? value.trim() : "";
	return id && !DEFAULT_LABEL.test(id) && !id.toLowerCase().endsWith(`/${DEFAULT_ROLE_MODEL_SELECTOR}`)
		? id
		: undefined;
}

/** Only Claude's bare alias can be resolved when a legacy host's account catalog arrives later. */
export function legacyModelAlias(id: string | undefined): "default" | undefined {
	return typeof id === "string" && id.trim().toLowerCase() === "default" ? "default" : undefined;
}

type ModelRow = { id: string; name?: string };

/** A real id with a placeholder name still identifies a usable model. */
export function concreteModel<T extends ModelRow>(row: T | null | undefined): T | undefined {
	if (!row || !concreteModelId(row.id)) return undefined;
	return row.name && !concreteModelId(row.name) ? { ...row, name: row.id } : row;
}

/** Preserve catalog identity unless a legacy row needs removing or renaming. */
export function concreteModels<T extends ModelRow>(models: T[]): T[] {
	let clean: T[] | undefined;
	for (const [i, row] of models.entries()) {
		const model = concreteModel(row);
		if (model !== row) clean ??= models.slice(0, i);
		if (model) clean?.push(model);
	}
	return clean ?? models;
}

/** Explicit model binding accepted by `switch_session` / `open_session`. */
export interface SessionModelOverride {
	provider: string;
	modelId: string;
}
