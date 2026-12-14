/**
 * The `extensions` worker (`host.ts extensions`): everything the extension updater (the core's `tools/ext.rs`)
 * asks of this computer's omp without a session: what is installed (marketplaces, plugins,
 * MCP servers), the catalog refresh, the plugin version checks and their upgrades. The contracts
 * are in extensions-contracts.ts; the pure decisions beside stock's records (linked/pinned plugins, skill origins) in extension-specs.ts.
 *
 * Stock does every mutation (`MarketplaceManager.updateMarketplace` / `upgradePlugin`, `PluginManager.upgrade`); this file only reads stock's state, shapes it, and decides what Momo must not
 * touch. Stock modules are imported at call time from the user's omp (`OMP_PACKAGE_ROOT`, omp-package.ts), never at
 * module load: the stock and terminals workers must start on an install that has none of them. No answer carries an
 * env value, a header, a token or a URL credential.
 */
import * as fs from "node:fs/promises";
import * as os from "node:os";
import * as path from "node:path";
import {
	addedRestartEntries,
	classifyActivation,
	type PluginActivation,
	pluginRequiresRestart,
} from "../extensions/activation-core";
import { loadMomoMcp } from "../extensions/mcp-projection";
import { loadOmpModule } from "../omp-package";
import { classifySkillOrigin, isLinkedSpec, isPinnedGitRef, isPinnedNpmSpec } from "./extension-specs";
import type {
	HelperInventory,
	HelperMarketplace,
	HelperMcpServer,
	HelperPlugin,
	MarketplaceRefreshResult,
	PluginCheckResult,
	PluginPreviewResult,
	PluginSelector,
	PluginUpgradeResult,
} from "./extensions-contracts";
import { discoverSkills, withoutCredentials } from "./folder";

/** One metadata request to an npm registry. */
const REGISTRY_TIMEOUT_MS = 30_000;

// ─── The user's stock, as far as this worker reads it ───────────────────────────────────────────────────────

interface MarketplaceRegistryEntry {
	name: string;
	sourceType: string;
	sourceUri: string;
	catalogPath: string;
	updatedAt: string;
}
interface InstalledPluginEntry {
	version: string;
	installPath: string;
	enabled?: boolean;
}
/** A catalog's plugin entry, passed back to stock's `resolvePluginSource` as stock read it. */
interface CatalogPluginEntry {
	name: string;
	version?: string;
	source: unknown;
}
interface InstalledPluginSummary {
	id: string;
	scope: "user" | "project";
	entries: InstalledPluginEntry[];
}
interface MarketplaceManagerOptions {
	marketplacesRegistryPath: string;
	installedRegistryPath: string;
	projectInstalledRegistryPath?: string;
	marketplacesCacheDir: string;
	pluginsCacheDir: string;
	clearPluginRootsCache?: (extraPaths?: readonly string[]) => void;
}
interface StockMarketplaceManager {
	listMarketplaces(): Promise<MarketplaceRegistryEntry[]>;
	listAvailablePlugins(marketplace?: string): Promise<CatalogPluginEntry[]>;
	updateMarketplace(name: string): Promise<MarketplaceRegistryEntry>;
	listInstalledPlugins(): Promise<InstalledPluginSummary[]>;
	checkForUpdates(): Promise<Array<{ pluginId: string; scope: "user" | "project"; from: string; to: string }>>;
	upgradePlugin(pluginId: string, scope?: "user" | "project"): Promise<InstalledPluginEntry>;
}
interface MarketplaceModule {
	MarketplaceManager: new (options: MarketplaceManagerOptions) => StockMarketplaceManager;
	getInstalledPluginsRegistryPath(): string;
	getMarketplacesCacheDir(): string;
	getMarketplacesRegistryPath(): string;
	getPluginsCacheDir(): string;
	parsePluginId(id: string): { name: string; marketplace: string } | null;
	resolvePluginSource(
		entry: CatalogPluginEntry,
		context: { marketplaceClonePath?: string; catalogMetadata?: unknown; tmpDir: string },
	): Promise<{ dir: string; tempCloneRoot?: string }>;
}
interface HelpersModule {
	clearPluginRootsAndCaches(extraPaths?: readonly string[]): void;
	resolveActiveProjectRegistryPath(cwd: string): Promise<string | null>;
}
interface StockInstalledPlugin {
	name: string;
	version: string;
	enabled: boolean;
}
interface ScopedPlugin {
	name: string;
	path: string;
	version: string;
	enabledFeatures: string[] | null;
}
interface LoaderModule {
	getEnabledPlugins(cwd: string): Promise<ScopedPlugin[]>;
	resolvePluginManifestEntries(plugin: ScopedPlugin, key: "extensions" | "tools" | "hooks"): readonly unknown[];
}
interface StockPluginManager {
	list(): Promise<StockInstalledPlugin[]>;
	upgrade(name: string): Promise<{ from: string | undefined; plugin: StockInstalledPlugin; changed: boolean }>;
}
interface ManagerModule {
	PluginManager: new (cwd?: string) => StockPluginManager;
}
interface GitUrlModule {
	parseGitUrl(source: string): { repo?: string; ref?: string } | null;
}
interface UtilsModule {
	getPluginsPackageJson(): string;
	getPluginsNodeModules(): string;
	expandTilde(filePath: string): string;
}
interface NpmRegistry {
	url: string;
	authorization?: string;
}
interface NpmRegistryModule {
	loadNpmRegistryResolver(): Promise<(pkg: string) => NpmRegistry>;
	npmRegistryPackageUrl(registry: NpmRegistry, pkg: string, tag?: string): string;
}

