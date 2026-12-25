import { useSidebarPrefs } from "./sidebar-prefs";
import { useSidebarProjects } from "./sidebar-projects";

const NONE: Readonly<Record<string, string>> = {};

/**
 * The names the person gave a computer's projects, by folder (`device` absent: this computer). Apart from
 * sidebar-entries.ts, whose edits the phone's first screen does not need.
 */
export function useProjectAliases(device?: string): Readonly<Record<string, string>> {
	const local = useSidebarPrefs(s => s.groupAliases);
	const hosted = useSidebarProjects(s => (device === undefined ? undefined : s.lists[device]?.layout?.groupAliases));
	return device === undefined ? local : (hosted ?? NONE);
}
