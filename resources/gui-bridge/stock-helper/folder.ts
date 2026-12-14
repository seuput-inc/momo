/**
 * A folder's omp data read from disk, without a session: what the app's pages ask a tab on another backend (Claude
 * Code, Codex CLI, Antigravity, a direct API) when no omp tab of this computer runs in that tab's folder
 * (`src/main/local/agent-host.ts`). Each read is scoped to the asking tab's own folder (`cwd`): its settings with that
 * folder's project layer (`Settings.loadReadOnly`), the skills, hooks, instruction files and MCP servers stock would
 * discover there, and the security scans stored for its repository (`SecurityStore.openForCwd`). MCP changes go
 * through the adjacent mcp.ts. Rows are built as the live bridge builds them (`settings-core.ts`,
 * `extensions/discovery-core.ts`, `security-core.ts`).
 */
import { existsSync } from "node:fs";
import * as path from "node:path";
import type { SecurityScanBundle } from "@oh-my-pi/pi-coding-agent/security/contracts";
import {
	contextFileRows,
	type DiscoveredSkill,
	hookRows,
	type SkillInfo,
	skillRow,
} from "../extensions/discovery-core";
import { editFields, foreignUserChecks, mcpDisplayUrl, offReasonOf } from "../extensions/mcp-core";
import { withExternal } from "../extensions/mcp-external";
import { loadOmpModule } from "../omp-package";
import { projectFinding, projectScan } from "../security-core";
import {
	type SettingsLayers,
	type StockSettingHandle,
	type StockSettingsCatalog,
	settingsSchemaOf,
	settingValuesOf,
} from "../settings-core";
import {
	applyThinkingDefault,
	asThinkingDefaultSetting,
	configuredIn,
	GUI_THINKING_DEFAULTS,
} from "../thinking-default-core";
import type { HelperMethods } from "./dispatch";
import { liveStates, mcpAllowed, mcpAuthStates, mcpFiles, projectMcpEnabled } from "./mcp";

const MAX_SKILL_DETAIL_BYTES = 256_000;

interface SourceMeta {
	provider: string;
	providerName: string;
	path: string;
	level: "user" | "project" | "native";
	pluginName?: string;
}
export interface StockSettings extends SettingsLayers {
	extensionsSourceLevel(): "user" | "project";
	getAgentDir(): string;
	getGlobalSettings?(): unknown;
	getProjectSettings?(): unknown;
}
interface SettingsModule {
	Settings: { loadReadOnly(options: { cwd: string }): Promise<StockSettings> };
}
interface Handle<T> {
	get(settings: StockSettings): T;
}
interface ExtensionSettingsModule {
	cfgSkills: Handle<{ customDirectories?: string[] } & Record<string, unknown>>;
	cfgDisabledExtensions: Handle<readonly string[]>;
	cfgExtensions: Handle<unknown>;
}
interface StockSkill {
	name: string;
	filePath: string;
	_source?: SourceMeta;
}
interface SkillsModule {
	loadSkills(options: Record<string, unknown>): Promise<{ skills: StockSkill[] }>;
}
interface CapabilityResult<T> {
	items: Array<T & { _source: SourceMeta }>;
	all: Array<T & { _source: SourceMeta }>;
}
interface LoadOptions<T> {
	cwd: string;
	agentDir?: string;
	extensionRoots?: unknown;
	includeDisabled?: boolean;
	disabledExtensions?: string[];
	filter?: (item: T & { _source: SourceMeta }) => boolean;
}
export interface DiscoveryModule {
	isProviderEnabled(provider: string): boolean;
	initializeWithSettings(settings: StockSettings): () => void;
	loadCapability<T>(id: string, options: LoadOptions<T>): Promise<CapabilityResult<T>>;
	reset(): void;
}
interface Capability<T> {
	id: string;
	toExtensionId?(item: T): string | undefined;
}
interface RegistryModule {
	lookup(id: string): unknown;
}
interface McpServerItem {
	name: string;
	enabled?: boolean;
	command?: string;
	url?: string;
	transport?: string;
}
interface McpConfigModule {
	loadAllMCPConfigs(
		cwd: string,
		options: { enableProjectConfig: boolean; filterExa: boolean; extensionRoots: unknown },
	): Promise<{ configs: Record<string, Record<string, unknown> & { type?: string }> }>;
}
interface SecurityStore {
	readonly repositoryRoot: string;
	listScans(): Promise<Array<{ id: string }>>;
	getBundle(id: string): Promise<SecurityScanBundle | null>;
}
interface UtilsModule {
	getAgentDir(): string;
	MAIN_CONFIG_FILENAMES: readonly string[];
	parseFrontmatter(text: string, options: { source: string }): { body: string };
}