/** Where a run that needs a working directory but has no project uses: the user's home, never a project. */
const neutralCwd = () => os.homedir();

// ─── Parameters ─────────────────────────────────────────────────────────────────────────────────────────────

function record(params: unknown): Record<string, unknown> {
	if (typeof params !== "object" || params === null || Array.isArray(params)) throw new Error("Invalid parameters");
	return params as Record<string, unknown>;
}

function stringParam(params: Record<string, unknown>, key: string): string {
	const value = params[key];
	if (typeof value !== "string" || value === "") throw new Error(`Missing ${key}`);
	return value;
}

function scopeParam(params: Record<string, unknown>): "user" | "project" {
	if (params.scope !== "user" && params.scope !== "project") throw new Error("Invalid scope");
	return params.scope;
}

function cwdParam(params: Record<string, unknown>): string | null {
	return typeof params.cwd === "string" && params.cwd !== "" ? params.cwd : null;
}

function pluginSelector(params: unknown): PluginSelector {
	const input = record(params);
	const channel = input.channel;
	if (channel !== "marketplace" && channel !== "npm" && channel !== "git") throw new Error("Invalid plugin channel");
	return { channel, id: stringParam(input, "id"), scope: scopeParam(input), cwd: cwdParam(input) };
}

/** `cwds`, resolved and deduplicated in order. */
function inventoryCwds(params: unknown): string[] {
	const value = record(params ?? {}).cwds;
	if (value === undefined) return [];
	if (!Array.isArray(value) || !value.every(item => typeof item === "string")) throw new Error("Invalid cwds");
	return [...new Set((value as string[]).filter(Boolean).map(cwd => path.resolve(cwd)))];
}

// ─── Marketplaces and marketplace plugins ───────────────────────────────────────────────────────────────────

/** The manager `omp plugin` builds (`createMarketplaceManager` in extensions/shared.ts), with an explicit project registry. */
async function marketplaceManager(projectRegistryPath: string | null): Promise<StockMarketplaceManager> {
	const [mod, helpers] = await Promise.all([
		loadOmpModule<MarketplaceModule>(
			"pi-coding-agent/extensibility/plugins/marketplace",
			"MarketplaceManager",
			"getInstalledPluginsRegistryPath",
			"getMarketplacesCacheDir",
			"getMarketplacesRegistryPath",
			"getPluginsCacheDir",
		),
		loadOmpModule<HelpersModule>(
			"pi-coding-agent/discovery/helpers",
			"clearPluginRootsAndCaches",
			"resolveActiveProjectRegistryPath",
		),
	]);
	return new mod.MarketplaceManager({
		marketplacesRegistryPath: mod.getMarketplacesRegistryPath(),
		installedRegistryPath: mod.getInstalledPluginsRegistryPath(),
		...(projectRegistryPath ? { projectInstalledRegistryPath: projectRegistryPath } : {}),
		marketplacesCacheDir: mod.getMarketplacesCacheDir(),
		pluginsCacheDir: mod.getPluginsCacheDir(),
		clearPluginRootsCache: helpers.clearPluginRootsAndCaches,
	});
}

