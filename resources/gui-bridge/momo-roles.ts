/**
 * Momo's own model roles and agent tiers held on stock's settings
 * (contracts and the role list: momo-role-contracts.ts).
 *
 * - Each `MOMO_ROLES` id is stock's `modelRoles.<id>` held as a runtime
 *   override: merged in per key (`Settings.overrideModelRoles`, so `--smol`
 *   and the like keep their runtime values), never persisted (stock's
 *   override layer has no save), and left alone while config.yml or a project
 *   config sets the id (`getGlobalModelRole` / `getProjectModelRole`) or a
 *   runtime value Momo did not write is there. Stock lists it with its
 *   custom roles and resolves `@<id>` everywhere, subagents included (their
 *   overlay settings read the parent live).
 * - `AGENT_TIERS` fill `task.agentModelOverrides` per agent the same way, only
 *   while stock's bundled agent of that name has no `model:` line. Overrides
 *   outrank an agent file's own `model:`, so a user's own agent file of that
 *   name with a model line gets it back at spawn (`before_subagent_spawn`).
 * - The user's picks are a JSON file every omp of this computer shares
 *   (`OMP_GUI_MOMO_ROLES`); `settleMomoRoles` re-reads it before every
 *   turn and around the Settings reads and writes.
 * - Stock's `/modelpreset save` snapshots `getModelRoles()` (runtime layer
 *   included) and writes it with the `modelPresets` handle's `setEntry`, so
 *   that handle's `setEntry` drops every role Momo holds in that Settings
 *   (same id, same value) from the entry it persists. The guard sits on the
 *   write itself: however long the command takes and whatever path saves a
 *   preset (RPC, TUI, ACP), a held role never reaches config.yml. A role the
 *   user set (config, project, `--config`) is not held, so it is saved as is.
 * - Stock modules load where a settle or a hook uses them: settings.ts imports this module, and a static import
 *   would tie every settings action to them at link time.
 */
import * as fs from "node:fs";
import * as path from "node:path";
import type { ExtensionAPI } from "@oh-my-pi/pi-coding-agent";
import {
	AGENT_TIERS,
	crossAccountRoleRefusal,
	findCrossAccountRoleForInvocation,
	heldRoleValue,
	MOMO_ROLES,
	MOMO_ROLES_ENV,
	OPTIONAL_STOCK_ROLE_OVERRIDES,
	parseRoleAccountIds,
	parseRolePicks,
} from "./momo-role-contracts";

export const methods = {};

/** The slice of stock's `Settings` this module reads and writes. */
export interface RoleSettings {
	getGlobalModelRole(role: string): string | undefined;
	getProjectModelRole(role: string): string | undefined;
	getGlobalSettings(): unknown;
	getProjectSettings(): unknown;
	overlayLayers(): { overrides: unknown };
	overrideModelRoles(roles: Record<string, string>): void;
}

/** Stock's `lookup` (config/registry), handed in by the caller that loaded it. */
type Lookup = (id: string) => unknown;

/** What Momo wrote into each Settings' runtime layer: `role:<id>` / `agent:<name>` → value. */
const held = new WeakMap<object, Map<string, string>>();

function heldIn(scope: object): Map<string, string> {
	let map = held.get(scope);
	if (!map) {
		map = new Map();
		held.set(scope, map);
	}
	return map;
}

function record(value: unknown): Record<string, unknown> {
	return typeof value === "object" && value !== null && !Array.isArray(value)
		? (value as Record<string, unknown>)
		: {};
}

/** The user's picks (role id → model); nothing when the file is missing or unreadable. */
export function readRolePicks(): Record<string, string> {
	const file = process.env[MOMO_ROLES_ENV];
	if (!file) return {};
	try {
		return parseRolePicks(JSON.parse(fs.readFileSync(file, "utf8")));
	} catch {
		return {};
	}
}