// ─── Parameters ─────────────────────────────────────────────────────────────────────────────────────────────

function cwdOf(params: unknown): string {
	const cwd = (params as { cwd?: unknown } | null)?.cwd;
	if (typeof cwd !== "string" || !path.isAbsolute(cwd)) throw new Error("`cwd` must be an absolute folder path");
	return cwd;
}

function stringOf(params: unknown, key: string): string {
	const value = (params as Record<string, unknown> | null)?.[key];
	if (typeof value !== "string" || !value.trim()) throw new Error(`\`${key}\` must be a non-empty string`);
	return value.trim();
}

// ─── Settings ───────────────────────────────────────────────────────────────────────────────────────────────

/**
 * Run `fn` with stock's read-only settings for `cwd` bound for capability loading (a session's own binding), on a
 * fresh discovery cache: this worker lives on, and a file changed since its last read must be read again.
 */
export async function withSettings<T>(cwd: string, fn: (settings: StockSettings) => Promise<T>): Promise<T> {
	const [settingsModule, discovery] = await Promise.all([
		loadOmpModule<SettingsModule>("pi-coding-agent/config/settings", "Settings"),
		loadOmpModule<DiscoveryModule>("pi-coding-agent/discovery", "initializeWithSettings", "loadCapability", "reset"),
	]);
	const settings = await settingsModule.Settings.loadReadOnly({ cwd });
	discovery.reset();
	const release = discovery.initializeWithSettings(settings);
	try {
		return await fn(settings);
	} finally {
		release();
	}
}

/** The folder's settings as an omp session there reads them: Momo's held defaults over a layer that sets none. */
async function folderSettings(cwd: string): Promise<StockSettings> {
	const [settingsModule, registry] = await Promise.all([
		loadOmpModule<SettingsModule>("pi-coding-agent/config/settings", "Settings"),
		loadOmpModule<RegistryModule>("pi-coding-agent/config/registry", "lookup"),
	]);
	const settings = await settingsModule.Settings.loadReadOnly({ cwd });
	for (const id of Object.keys(GUI_THINKING_DEFAULTS)) {
		const setting = asThinkingDefaultSetting(registry.lookup(id));
		if (!setting) continue;
		const persisted =
			configuredIn(settings.getGlobalSettings?.(), setting.segments) ||
			configuredIn(settings.getProjectSettings?.(), setting.segments);
		try {
			applyThinkingDefault(setting, settings, persisted);
		} catch {
			// A read-only instance that takes no runtime value shows stock's.
		}
	}
	return settings;
}

async function globalConfigPath(): Promise<string> {
	const utils = await loadOmpModule<UtilsModule>("pi-utils", "getAgentDir", "MAIN_CONFIG_FILENAMES");
	const files = utils.MAIN_CONFIG_FILENAMES.map(name => path.join(utils.getAgentDir(), name));
	return files.find(file => existsSync(file)) ?? (files[0] as string);
}

async function settingsSchema(params: unknown) {
	const cwd = cwdOf(params);
	const [settings, all, defs, pages, globalPath] = await Promise.all([
		folderSettings(cwd),
		loadOmpModule<Pick<StockSettingsCatalog, "orderedSettings">>(
			"pi-coding-agent/config/all-settings",
			"orderedSettings",
		),
		loadOmpModule<Pick<StockSettingsCatalog, "SETTING_TABS" | "TAB_GROUPS">>(
			"pi-coding-agent/config/settings-defs",
			"SETTING_TABS",
			"TAB_GROUPS",
		),
		loadOmpModule<Pick<StockSettingsCatalog, "SETTINGS_PAGES">>(
			"pi-coding-agent/ui/overlays/settings/pages",
			"SETTINGS_PAGES",
		),
		globalConfigPath(),
	]);
	const catalog: StockSettingsCatalog = {
		orderedSettings: all.orderedSettings,
		SETTING_TABS: defs.SETTING_TABS,
		TAB_GROUPS: defs.TAB_GROUPS,
		SETTINGS_PAGES: pages.SETTINGS_PAGES,
	};
	return settingsSchemaOf(catalog, settings, globalPath, {});
}