/** The project registry a `cwd` resolves to (stock's own rule), or null. */
async function projectRegistryPath(cwd: string): Promise<string | null> {
	const helpers = await loadOmpModule<HelpersModule>(
		"pi-coding-agent/discovery/helpers",
		"resolveActiveProjectRegistryPath",
	);
	return helpers.resolveActiveProjectRegistryPath(cwd);
}

/** The manager for a selector's scope; a project scope without a project registry is an error. */
async function managerFor(selector: { scope: "user" | "project"; cwd: string | null }) {
	if (selector.scope === "user") return marketplaceManager(null);
	const registry = selector.cwd ? await projectRegistryPath(selector.cwd) : null;
	if (!registry) throw new Error("This project has no plugin registry");
	return marketplaceManager(registry);
}

async function installedMarketplacePlugin(
	manager: StockMarketplaceManager,
	id: string,
	scope: "user" | "project",
): Promise<InstalledPluginEntry> {
	const summary = (await manager.listInstalledPlugins()).find(item => item.id === id && item.scope === scope);
	const entry = summary?.entries[0];
	if (!entry) throw new Error(`Plugin "${id}" is not installed in ${scope} scope`);
	return entry;
}

// ─── npm and git plugins ────────────────────────────────────────────────────────────────────────────────────

/** `dependencies` of the user's `plugins/package.json`: what stock recorded for every npm/git/linked install. */
async function recordedSpecs(): Promise<Record<string, string>> {
	const utils = await loadOmpModule<UtilsModule>("pi-utils", "getPluginsPackageJson");
	let text: string;
	try {
		text = await fs.readFile(utils.getPluginsPackageJson(), "utf8");
	} catch (error) {
		if (error instanceof Error && "code" in error && error.code === "ENOENT") return {};
		throw error;
	}
	const parsed: unknown = JSON.parse(text);
	if (typeof parsed !== "object" || parsed === null || !("dependencies" in parsed)) return {};
	const dependencies = parsed.dependencies;
	if (typeof dependencies !== "object" || dependencies === null) return {};
	const specs: Record<string, string> = {};
	for (const [name, spec] of Object.entries(dependencies)) if (typeof spec === "string") specs[name] = spec;
	return specs;
}

async function pluginManager(cwd: string | null): Promise<StockPluginManager> {
	const mod = await loadOmpModule<ManagerModule>("pi-coding-agent/extensibility/plugins/manager", "PluginManager");
	return new mod.PluginManager(cwd ?? neutralCwd());
}

async function channelOfSpec(spec: string | undefined): Promise<"npm" | "git" | "linked"> {
	if (spec === undefined || isLinkedSpec(spec)) return "linked";
	const gitUrl = await loadOmpModule<GitUrlModule>("pi-coding-agent/extensibility/plugins/git-url", "parseGitUrl");
	return gitUrl.parseGitUrl(spec) ? "git" : "npm";
}

/** The installed version and recorded spec of one npm/git plugin. */
async function recordedPlugin(id: string, cwd: string | null) {
	const [plugins, specs] = await Promise.all([(await pluginManager(cwd)).list(), recordedSpecs()]);
	const plugin = plugins.find(item => item.name === id);
	if (!plugin) throw new Error(`Plugin "${id}" is not installed`);
	return { installed: plugin.version || null, spec: specs[id] ?? null };
}

