/**
 * The Skills, Hooks and Instruction files pages' rows from stock's capability discovery: the live session's
 * (extensions/skills.ts) and a folder's read without a session, for a tab on another backend
 * (stock-helper/folder.ts), are built the same way. No omp imports.
 */

/** The part of a discovered item's `_source` the rows read. */
interface DiscoveredSource {
	provider: string;
	providerName: string;
	level?: string;
}

/** The part of stock's `Skill` a row reads. */
export interface DiscoveredSkill {
	name: string;
	path: string;
	level?: string;
	frontmatter?: { description?: string; hide?: boolean; disableModelInvocation?: boolean };
	_source: DiscoveredSource;
}

export interface SkillInfo {
	name: string;
	description: string;
	source: string;
	enabled: boolean;
	location: string;
	provider: string;
	providerName: string;
	level: string;
	managed: boolean;
	hidden: boolean;
}

/** One skill's row; `enabled` is whether the session (or the folder's settings) loads it. */
export function skillRow(skill: DiscoveredSkill, enabled: boolean, managedProvider?: string): SkillInfo {
	return {
		name: skill.name,
		description: skill.frontmatter?.description ?? "",
		source: `${skill._source.provider}:${skill.level}`,
		enabled,
		location: skill.path,
		provider: skill._source.provider,
		providerName: skill._source.providerName,
		level: skill._source?.level ?? "user",
		managed: managedProvider !== undefined && skill._source?.provider === managedProvider,
		hidden: skill.frontmatter?.hide === true || skill.frontmatter?.disableModelInvocation === true,
	};
}

/** The part of stock's `Hook` a row reads. */
export interface DiscoveredHook {
	name: string;
	type: string;
	tool: string;
	path: string;
	_source: DiscoveredSource;
}

const hookKey = (hook: DiscoveredHook) => `${hook.type}:${hook.tool}:${hook.name}`;

/** Every discovered hook (`all`), enabled when the `disabledExtensions`-filtered discovery (`enabled`) has it. */
export function hookRows(
	all: readonly DiscoveredHook[],
	enabled: readonly DiscoveredHook[],
	toExtensionId: ((hook: DiscoveredHook) => string) | undefined,
) {
	const enabledKeys = new Set(enabled.map(hookKey));
	return all
		.map(hook => ({
			id: toExtensionId?.(hook) ?? `hook:${hookKey(hook)}`,
			name: hook.name,
			event: `${hook.type}:${hook.tool}`,
			enabled: enabledKeys.has(hookKey(hook)),
			source: hook._source.provider,
			path: hook.path,
		}))
		.sort((a, b) => a.name.localeCompare(b.name, undefined, { sensitivity: "base" }));
}

/** The part of stock's `ContextFile` a row reads. */
export interface DiscoveredContextFile {
	path: string;
	level: string;
	_source: DiscoveredSource;
}

/**
 * Instruction files grouped by stock's disable id `context-file:<level>:<basename>`: one id covers every file of that
 * name at that level, so one row lists them all. Shadowed files stay listed.
 */
export function contextFileRows(
	all: readonly DiscoveredContextFile[],
	disabled: ReadonlySet<string>,
	toExtensionId: ((file: DiscoveredContextFile) => string | undefined) | undefined,
) {
	const rows = new Map<
		string,
		{ id: string; name: string; level: string; enabled: boolean; files: { path: string; provider: string }[] }
	>();
	for (const file of all) {
		const id = toExtensionId?.(file);
		if (!id) continue;
		const row = rows.get(id) ?? {
			id,
			name: id.slice(id.lastIndexOf(":") + 1),
			level: file.level,
			enabled: !disabled.has(id),
			files: [],
		};
		if (!row.files.some(entry => entry.path === file.path)) {
			row.files.push({ path: file.path, provider: file._source.providerName });
		}
		rows.set(id, row);
	}
	return [...rows.values()].sort(
		(a, b) => a.level.localeCompare(b.level) || a.name.localeCompare(b.name, undefined, { sensitivity: "base" }),
	);
}

/** The part of stock's `PromptTemplate` the probe reads. */
interface ArgumentTemplate {
	name: string;
	description: string;
	content: string;
	source: string;
}

const PROBE_NAME = "momo-argument-probe";
const PROBE_ARGUMENT = "momo-probe-argument";

/**
 * Whether `template` takes its arguments inline (`$1`, `$@`, `$ARGUMENTS`, `{{args}}`, …) rather than as text stock
 * appends after it, read off stock's own `expandPromptTemplate`: an appended argument renders as the bare expansion,
 * a blank line and the argument. omp 19.4 made `templateUsesInlineArgPlaceholders` private; the expansion is the one
 * way every omp since 19.2 exposes it. A template stock cannot render takes none.
 */
export function takesInlineArguments(
	template: ArgumentTemplate,
	expand: (text: string, templates: ArgumentTemplate[]) => string,
): boolean {
	const probe = { ...template, name: PROBE_NAME };
	try {
		const bare = expand(`/${PROBE_NAME}`, [probe]);
		const given = expand(`/${PROBE_NAME} ${PROBE_ARGUMENT}`, [probe]);
		return given !== (bare.length === 0 ? PROBE_ARGUMENT : `${bare}\n\n${PROBE_ARGUMENT}`);
	} catch {
		return false;
	}
}