async function settingValues(params: unknown) {
	const cwd = cwdOf(params);
	const raw = (params as { paths?: unknown }).paths;
	const [settings, registry, all, globalPath] = await Promise.all([
		folderSettings(cwd),
		loadOmpModule<RegistryModule>("pi-coding-agent/config/registry", "lookup"),
		loadOmpModule<Pick<StockSettingsCatalog, "orderedSettings">>(
			"pi-coding-agent/config/all-settings",
			"orderedSettings",
		),
		globalConfigPath(),
	]);
	const ids = Array.isArray(raw)
		? raw.filter((id): id is string => typeof id === "string")
		: all.orderedSettings().map(setting => setting.id);
	return settingValuesOf(ids, id => registry.lookup(id) as StockSettingHandle | undefined, settings, globalPath);
}

// ─── Skills, hooks, instruction files, MCP servers ─────────────────────────────────────────────────────────

/** The extension roots a session in this folder discovers with (stock's own merge of the configured ones). */
function extensionRoots(settings: StockSettings, handles: ExtensionSettingsModule) {
	return {
		explicit: [],
		mode: "merge",
		configured: handles.cfgExtensions.get(settings),
		configuredLevel: settings.extensionsSourceLevel(),
	};
}

async function extensionHandles(): Promise<ExtensionSettingsModule> {
	return loadOmpModule<ExtensionSettingsModule>(
		"pi-coding-agent/extensibility/settings",
		"cfgSkills",
		"cfgDisabledExtensions",
		"cfgExtensions",
	);
}

/**
 * Skills a session in `cwd` would load, as `runSkillsCommand` (`cli/skill-list.ts`) lists them but on read-only
 * settings: that function opens the writable settings singleton (agent.db, migrations), and the first cwd would then
 * win for every later one.
 */
export async function discoverSkills(cwd: string): Promise<StockSkill[]> {
	const [skillsModule, handles] = await Promise.all([
		loadOmpModule<SkillsModule>("pi-coding-agent/extensibility/skills", "loadSkills"),
		extensionHandles(),
	]);
	return withSettings(cwd, settings => loadedSkills(cwd, settings, skillsModule, handles));
}

async function loadedSkills(
	cwd: string,
	settings: StockSettings,
	skillsModule: SkillsModule,
	handles: ExtensionSettingsModule,
): Promise<StockSkill[]> {
	const skillsSettings = handles.cfgSkills.get(settings);
	const customDirectories = skillsSettings.customDirectories?.map(dir =>
		path.isAbsolute(dir) ? dir : path.resolve(cwd, dir),
	);
	const { skills } = await skillsModule.loadSkills({
		...skillsSettings,
		...(customDirectories?.length ? { customDirectories } : {}),
		cwd,
		disabledExtensions: [...handles.cfgDisabledExtensions.get(settings)],
		extensionRoots: extensionRoots(settings, handles),
	});
	return skills;
}

/** Every skill stock discovers for `cwd`, disabled ones too, each enabled when a session there would load it. */
async function folderSkills(cwd: string): Promise<SkillInfo[]> {
	const [skillsModule, handles, discovery, managed] = await Promise.all([
		loadOmpModule<SkillsModule>("pi-coding-agent/extensibility/skills", "loadSkills"),
		extensionHandles(),
		loadOmpModule<DiscoveryModule>("pi-coding-agent/discovery", "loadCapability"),
		loadOmpModule<{ MANAGED_SKILLS_PROVIDER_ID: string }>(
			"pi-coding-agent/autolearn/managed-skills",
			"MANAGED_SKILLS_PROVIDER_ID",
		),
	]);
	return withSettings(cwd, async settings => {
		const [loaded, discovered] = await Promise.all([
			loadedSkills(cwd, settings, skillsModule, handles),
			discovery.loadCapability<DiscoveredSkill>("skills", {
				cwd,
				agentDir: settings.getAgentDir(),
				extensionRoots: extensionRoots(settings, handles),
				includeDisabled: true,
				disabledExtensions: [...handles.cfgDisabledExtensions.get(settings)],
			}),
		]);
		const enabled = new Set(loaded.map(skill => skill.name));
		return discovered.items.map(skill =>
			skillRow(skill, enabled.has(skill.name), managed.MANAGED_SKILLS_PROVIDER_ID),
		);
	});
}

async function skillDetail(params: unknown) {
	const name = stringOf(params, "name");
	const skill = (await folderSkills(cwdOf(params))).find(candidate => candidate.name === name);
	if (!skill) throw new Error(`Skill "${name}" not found.`);
	const file = Bun.file(skill.location);
	if (file.size > MAX_SKILL_DETAIL_BYTES) {
		throw new Error(`Skill "${skill.name}" is too large to preview (${file.size} bytes).`);
	}
	const utils = await loadOmpModule<UtilsModule>("pi-utils", "parseFrontmatter");
	const { body } = utils.parseFrontmatter(await file.text(), { source: skill.location });
	return { ...skill, body: body.trim() };
}