/** Whether Momo must leave a recorded npm/git plugin alone (see extension-specs.ts). */
async function pinnedPlugin(channel: "npm" | "git", spec: string, installed: string | null): Promise<boolean> {
	if (channel === "npm") return isPinnedNpmSpec(spec, installed);
	const gitUrl = await loadOmpModule<GitUrlModule>("pi-coding-agent/extensibility/plugins/git-url", "parseGitUrl");
	return isPinnedGitRef(gitUrl.parseGitUrl(spec)?.ref);
}

/** The packument of `name` on the registry stock resolves for it (the user's .npmrc / bunfig). */
async function npmPackument(name: string, accept: string): Promise<unknown> {
	const registryModule = await loadOmpModule<NpmRegistryModule>(
		"pi-coding-agent/cli/npm-registry",
		"loadNpmRegistryResolver",
		"npmRegistryPackageUrl",
	);
	const registry = (await registryModule.loadNpmRegistryResolver())(name);
	const response = await fetch(registryModule.npmRegistryPackageUrl(registry, name), {
		headers: { accept, ...(registry.authorization ? { authorization: registry.authorization } : {}) },
		signal: AbortSignal.timeout(REGISTRY_TIMEOUT_MS),
	});
	if (!response.ok) throw new Error(`npm registry answered ${response.status} for ${name}`);
	return response.json();
}

function latestOf(packument: unknown): string | null {
	const tags =
		typeof packument === "object" && packument !== null && "dist-tags" in packument ? packument["dist-tags"] : null;
	const latest = typeof tags === "object" && tags !== null && "latest" in tags ? tags.latest : null;
	return typeof latest === "string" ? latest : null;
}

/** `dist-tags.latest` of `name` (the abbreviated packument). */
async function npmLatest(name: string): Promise<string | null> {
	return latestOf(await npmPackument(name, "application/vnd.npm.install-v1+json; q=1.0, application/json; q=0.8"));
}

// ─── What an upgrade would install ──────────────────────────────────────────────────────────────────────────

interface PackageManifest {
	/** The omp plugin manifest: `omp`, else `pi` (stock's loader rule); untrusted JSON. */
	manifest: unknown;
	version: string | null;
}

function manifestOf(pkg: unknown): PackageManifest {
	if (typeof pkg !== "object" || pkg === null) return { manifest: undefined, version: null };
	const fields = pkg as { omp?: unknown; pi?: unknown; version?: unknown };
	return { manifest: fields.omp || fields.pi, version: typeof fields.version === "string" ? fields.version : null };
}

/** A folder's `package.json` as a plugin manifest; a folder without one (a Claude-format plugin) declares nothing. */
async function folderManifest(dir: string): Promise<PackageManifest> {
	try {
		return manifestOf(JSON.parse(await fs.readFile(path.join(dir, "package.json"), "utf8")));
	} catch (error) {
		if (error instanceof Error && "code" in error && error.code === "ENOENT") return manifestOf(null);
		throw error;
	}
}

/** Read a catalog source the way stock's install fetches it (`resolvePluginSource`: a clone for a remote one), then drop the clone. */
async function sourceManifest(
	entry: CatalogPluginEntry,
	context: { marketplaceClonePath?: string; catalogMetadata?: unknown },
): Promise<PackageManifest> {
	const market = await loadOmpModule<MarketplaceModule>(
		"pi-coding-agent/extensibility/plugins/marketplace",
		"resolvePluginSource",
	);
	const { dir, tempCloneRoot } = await market.resolvePluginSource(entry, { ...context, tmpDir: os.tmpdir() });
	try {
		return await folderManifest(dir);
	} finally {
		if (tempCloneRoot) await fs.rm(tempCloneRoot, { recursive: true, force: true });
	}
}