/** Optional account bindings (`reviewAccountId`, `smolAccountId`) stored beside picks in `momo-roles.json`. */
export function readRoleAccountIds(): Record<string, string> {
	const file = process.env[MOMO_ROLES_ENV];
	if (!file) return {};
	try {
		return parseRoleAccountIds(JSON.parse(fs.readFileSync(file, "utf8")));
	} catch {
		return {};
	}
}

/** Store (or clear) the pick for an Momo role; every omp of this computer takes it up at its next settle. */
export function writeRolePick(id: string, pick: string | undefined): void {
	const file = process.env[MOMO_ROLES_ENV];
	if (!file) throw new Error("Momo roles need OMP_GUI_MOMO_ROLES");
	let raw: unknown;
	try {
		raw = JSON.parse(fs.readFileSync(file, "utf8"));
	} catch {
		raw = undefined;
	}
	const picks: Record<string, string> = { ...parseRoleAccountIds(raw), ...parseRolePicks(raw) };
	if (pick) picks[id] = pick;
	else delete picks[id];
	fs.mkdirSync(path.dirname(file), { recursive: true });
	const temp = `${file}.${process.pid}.tmp`;
	fs.writeFileSync(temp, `${JSON.stringify(picks, null, "\t")}\n`, { mode: 0o600 });
	fs.renameSync(temp, file);
}

/** Whether config.yml or a project config sets Momo role `id` (the user's own value wins). */
export function roleConfigured(settings: RoleSettings, id: string): boolean {
	return Boolean(settings.getGlobalModelRole(id)?.trim() || settings.getProjectModelRole(id)?.trim());
}

/** Drop key `key` of the record setting `id` from the runtime layer (the rest of that layer stays). */
function dropRuntimeEntry(
	lookup: Lookup,
	settings: RoleSettings,
	id: string,
	segments: readonly string[],
	key: string,
): void {
	const handle = lookup(id) as { override(scope: object, value: unknown): void; clearOverride(scope: object): void };
	let layer: unknown = settings.overlayLayers().overrides;
	for (const segment of segments) layer = record(layer)[segment];
	const next = { ...record(layer) };
	delete next[key];
	if (Object.keys(next).length > 0) handle.override(settings, next);
	else handle.clearOverride(settings);
}

/** The `modelPresets` handles whose writes are guarded (one wrapper per handle, whatever the rebinds). */
const guarded = new WeakSet<object>();

/** `entry` without the roles Momo holds in `scope` (same id and value), so a saved preset never carries them. */
export function withoutHeldRoles(scope: object, entry: unknown): unknown {
	const mine = held.get(scope);
	const roles = record(record(entry).modelRoles);
	if (!mine || Object.keys(roles).length === 0) return entry;
	const kept = Object.fromEntries(Object.entries(roles).filter(([id, value]) => mine.get(`role:${id}`) !== value));
	return { ...record(entry), modelRoles: kept };
}