async function hooks(params: unknown) {
	const cwd = cwdOf(params);
	const [discovery, handles, { hookCapability }] = await Promise.all([
		loadOmpModule<DiscoveryModule>("pi-coding-agent/discovery", "loadCapability"),
		extensionHandles(),
		loadOmpModule<{ hookCapability: Capability<Parameters<typeof hookRows>[0][number]> }>(
			"pi-coding-agent/capability/hook",
			"hookCapability",
		),
	]);
	return withSettings(cwd, async settings => {
		const disabledExtensions = [...handles.cfgDisabledExtensions.get(settings)];
		const [enabled, all] = await Promise.all([
			discovery.loadCapability<Parameters<typeof hookRows>[0][number]>(hookCapability.id, {
				cwd,
				disabledExtensions,
			}),
			discovery.loadCapability<Parameters<typeof hookRows>[0][number]>(hookCapability.id, {
				cwd,
				includeDisabled: true,
			}),
		]);
		const toExtensionId = hookCapability.toExtensionId;
		return {
			hooks: hookRows(all.items, enabled.items, toExtensionId && (hook => toExtensionId(hook) ?? "")),
		};
	});
}

async function contextFiles(params: unknown) {
	const cwd = cwdOf(params);
	type File = Parameters<typeof contextFileRows>[0][number];
	const [discovery, handles, { contextFileCapability }] = await Promise.all([
		loadOmpModule<DiscoveryModule>("pi-coding-agent/discovery", "loadCapability"),
		extensionHandles(),
		loadOmpModule<{ contextFileCapability: Capability<File> }>(
			"pi-coding-agent/capability/context-file",
			"contextFileCapability",
		),
	]);
	return withSettings(cwd, async settings => {
		const disabled = [...handles.cfgDisabledExtensions.get(settings)];
		const result = await discovery.loadCapability<File>(contextFileCapability.id, {
			cwd,
			agentDir: settings.getAgentDir(),
			extensionRoots: extensionRoots(settings, handles),
			includeDisabled: true,
			disabledExtensions: disabled,
		});
		const toExtensionId = contextFileCapability.toExtensionId;
		return {
			files: contextFileRows(result.all, new Set(disabled), toExtensionId && (file => toExtensionId(file))),
		};
	});
}

/**
 * The MCP servers a session in `cwd` would load, user and project ones, enabled or not. No omp session runs them for
 * this tab, so each enabled one says what a live connection showed (`stock-helper/mcp.ts` `liveStates`: connected with
 * its tool count, else the error; a remote one needing no sign-in is tested now, a stdio one only by Test) instead of
 * `disconnected, 0 tools` for all (#186), and whether it needs a sign-in (`mcpAuthStates`: a stored credential, an
 * Authorization header, declared OAuth, or a 401 to an anonymous request), so the row offers its Sign in here too.
 */
