/**
 * Dependency-free user-profile contracts shared by main, the renderer and the
 * packaged bridge: how the agent addresses the user and how much development
 * background it assumes (Settings › General › Profile, prefs `userProfile`).
 * Stock omp has no such setting; modes/user-profile.ts appends the section
 * built here through `before_agent_start`, like the reply language. Its words are `person-sections.json`, which the
 * core also renders for a chat on another backend (`sidecar/person_rules.rs`).
 */

import SECTION from "./person-sections.json" with { type: "json" };

/** prefs key (electron-store `prefs`). */
export const USER_PROFILE_PREF = "userProfile";

/** Development experience, least to most; the order Settings lists them in. */
export const EXPERIENCE_LEVELS = ["beginner", "vibe-coder", "junior", "expert"] as const;
export type ExperienceLevel = (typeof EXPERIENCE_LEVELS)[number];

export interface UserProfile {
	/** How the agent addresses the user; empty = not set. */
	name: string;
	experience: ExperienceLevel | null;
}

export const EMPTY_USER_PROFILE: UserProfile = { name: "", experience: null };

/** A name longer than this, or with control characters, is not a form of address. */
export const USER_PROFILE_NAME_MAX = 64;

function isName(value: unknown): value is string {
	return typeof value === "string" && value.trim().length <= USER_PROFILE_NAME_MAX && !/\p{Cc}/u.test(value);
}

function isExperience(value: unknown): value is ExperienceLevel {
	return (EXPERIENCE_LEVELS as readonly unknown[]).includes(value);
}

/** A well-formed profile, exactly as prefs stores it and `user_profile_set` takes it. */
export function isUserProfile(value: unknown): value is UserProfile {
	if (typeof value !== "object" || value === null) return false;
	const { name, experience } = value as Record<string, unknown>;
	return isName(name) && (experience === null || isExperience(experience));
}

/** Untrusted JSON (a stored pref, an env value) → a profile; anything malformed reads as not set. */
export function normalizeUserProfile(raw: unknown): UserProfile {
	if (typeof raw !== "object" || raw === null) return { ...EMPTY_USER_PROFILE };
	const { name, experience } = raw as Record<string, unknown>;
	return {
		name: isName(name) ? name.trim() : "",
		experience: isExperience(experience) ? experience : null,
	};
}

/** The system-prompt section for `profile`; undefined when nothing is set. */
export function userProfileInstruction(profile: UserProfile): string | undefined {
	const lines: string[] = [];
	if (profile.name) {
		lines.push(SECTION.name.replace("{name}", () => JSON.stringify(profile.name)));
	}
	if (profile.experience) {
		// What each level changes: vocabulary and assumed background, never answer length.
		const { label, guidance } = SECTION.levels[profile.experience];
		lines.push(SECTION.experience.replace("{label}", label).replace("{guidance}", guidance));
	}
	return lines.length ? ["<user-profile>", ...lines, "</user-profile>"].join("\n") : undefined;
}