/** The installed manifest and the candidate's, for a marketplace plugin: the catalog entry an upgrade reinstalls. */
async function marketplaceCandidate(selector: PluginSelector): Promise<[PackageManifest, PackageManifest]> {
	const [manager, market, utils] = await Promise.all([
		managerFor(selector),
		loadOmpModule<MarketplaceModule>("pi-coding-agent/extensibility/plugins/marketplace", "parsePluginId"),
		loadOmpModule<UtilsModule>("pi-utils", "expandTilde"),
	]);
	const parsed = market.parsePluginId(selector.id);
	if (!parsed) throw new Error(`Invalid plugin ID: "${selector.id}"`);
	const registry = (await manager.listMarketplaces()).find(entry => entry.name === parsed.marketplace);
	if (!registry) throw new Error(`Marketplace "${parsed.marketplace}" not found`);
	const entry = (await manager.listAvailablePlugins(parsed.marketplace)).find(item => item.name === parsed.name);
	if (!entry) throw new Error(`Plugin "${parsed.name}" not found in marketplace "${parsed.marketplace}"`);
	const catalogPath = path.resolve(utils.expandTilde(registry.catalogPath));
	const catalog: unknown = JSON.parse(await fs.readFile(catalogPath, "utf8"));
	const catalogMetadata =
		typeof catalog === "object" && catalog !== null && "metadata" in catalog ? catalog.metadata : undefined;
	// Stock's `#resolveMarketplaceRoot`: a local marketplace is its own folder, a fetched one the catalog's folder.
	const marketplaceClonePath =
		registry.sourceType === "local" ? path.resolve(utils.expandTilde(registry.sourceUri)) : path.dirname(catalogPath);
	const installed = await installedMarketplacePlugin(manager, selector.id, selector.scope);
	const candidate = await sourceManifest(entry, { marketplaceClonePath, catalogMetadata });
	// The version is stock's own (`checkForUpdates`, its catalog-version precedence), the one the check row shows.
	const outdated = (await manager.checkForUpdates()).find(
		update => update.pluginId === selector.id && update.scope === selector.scope,
	);
	return [
		await folderManifest(installed.installPath),
		{ ...candidate, version: outdated?.to ?? (installed.version || null) },
	];
}

/** The installed manifest and the candidate's, for an npm or git plugin: what `PluginManager.upgrade` would install. */
async function packageCandidate(selector: PluginSelector): Promise<[PackageManifest, PackageManifest]> {
	const { spec } = await recordedPlugin(selector.id, selector.cwd);
	if (spec === null || isLinkedSpec(spec))
		throw new Error(`${selector.id} is linked from a local path; nothing to check`);
	const utils = await loadOmpModule<UtilsModule>("pi-utils", "getPluginsNodeModules");
	const installed = await folderManifest(path.join(utils.getPluginsNodeModules(), selector.id));
	if (selector.channel === "npm") {
		// npm: upgrade installs `dist-tags.latest`; the full packument carries that version's package.json.
		const packument = await npmPackument(selector.id, "application/json");
		const latest = latestOf(packument);
		const versions =
			typeof packument === "object" && packument !== null && "versions" in packument ? packument.versions : null;
		const pkg =
			latest && typeof versions === "object" && versions !== null
				? (versions as Record<string, unknown>)[latest]
				: null;
		return [installed, { ...manifestOf(pkg), version: latest }];
	}
	// git: upgrade re-resolves the recorded repository and ref.
	const gitUrl = await loadOmpModule<GitUrlModule>("pi-coding-agent/extensibility/plugins/git-url", "parseGitUrl");
	const git = gitUrl.parseGitUrl(spec);
	if (!git?.repo) throw new Error(`${selector.id} has no git source to read (${spec})`);
	const source = { source: "url", url: git.repo, ...(git.ref ? { ref: git.ref } : {}) };
	return [installed, await sourceManifest({ name: selector.id, source }, {})];
}

// ─── MCP servers ────────────────────────────────────────────────────────────────────────────────────────────

/** The updater can inspect installed programs, never sign-in data. */
async function mcpInventory(): Promise<HelperMcpServer[]> {
	const { configs } = await loadMomoMcp(neutralCwd(), { enableProjectConfig: false });
	return Object.entries(configs)
		.map(
			([name, entry]): HelperMcpServer => ({
				name,
				type: entry.type,
				command: entry.type === "stdio" ? entry.command : null,
				args: entry.type === "stdio" ? (entry.args ?? []) : [],
				url: entry.type === "stdio" ? null : withoutCredentials(entry.url),
				enabled: true,
				origin: "user",
			}),
		)
		.sort((a, b) => a.name.localeCompare(b.name));
}

