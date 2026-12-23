/**
 * Skills, hooks, context files and prompt templates for the GUI's extension
 * pages. Ported from the omp-gui fork's rpc-domains / rpc-skills / rpc-actions.
 */

import type { ContextFile } from "@oh-my-pi/pi-coding-agent/capability/context-file";
import type { Hook } from "@oh-my-pi/pi-coding-agent/capability/hook";
import type { Skill } from "@oh-my-pi/pi-coding-agent/capability/skill";
import type { AgentSession } from "@oh-my-pi/pi-coding-agent/session/agent-session";
import { guard } from "../health";
import { refreshPrompt } from "../refresh-prompt";
import type { BridgeMethods } from "../types";
import {
	contextFileRows,
	type DiscoveredSkill,
	hookRows,
	type SkillInfo,
	skillRow,
	takesInlineArguments,
} from "./discovery-core";
import { paramsOf, readSetting, requireString, setExtensionDisabled } from "./shared";

const MAX_SKILL_DETAIL_BYTES = 256_000;

/**
 * Every discoverable skill with its live enable state. The session's loaded
 * set already passed every disable channel; stock's disabled-inclusive
 * inventory keeps disabled skills visible without changing provider policy.
 */
async function listSkills(session: AgentSession): Promise<SkillInfo[]> {
	const { loadCapability } = await import("../omp/pi-coding-agent/capability");
	const enabledNames = new Set(session.skills.map(skill => skill.name));
	const disabledExtensions = (await readSetting<string[]>(session, "disabledExtensions")) ?? [];
	const discovered = await loadCapability<Skill>("skills", {
		cwd: session.sessionManager.getCwd(),
		agentDir: session.settings.getAgentDir(),
		extensionRoots: session.effectiveExtensionRoots,
		includeDisabled: true,
		disabledExtensions,
	});
	return discovered.items.map(skill => skillRow(skill as unknown as DiscoveredSkill, enabledNames.has(skill.name)));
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
			await refreshPrompt(session);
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
