/**
 * Skills, hooks, context files and prompt templates for the GUI's extension
 * pages. Ported from the omp-gui fork's rpc-domains / rpc-skills / rpc-actions.
 */

import type { ContextFile } from "@oh-my-pi/pi-coding-agent/capability/context-file";
import type { Hook } from "@oh-my-pi/pi-coding-agent/capability/hook";
import type { Skill } from "@oh-my-pi/pi-coding-agent/capability/skill";
import type { AgentSession } from "@oh-my-pi/pi-coding-agent/session/agent-session";
import { guard } from "../health";
import type { BridgeMethods } from "../types";
import {
	contextFileRows,
	type DiscoveredSkill,
	hookRows,
	type SkillInfo,
	skillRow,
	takesInlineArguments,
} from "./discovery-core";
import { optString, paramsOf, readSetting, requireString, setExtensionDisabled } from "./shared";

const MAX_SKILL_DETAIL_BYTES = 256_000;

/**
 * Every discoverable skill with its live enable state. The session's loaded
 * set already passed every disable channel; stock's disabled-inclusive
 * inventory keeps disabled skills visible without changing provider policy.
 */
async function listSkills(session: AgentSession): Promise<SkillInfo[]> {
	const [{ loadCapability }, { MANAGED_SKILLS_PROVIDER_ID }] = await Promise.all([
		import("../omp/pi-coding-agent/capability"),
		import("../omp/pi-coding-agent/autolearn/managed-skills"),
	]);
	const enabledNames = new Set(session.skills.map(skill => skill.name));
	const disabledExtensions = (await readSetting<string[]>(session, "disabledExtensions")) ?? [];
	const discovered = await loadCapability<Skill>("skills", {
		cwd: session.sessionManager.getCwd(),
		agentDir: session.settings.getAgentDir(),
		extensionRoots: session.effectiveExtensionRoots,
		includeDisabled: true,
		disabledExtensions,
	});
	return discovered.items.map(skill =>
		skillRow(skill as unknown as DiscoveredSkill, enabledNames.has(skill.name), MANAGED_SKILLS_PROVIDER_ID),
	);
}

async function findSkill(session: AgentSession, rawName: string): Promise<SkillInfo> {
	const name = rawName.trim();
	if (!name) throw new Error("Skill name cannot be empty.");
	const skill = (await listSkills(session)).find(candidate => candidate.name === name);
	if (!skill) throw new Error(`Skill "${name}" not found.`);
	return skill;
}

