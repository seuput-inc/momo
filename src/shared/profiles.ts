/**
 * Local profiles: separate data spaces on this computer, each owning its own projects (and with them those projects'
 * sessions, worktrees and keyed sidebar entries). Not the display profile (`userProfile`: how the agent addresses the
 * person), which stays one per computer. The core owns the files, the rules and the staged project transfer
 * (`native/momo/crates/base/src/profiles`); this is the page's contract with it.
 *
 * `PROFILES_COMMAND` is served by the core for this computer's own windows only: a paired page is refused by its
 * policy (`boundary`) and again by the core. `PROFILES_CHANGED` tells every window after a change, so none keeps
 * acting on a list it read before (the core also refuses a transfer whose source no longer owns the project).
 */

export const PROFILES_COMMAND = "profiles:command";
/** Pushed to every desktop window after any profile change: a `ProfilesState`. */
export const PROFILES_CHANGED = "profiles:changed";
/** The profile every computer starts with (its single-profile data); never deleted. */
export const DEFAULT_PROFILE_ID = "default";
export const PROFILE_NAME_MAX = 40;

export interface LocalProfile {
	id: string;
	/** Empty for the default profile until the person names it. */
	name: string;
	createdAt: number;
	/** The project folders it owns. */
	projects: string[];
}

export interface ProfilesState {
	active: string;
	profiles: LocalProfile[];
}

export type ProfilesRequest =
	| { action: "list" }
	| { action: "create"; name: string }
	| { action: "rename"; id: string; name: string }
	| { action: "switch"; id: string }
	/** `confirm` repeats the id: a delete is for good, no copy is kept. */
	| { action: "delete"; id: string; confirm: string }
	| { action: "transfer"; path: string; from: string; to: string };

export interface ProfilesChange {
	state: ProfilesState;
	/** `create`: the new profile's id. */
	id?: string;
	/** `transfer`: the target's other projects with the same folder name (kept apart, never merged). */
	sameName?: string[];
}

export interface ProfilesApi {
	command(request: { action: "list" }): Promise<ProfilesState>;
	command(request: Exclude<ProfilesRequest, { action: "list" }>): Promise<ProfilesChange>;
	onChanged(callback: (state: ProfilesState) => void): () => void;
}

const EMPTY: ProfilesState = { active: DEFAULT_PROFILE_ID, profiles: [] };

/** A state read back from the core or a push: anything malformed falls away. */
export function parseProfilesState(value: unknown): ProfilesState {
	if (!value || typeof value !== "object") return EMPTY;
	const record = value as Record<string, unknown>;
	const profiles: LocalProfile[] = [];
	for (const entry of Array.isArray(record.profiles) ? record.profiles : []) {
		if (!entry || typeof entry !== "object") continue;
		const { id, name, createdAt, projects } = entry as Record<string, unknown>;
		if (typeof id !== "string" || !id) continue;
		profiles.push({
			id,
			name: typeof name === "string" ? name : "",
			createdAt: typeof createdAt === "number" ? createdAt : 0,
			projects: Array.isArray(projects) ? projects.filter((path): path is string => typeof path === "string") : [],
		});
	}
	const active = typeof record.active === "string" ? record.active : DEFAULT_PROFILE_ID;
	return { active, profiles };
}