function settleRoles(lookup: Lookup, settings: RoleSettings, mine: Map<string, string>): void {
	const picks = readRolePicks();
	const roleAccountIds = readRoleAccountIds();
	const sessionAccountId = process.env.OMP_GUI_ACCOUNT_ID?.trim() || undefined;
	const runtime = record(record(settings.overlayLayers().overrides).modelRoles);
	for (const role of MOMO_ROLES) {
		const key = `role:${role.id}`;
		const current = runtime[role.id];
		const ours = mine.get(key);
		// A runtime value Momo did not write (a `--config` flag, stock's own setter) is not ours to touch.
		if (current !== undefined && current !== ours) {
			mine.delete(key);
			continue;
		}
		if (roleConfigured(settings, role.id)) {
			if (ours !== undefined) dropRuntimeEntry(lookup, settings, "modelRoles", ["modelRoles"], role.id);
			mine.delete(key);
			continue;
		}
		// R7 P1-3: Never apply a role model bound to a DIFFERENT account inside this OMP session's
		// runtime overrides, or stock would silently execute/bill that role under the wrong account!
		const boundAccountId = roleAccountIds[`${role.id}AccountId`];
		if (sessionAccountId && boundAccountId && boundAccountId !== sessionAccountId) {
			if (ours !== undefined) dropRuntimeEntry(lookup, settings, "modelRoles", ["modelRoles"], role.id);
			mine.delete(key);
			continue;
		}
		const want = heldRoleValue(role, picks[role.id]);
		if (current !== want) settings.overrideModelRoles({ [role.id]: want });
		mine.set(key, want);
	}
	// Optional stock role overrides synced from Orchestration (e.g. `fastHelper` -> `smol`).
	// Never overwrites user's config.yml/project config or a runtime value Momo did not set.
	for (const id of OPTIONAL_STOCK_ROLE_OVERRIDES) {
		const key = `role:${id}`;
		const current = runtime[id];
		const ours = mine.get(key);
		if (current !== undefined && current !== ours) {
			mine.delete(key);
			continue;
		}
		const boundAccountId = roleAccountIds[`${id}AccountId`];
		const wrongAccount = Boolean(sessionAccountId && boundAccountId && boundAccountId !== sessionAccountId);
		const want = picks[id];
		if (!want || wrongAccount || roleConfigured(settings, id)) {
			if (ours !== undefined) dropRuntimeEntry(lookup, settings, "modelRoles", ["modelRoles"], id);
			mine.delete(key);
			continue;
		}
		if (current !== want) settings.overrideModelRoles({ [id]: want });
		mine.set(key, want);
	}
}

function persistedAgentModel(settings: RoleSettings, agent: string): boolean {
	return [settings.getGlobalSettings(), settings.getProjectSettings()].some(
		layer => record(record(record(layer).task).agentModelOverrides)[agent] !== undefined,
	);
}

function settleAgentTiers(
	lookup: Lookup,
	bundledAgent: (name: string) => { model?: readonly string[] } | undefined,
	settings: RoleSettings,
	mine: Map<string, string>,
): void {
	const handle = lookup("task.agentModelOverrides") as { override(scope: object, value: unknown): void } | undefined;
	if (!handle) return;
	for (const [agent, tier] of Object.entries(AGENT_TIERS)) {
		const key = `agent:${agent}`;
		const runtime = record(record(record(settings.overlayLayers().overrides).task).agentModelOverrides);
		const current = runtime[agent];
		const ours = mine.get(key);
		const want = tier.join(",");
		if (current !== undefined && current !== ours) {
			mine.delete(key);
			continue;
		}
		// Only the hole stock leaves: its bundled agent without a model line, and nothing the user set.
		const bundled = bundledAgent(agent);
		if (!bundled || (bundled.model?.length ?? 0) > 0 || persistedAgentModel(settings, agent)) {
			if (ours !== undefined)
				dropRuntimeEntry(lookup, settings, "task.agentModelOverrides", ["task", "agentModelOverrides"], agent);
			mine.delete(key);
			continue;
		}
		if (current !== want) handle.override(settings, { ...runtime, [agent]: want });
		mine.set(key, want);
	}
}

/**
 * Bring the held roles and agent tiers in line with the picks file and the user's persisted layers. Nothing awaits
 * once stock's modules are here: one settle reads and writes the runtime layer in one go.
 */
export async function settleMomoRoles(settings: RoleSettings): Promise<void> {
	const [{ lookup }, { getBundledAgent }] = await Promise.all([
		import("./omp/pi-coding-agent/config/registry"),
		import("./omp/pi-coding-agent/task/agents"),
	]);
	const mine = heldIn(settings);
	settleRoles(lookup, settings, mine);
	settleAgentTiers(lookup, getBundledAgent, settings, mine);
}

/** Settings whose `modelRoles` changes are watched (one listener per instance, whatever the rebinds). */
const watched = new WeakSet<object>();