// One guard per action (capabilities.ts): a missing internal refuses only the methods that use it.
export const methods: BridgeMethods = {
	...guard("skills", {
		get_skills: async (_params, env) => ({ skills: await listSkills(env.session()) }),
	}),
	...guard("skillDetail", {
		/** Read a discovered skill by name, so the GUI can never name an arbitrary path. */
		get_skill_detail: async (params, env) => {
			const skill = await findSkill(env.session(), requireString(paramsOf(params), "name"));
			const file = Bun.file(skill.location);
			if (file.size > MAX_SKILL_DETAIL_BYTES) {
				throw new Error(`Skill "${skill.name}" is too large to preview (${file.size} bytes).`);
			}
			const { parseFrontmatter } = await import("../omp/pi-utils");
			const { body } = parseFrontmatter(await file.text(), { source: skill.location });
			return { ...skill, body: body.trim() };
		},
	}),
	...guard("skillToggle", {
		/** `skill:<name>` in `disabledExtensions`; `refreshSkills` re-reads it live. */
		set_skill_enabled: async (params, env) => {
			const p = paramsOf(params);
			const name = requireString(p, "name");
			if (!name.trim()) throw new Error("Skill name cannot be empty");
			if (typeof p.enabled !== "boolean") throw new Error("`enabled` must be a boolean");
			const enabled = p.enabled === true;
			const session = env.session();
			const state = await setExtensionDisabled(session, `skill:${name}`, enabled);
			await session.refreshSkills();
			return { name, ...state, enabled: session.skills.some(skill => skill.name === name) };
		},
	}),
	...guard("manageSkill", {
		/** Create/update/delete only omp-managed skills; authored and plugin skills stay read-only. */
		manage_skill: async (params, env) => {
			const p = paramsOf(params);
			const action = p.action;
			if (action !== "create" && action !== "update" && action !== "delete") {
				throw new Error(`Unknown manage_skill action: ${String(action)}`);
			}
			const session = env.session();
			const { sanitizeSkillName } = await import("../omp/pi-coding-agent/autolearn/managed-skills");
			const name = sanitizeSkillName(requireString(p, "name"));
			const description = optString(p, "description") ?? "";
			const body = optString(p, "body") ?? "";
			if (action === "create") {
				if ((await listSkills(session)).some(skill => skill.name === name)) {
					throw new Error(`Skill "${name}" already exists. Choose a different name.`);
				}
			} else {
				const existing = await findSkill(session, name);
				if (!existing.managed) {
					throw new Error(`Skill "${name}" is managed by ${existing.providerName} and is read-only here.`);
				}
			}
			// Stock's own tool, so the write joins the session's per-skill mutation chain (`autolearn/managed-skills`
			// is not in omp's bundle: a direct import is a copy with a chain of its own, racing the agent's writes).
			const { ManageSkillTool } = await import("../omp/pi-coding-agent/tools/manage-skill");
			const result = await new ManageSkillTool().execute("momo-skills", { action, name, description, body });
			if (result.isError) {
				throw new Error(result.content.map(part => (part.type === "text" ? part.text : "")).join(" "));
			}
			await session.refreshSkills();
			return { action, name };
		},
	}),
	...guard("hooks", {
		/** Enable state is the diff between a `disabledExtensions`-filtered and an unfiltered discovery. */
		get_hooks: async (_params, env) => {
			const session = env.session();
			const cwd = session.sessionManager.getCwd();
			const [{ loadCapability }, { hookCapability }] = await Promise.all([
				import("../omp/pi-coding-agent/capability"),
				import("../omp/pi-coding-agent/capability/hook"),
			]);
			const disabledExtensions = (await readSetting<string[]>(session, "disabledExtensions")) ?? [];
			const [enabledResult, allResult] = await Promise.all([
				loadCapability<Hook>(hookCapability.id, { cwd, disabledExtensions: [...disabledExtensions] }),
				loadCapability<Hook>(hookCapability.id, { cwd, includeDisabled: true }),
			]);
			const toExtensionId = hookCapability.toExtensionId;
			return {
				hooks: hookRows(
					allResult.items,
					enabledResult.items,
					toExtensionId && (hook => toExtensionId(hook as unknown as Hook)),
				),
			};
		},
	}),
	...guard("hookToggle", {
		/** Hooks bind at extension load and nothing rebinds them live: takes effect next session. */
		set_hook_enabled: async (params, env) => {
			const p = paramsOf(params);
			const id = requireString(p, "hookId");
			if (!id.startsWith("hook:")) {
				throw new Error(`Invalid hook id: ${id} (expected "hook:<type>:<tool>:<name>")`);
			}
			if (typeof p.enabled !== "boolean") throw new Error("`enabled` must be a boolean");
			const enabled = p.enabled === true;
			const state = await setExtensionDisabled(env.session(), id, enabled);
			return { id, ...state };
		},
	}),
	...guard("contextFiles", {
		/**
		 * Instruction files (AGENTS.md, CLAUDE.md, GEMINI.md, …) stock discovers for
		 * the session's folder, grouped by stock's disable id
		 * `context-file:<level>:<basename>`: one id covers every file of that name
		 * at that level, so one row lists them all. Shadowed files stay listed.
		 */
		get_context_files: async (_params, env) => {
			const session = env.session();
			const [{ loadCapability }, { contextFileCapability }] = await Promise.all([
				import("../omp/pi-coding-agent/capability"),
				import("../omp/pi-coding-agent/capability/context-file"),
			]);
			const disabled = new Set((await readSetting<string[]>(session, "disabledExtensions")) ?? []);
			const result = await loadCapability<ContextFile>(contextFileCapability.id, {
				cwd: session.sessionManager.getCwd(),
				agentDir: session.settings.getAgentDir(),
				extensionRoots: session.effectiveExtensionRoots,
				includeDisabled: true,
				disabledExtensions: [...disabled],
			});
			const toExtensionId = contextFileCapability.toExtensionId;
			const files = contextFileRows(
				result.all,
				disabled,
				toExtensionId && (file => toExtensionId(file as unknown as ContextFile)),
			);
			return { files };
		},
	}),
	...guard("contextFileToggle", {
		/**
		 * `context-file:<level>:<basename>` in `disabledExtensions` (stock's extension
		 * dashboard channel), then the base prompt is rebuilt from fresh discovery so
		 * the change applies from the next turn.
		 */
		set_context_file_enabled: async (params, env) => {
			const p = paramsOf(params);
			const id = requireString(p, "contextFileId");
			if (!/^context-file:(user|project):[^:/\\]+$/.test(id)) {
				throw new Error(`Invalid context file id: ${id} (expected "context-file:<user|project>:<name>")`);
			}
			if (typeof p.enabled !== "boolean") throw new Error("`enabled` must be a boolean");
			const session = env.session();
			const state = await setExtensionDisabled(session, id, p.enabled);
			const { reset: resetCapabilities } = await import("../omp/pi-coding-agent/capability");
			resetCapabilities();
			await session.refreshBaseSystemPrompt();
			return { id, ...state };
		},
	}),
	...guard("promptTemplates", {
		get_prompt_templates: async (_params, env) => {
			const { expandPromptTemplate } = await import("../omp/pi-coding-agent/config/prompt-templates");
			return {
				templates: env.session().promptTemplates.map(template => ({
					name: template.name,
					description: template.description,
					source: template.source,
					argumentHint: takesInlineArguments(template, expandPromptTemplate) ? "[arguments]" : undefined,
				})),
			};
		},
	}),
};