async function mcpServers(params: unknown) {
	const cwd = cwdOf(params);
	const [discovery, mcpConfig, handles] = await Promise.all([
		loadOmpModule<DiscoveryModule>("pi-coding-agent/discovery", "loadCapability", "isProviderEnabled"),
		loadOmpModule<McpConfigModule>("pi-coding-agent/mcp/config", "loadAllMCPConfigs"),
		extensionHandles(),
	]);
	const { isUserSourceEnabled } = foreignUserChecks(discovery);
	const { servers, configs } = await withSettings(cwd, async settings => {
		const enableProjectConfig = await projectMcpEnabled(settings);
		const roots = extensionRoots(settings, handles);
		const [inventory, active, { user, project }] = await Promise.all([
			discovery.loadCapability<McpServerItem>("mcps", {
				cwd,
				agentDir: settings.getAgentDir(),
				includeDisabled: true,
				extensionRoots: roots,
			}),
			mcpConfig.loadAllMCPConfigs(cwd, { enableProjectConfig, filterExa: false, extensionRoots: roots }),
			mcpFiles(cwd),
		]);
		const seen = new Set<string>();
		const servers = [];
		for (const item of inventory.all) {
			if (seen.has(item.name)) continue;
			seen.add(item.name);
			const live = Object.hasOwn(active.configs, item.name) ? active.configs[item.name] : undefined;
			const blocked = live !== undefined && !mcpAllowed(params, item.name);
			const scope = Object.hasOwn(project.mcpServers ?? {}, item.name)
				? "project"
				: Object.hasOwn(user.mcpServers ?? {}, item.name)
					? "user"
					: undefined;
			const offReason = blocked
				? { kind: "botScope" }
				: offReasonOf({
						active: live !== undefined,
						denied: user.disabledServers?.includes(item.name) ?? false,
						sourceDisabled: item.enabled === false,
						forced: user.enabledServers?.includes(item.name) ?? false,
						ownConfig: scope !== undefined,
						source: item._source,
						providerEnabled: discovery.isProviderEnabled(item._source.provider),
						userSourceEnabled: isUserSourceEnabled(item._source.provider),
						projectConfigEnabled: enableProjectConfig,
					});
			const kind = live?.type ?? item.transport ?? (item.url ? "http" : "stdio");
			const transport = kind === "stdio" || kind === "http" || kind === "sse" ? kind : "unknown";
			servers.push({
				name: item.name,
				transport,
				status: "disconnected" as const,
				toolCount: 0,
				enabled: live !== undefined && !blocked,
				...(offReason ? { offReason } : {}),
				authed: false,
				...(scope
					? {
							scope,
							...(mcpAllowed(params, item.name)
								? editFields((scope === "project" ? project : user).mcpServers?.[item.name])
								: {}),
						}
					: {}),
				...(item.command ? { command: item.command } : {}),
				...(item.url ? { url: mcpDisplayUrl(item.url) } : {}),
			});
		}
		return { servers, configs: active.configs };
	});
	// Outside the settings binding: an anonymous request may take a moment and binds nothing.
	const enabled = new Map(Object.entries(configs).filter(([name]) => mcpAllowed(params, name)));
	const auth = await mcpAuthStates(enabled).catch(() => undefined);
	const connections = await liveStates(cwd, enabled, auth).catch(() => undefined);
	return {
		servers: (await withExternal(servers, name => mcpAllowed(params, name)))
			.map(server => {
				const state = server.enabled ? auth?.get(server.name) : undefined;
				const connection = server.enabled ? connections?.get(server.name) : undefined;
				return { ...server, ...state, ...connection };
			})
			.sort((a, b) => a.name.localeCompare(b.name)),
	};
}

/** A server or marketplace URL without the user and password it may carry. */
export function withoutCredentials(source: string): string {
	try {
		const url = new URL(source);
		if (!url.username && !url.password) return source;
		url.username = "";
		url.password = "";
		return url.href;
	} catch {
		return source;
	}
}

// ─── Security scans ─────────────────────────────────────────────────────────────────────────────────────────

async function openStore(cwd: string): Promise<SecurityStore> {
	const module = await loadOmpModule<{ SecurityStore: { openForCwd(cwd: string): Promise<SecurityStore> } }>(
		"pi-coding-agent/security/store",
		"SecurityStore",
	);
	return module.SecurityStore.openForCwd(cwd);
}

/** The scans stored for the folder's repository. No session runs a scan here, so none is under way. */
async function securityDashboard(params: unknown) {
	const cwd = cwdOf(params);
	const [store, settings, registry] = await Promise.all([
		openStore(cwd),
		folderSettings(cwd),
		loadOmpModule<RegistryModule>("pi-coding-agent/config/registry", "lookup"),
	]);
	const bundles = (await Promise.all((await store.listScans()).map(summary => store.getBundle(summary.id)))).filter(
		(bundle): bundle is SecurityScanBundle => bundle !== null,
	);
	const enabled = registry.lookup("security.enabled") as StockSettingHandle | undefined;
	return {
		enabled: enabled?.get(settings) === true,
		modelReady: false,
		repositoryRoot: store.repositoryRoot,
		scans: bundles.map(projectScan),
		operations: [],
		...(bundles[0]
			? { latest: { scan: projectScan(bundles[0]), findings: bundles[0].findings.map(projectFinding) } }
			: {}),
	};
}

async function securityScan(params: unknown) {
	const scanId = stringOf(params, "scanId");
	const bundle = await (await openStore(cwdOf(params))).getBundle(scanId);
	if (!bundle) throw new Error(`Unknown security scan: ${scanId}`);
	return { scan: projectScan(bundle), findings: bundle.findings.map(projectFinding) };
}

export const methods: HelperMethods = {
	"folder.settingsSchema": settingsSchema,
	"folder.settings": settingValues,
	"folder.skills": async params => ({ skills: await folderSkills(cwdOf(params)) }),
	"folder.skillDetail": skillDetail,
	"folder.hooks": hooks,
	"folder.contextFiles": contextFiles,
	"folder.mcpServers": mcpServers,
	"folder.securityDashboard": securityDashboard,
	"folder.securityScan": securityScan,
};