/** Guard the preset writes and watch `scope`'s roles, once per handle and per Settings. */
async function watchRoles(pi: ExtensionAPI, scope: RoleSettings): Promise<void> {
	const { lookup } = await import("./omp/pi-coding-agent/config/registry");
	const presets = lookup("modelPresets") as
		| { setEntry?(scope: object, key: string, value: unknown): void }
		| undefined;
	if (presets?.setEntry && !guarded.has(presets)) {
		guarded.add(presets);
		const write = presets.setEntry.bind(presets);
		presets.setEntry = (scope, key, value) =>
			write(scope, key, value === undefined ? value : withoutHeldRoles(scope, value));
	}
	const roles = lookup("modelRoles") as { listen?(scope: object, onChange: () => void): unknown } | undefined;
	if (!watched.has(scope) && roles?.listen) {
		watched.add(scope);
		// `/modelpreset switch` clears every runtime role its preset does not list (stock `writePresetRoles`); a
		// preset never lists a held role, so it comes back once that write is done. Holding is runtime-only.
		roles.listen(scope, () => {
			void settleMomoRoles(scope).catch(error =>
				pi.logger.error("gui-bridge: Momo roles failed", { error: String(error) }),
			);
		});
	}
}

export function install(pi: ExtensionAPI): void {
	const settings = (): RoleSettings => pi.pi.Settings.instance as unknown as RoleSettings;
	// The hooks below register in this tick; the guards need stock's registry, loaded by the startup settle already.
	void watchRoles(pi, settings()).catch(error =>
		pi.logger.error("gui-bridge: Momo role guards failed", { error: String(error) }),
	);
	// A pick made on another tab, or a config.yml edit, applies from this session's next turn.
	pi.on("before_agent_start", async () => {
		await settleMomoRoles(settings());
		return undefined;
	});
	// R8 P1-4 & R9 P1-5: Block in-process `task` / role tool calls bound to a DIFFERENT account than
	// this session's active `OMP_GUI_ACCOUNT_ID` so they NEVER silently execute under the wrong account!
	pi.on("tool_call", event => {
		const input = record(event.input);
		const conflict = findCrossAccountRoleForInvocation(
			input.agent ?? input.role,
			input.model,
			readRoleAccountIds(),
			process.env.OMP_GUI_ACCOUNT_ID,
			{ modelRole: input.modelRole, patterns: input.patterns },
		);
		if (conflict) {
			return { block: true, reason: crossAccountRoleRefusal(conflict) };
		}
		return undefined;
	});
	// The held tier outranks an agent file's own `model:` line; a user's own agent of that name keeps its line.
	pi.on("before_subagent_spawn", async (event, ctx) => {
		// R9 P1-5: Inspect stock `BeforeSubagentSpawnEvent`'s real fields (`modelRole`, `patterns`,
		// `agent`) AND return `{ block: true, reason }` (stock catches/logs thrown exceptions instead
		// of blocking the spawn!).
		const spawnEvent = event as {
			agent?: unknown;
			model?: unknown;
			modelRole?: unknown;
			patterns?: unknown;
		};
		const conflict = findCrossAccountRoleForInvocation(
			spawnEvent.agent,
			spawnEvent.model,
			readRoleAccountIds(),
			process.env.OMP_GUI_ACCOUNT_ID,
			{ modelRole: spawnEvent.modelRole, patterns: spawnEvent.patterns },
		);
		if (conflict) {
			return { block: true, reason: crossAccountRoleRefusal(conflict) };
		}
		if (!(event.agent in AGENT_TIERS) || !held.get(settings())?.has(`agent:${event.agent}`)) return undefined;
		const session = pi.pi.AgentRegistry.global().get(pi.pi.MAIN_AGENT_ID)?.session;
		const { discoverAgents, getAgent } = await import("./omp/pi-coding-agent/task/discovery");
		const { agents } = await discoverAgents(ctx.cwd, undefined, session?.effectiveExtensionRoots);
		const own = getAgent(agents, event.agent);
		if (!own || own.source === "bundled" || !own.model?.length) return undefined;
		return { model: own.model };
	});
}