// ─── Methods ────────────────────────────────────────────────────────────────────────────────────────────────

async function inventory(params: unknown): Promise<HelperInventory> {
	const cwds = inventoryCwds(params);
	const probeCwds = cwds.length > 0 ? cwds : [neutralCwd()];
	const marketplaceModule = await loadOmpModule<MarketplaceModule>(
		"pi-coding-agent/extensibility/plugins/marketplace",
		"getInstalledPluginsRegistryPath",
	);
	const userRegistry = marketplaceModule.getInstalledPluginsRegistryPath();
	const userManager = await marketplaceManager(null);

	const marketplaces: HelperMarketplace[] = (await userManager.listMarketplaces()).map(entry => ({
		name: entry.name,
		source: withoutCredentials(entry.sourceUri),
		updatedAt: entry.updatedAt,
	}));

	const plugins: HelperPlugin[] = [];
	const pushMarketplacePlugins = (
		summaries: InstalledPluginSummary[],
		scope: "user" | "project",
		cwd: string | null,
	) => {
		for (const summary of summaries) {
			const entry = summary.entries[0];
			if (summary.scope !== scope || !entry) continue;
			plugins.push({
				channel: "marketplace",
				id: summary.id,
				scope,
				cwd,
				installed: entry.version || null,
				spec: null,
				enabled: entry.enabled !== false,
			});
		}
	};
	pushMarketplacePlugins(await userManager.listInstalledPlugins(), "user", null);
	const projectRegistries = new Map<string, string>();
	for (const cwd of cwds) {
		const registry = await projectRegistryPath(cwd);
		if (registry && registry !== userRegistry && !projectRegistries.has(registry))
			projectRegistries.set(registry, cwd);
	}
	for (const [registry, cwd] of projectRegistries) {
		pushMarketplacePlugins(await (await marketplaceManager(registry)).listInstalledPlugins(), "project", cwd);
	}

	// npm, git and linked installs live in the user's plugins dir only (`PluginManager` has no project scope).
	const [installed, specs] = await Promise.all([(await pluginManager(cwds[0] ?? null)).list(), recordedSpecs()]);
	for (const plugin of installed) {
		const spec = specs[plugin.name];
		plugins.push({
			channel: await channelOfSpec(spec),
			id: plugin.name,
			scope: "user",
			cwd: null,
			installed: plugin.version || null,
			spec: spec ?? null,
			enabled: plugin.enabled,
		});
	}

	// Counts are display only: a folder whose settings or skills fail to load leaves the others' counts.
	const discovered = new Map<string, "plugin" | "local">();
	for (const cwd of probeCwds) {
		let skills: Awaited<ReturnType<typeof discoverSkills>>;
		try {
			skills = await discoverSkills(cwd);
		} catch {
			continue;
		}
		for (const skill of skills) {
			const origin = classifySkillOrigin(skill._source?.provider ?? "", skill._source?.pluginName);
			if (origin !== "registry") discovered.set(skill.filePath, origin);
		}
	}
	const origins = [...discovered.values()];

	return {
		marketplaces,
		plugins,
		// Provider installations are read-only. Updates go through the native Skills Hub.
		registrySkills: [],
		pluginSkills: origins.filter(origin => origin === "plugin").length,
		localSkills: origins.filter(origin => origin === "local").length,
		mcpServers: await mcpInventory(),
	};
}

async function marketplaceRefresh(params: unknown): Promise<MarketplaceRefreshResult> {
	const name = stringParam(record(params), "name");
	const entry = await (await marketplaceManager(null)).updateMarketplace(name);
	return { updatedAt: entry.updatedAt };
}

async function pluginCheck(params: unknown): Promise<PluginCheckResult> {
	const selector = pluginSelector(params);
	if (selector.channel === "marketplace") {
		const manager = await managerFor(selector);
		const installed = (await installedMarketplacePlugin(manager, selector.id, selector.scope)).version || null;
		const outdated = (await manager.checkForUpdates()).find(
			update => update.pluginId === selector.id && update.scope === selector.scope,
		);
		// The core reads an install at stock's `0.0.0` stand-in with no newer catalog version as unversioned.
		return { installed, latest: outdated ? outdated.to : installed, pinned: false };
	}
	const { installed, spec } = await recordedPlugin(selector.id, selector.cwd);
	// A plugin with no `plugins/package.json` record is a linked one (stock keeps it in the lock config only).
	if (spec === null || isLinkedSpec(spec))
		throw new Error(`${selector.id} is linked from a local path; nothing to check`);
	const pinned = await pinnedPlugin(selector.channel, spec, installed);
	// git: stock decides inside `upgrade`, which re-resolves the recorded ref.
	const latest = selector.channel === "npm" ? await npmLatest(selector.id) : null;
	return { installed, latest, pinned };
}

async function pluginPreview(params: unknown): Promise<PluginPreviewResult> {
	const selector = pluginSelector(params);
	const [installed, candidate] =
		selector.channel === "marketplace" ? await marketplaceCandidate(selector) : await packageCandidate(selector);
	return { version: candidate.version, added: addedRestartEntries(installed.manifest, candidate.manifest) };
}

async function pluginUpgrade(params: unknown): Promise<PluginUpgradeResult> {
	const selector = pluginSelector(params);
	const [helpers, loader] = await Promise.all([
		loadOmpModule<HelpersModule>(
			"pi-coding-agent/discovery/helpers",
			"clearPluginRootsAndCaches",
			"resolveActiveProjectRegistryPath",
		),
		loadOmpModule<LoaderModule>(
			"pi-coding-agent/extensibility/plugins/loader",
			"getEnabledPlugins",
			"resolvePluginManifestEntries",
		),
	]);
	const projectRegistry =
		selector.scope === "project" && selector.cwd ? await projectRegistryPath(selector.cwd) : null;
	// A fresh read on each side of the mutation: stock caches the effective plugin list per folder.
	const snapshot = async (): Promise<ScopedPlugin[]> => {
		helpers.clearPluginRootsAndCaches(projectRegistry ? [projectRegistry] : undefined);
		return loader.getEnabledPlugins(selector.cwd ?? neutralCwd());
	};

	if (selector.channel === "marketplace") {
		const manager = await managerFor(selector);
		const before = await snapshot();
		const from = (await installedMarketplacePlugin(manager, selector.id, selector.scope)).version || null;
		const upgraded = await manager.upgradePlugin(selector.id, selector.scope);
		const after = await snapshot();
		const to = upgraded.version || null;
		return { from, to, changed: from !== to, activation: activationOf(before, after, loader) };
	}

	if (selector.scope !== "user") throw new Error("npm and git plugins are installed for the user only");
	const { installed, spec } = await recordedPlugin(selector.id, selector.cwd);
	if (spec === null || isLinkedSpec(spec))
		throw new Error(`${selector.id} is linked from a local path; nothing to upgrade`);
	if (await pinnedPlugin(selector.channel, spec, installed)) {
		throw new Error(`${selector.id} is pinned (${spec}); it is not upgraded`);
	}
	const before = await snapshot();
	const upgraded = await (await pluginManager(selector.cwd)).upgrade(selector.id);
	const after = await snapshot();
	return {
		from: upgraded.from ?? null,
		to: upgraded.plugin.version || null,
		changed: upgraded.changed,
		activation: activationOf(before, after, loader),
	};
}

function activationOf(before: ScopedPlugin[], after: ScopedPlugin[], loader: LoaderModule): PluginActivation {
	return classifyActivation(before, after, plugin =>
		pluginRequiresRestart(plugin, loader.resolvePluginManifestEntries),
	);
}

export const methods: Record<string, (params: unknown) => Promise<unknown>> = {
	"extensions.inventory": inventory,
	"extensions.marketplace.refresh": marketplaceRefresh,
	"extensions.plugin.check": pluginCheck,
	"extensions.plugin.preview": pluginPreview,
	"extensions.plugin.upgrade": pluginUpgrade,
};
