/**
 * Language-aware lookups for backend-provided settings schema text. English
 * comes from the schema itself (but for `EN_SETTINGS`); the ko overlay falls back to it per entry.
 */

import type { Lang } from "../../lib/i18n";
import { KO_GROUP_TITLES, KO_SETTINGS } from "./schema-ko";
import { KO_SCHEMA_OPTION_TEXT } from "./schema-option-ko";

type SettingText = { label: string; description?: string };

/**
 * English words for the Advanced rows stock ships without `ui` text (the row would show only its raw path); every
 * other setting's English is the schema's own.
 */
const EN_SETTINGS: Record<string, SettingText> = {
	"auth.broker.extensions": {
		label: "Run extensions in the auth broker",
		description:
			"Allow the auth broker to load and run installed extensions when serving, signing in or listing accounts.",
	},
	"auth.encrypt": {
		label: "Encrypt credentials",
		description:
			"Seal new credentials on this computer under a master key kept in the OS keychain. Unset keeps the store's current mode. Usually set with the OMP_AUTH_ENCRYPT environment variable",
	},
	"auth.gateway.extensions": {
		label: "Run extensions in the auth gateway",
		description: "Allow the auth gateway to load and run installed extensions when it serves requests.",
	},
	modelPreset: {
		label: "Startup model preset",
		description: "Name of the saved model preset to use for new sessions",
	},
	"plugins.doctor.loadExtensions": {
		label: "Load extensions during plugin checks",
		description: "Allow plugin diagnostics to load and initialize extensions from enabled plugins.",
	},
	"providers.antigravity-cli.conversationSweep": {
		label: "Clean up old Antigravity CLI conversations",
		description:
			"Check daily and delete Antigravity CLI conversations that have been inactive for 14 days. Resuming a session replays its history.",
	},
	"spotlight.experiment.find": {
		label: "Rank find results with Spotlight",
		description: "Use Spotlight to rank files returned by find when the Spotlight experiment is on.",
	},
	"task.agentSpotlightOverrides": {
		label: "Spotlight by agent",
		description: "Set individual agents to use or skip Spotlight when they start or resume.",
	},
	"toolInterceptor.rules": {
		label: "Tool interceptor rules",
		description: "The patterns and judge questions the tool interceptor checks before a tool call asks for approval",
	},
	"tools.textToolCallModels": {
		label: "Text tool calls by model (dangerous)",
		description:
			"Override the text tool call setting for each provider/model. A file, web page or image can trick a model into writing a call that runs as a tool.",
	},
};

const SETTINGS: Record<Lang, Record<string, SettingText>> = { en: EN_SETTINGS, ko: KO_SETTINGS };
const GROUP_TITLES: Record<Lang, Record<string, string>> = {
	en: { Notifications: "Questions and idle recap" },
	ko: KO_GROUP_TITLES,
};
const OPTION_TEXT: Record<Lang, Readonly<Record<string, string>>> = { en: {}, ko: KO_SCHEMA_OPTION_TEXT };

// Stock TAB_GROUPS headings already use display labels; ungrouped entries use
// their stock tab id instead. These renderer labels cover that boundary.
const TAB_TITLES: Record<string, Record<Lang, string>> = {
	tasks: { en: "Tasks", ko: "작업" },
	memory: { en: "Memory", ko: "메모리" },
	context: { en: "Context", ko: "컨텍스트" },
	model: { en: "Models", ko: "모델" },
	files: { en: "Files", ko: "파일" },
	shell: { en: "Shell", ko: "셸" },
	tools: { en: "Tools", ko: "도구" },
	providers: { en: "Providers", ko: "프로바이더" },
	interaction: { en: "Interaction", ko: "상호작용" },
	appearance: { en: "Appearance", ko: "화면" },
};

/** Translated label/description for a setting path, if the language has one. */
export function schemaSettingText(lang: Lang, path: string): SettingText | undefined {
	return SETTINGS[lang][path];
}

export function schemaGroupTitle(lang: Lang, group: string): string {
	const display = TAB_TITLES[group]?.[lang] ?? GROUP_TITLES[lang][group];
	if (display) return display;
	return group
		.replace(/([a-z])([A-Z])/g, "$1 $2")
		.replace(/[_.-]+/g, " ")
		.replace(/\b[a-z]/g, letter => letter.toUpperCase());
}

/** Translated enum option label/description, keyed by its English text. */
export function schemaOptionText(lang: Lang, text: string): string {
	return OPTION_TEXT[lang][text] ?? text;
}

// Stock MODEL_ROLES (pi-coding-agent config/model-roles.ts) names its built-in
// roles in English only; keyed by that name, so a name it does not know stays as stock wrote it. Stock's name for a
// role can differ by version (Architect or Plan, Commit or Commit messages): each gets the one Korean name, so
// Settings and the model setup dialog never call a role two things.
export const KO_ROLE_NAMES: Readonly<Record<string, string>> = {
	Default: "기본",
	Fast: "빠른 모델",
	Thinking: "사고 모델",
	Vision: "비전",
	Architect: "계획",
	Commit: "커밋 메시지",
	"Commit messages": "커밋 메시지",
	Plan: "계획",
	Tiny: "초소형",
	Memory: "메모리",
	Subtask: "하위 작업",
	Advisor: "어드바이저",
	"Job widgets": "작업 위젯",
	"Image generation": "이미지 생성",
	"Web search": "웹 검색",
	Speech: "음성 합성",
	Dictation: "받아쓰기",
	Judge: "판정",
	Review: "리뷰",
};
// Stock calls the same two roles Architect/Plan and Commit/Commit messages across versions: English folds them too.
const EN_ROLE_NAMES: Readonly<Record<string, string>> = { Architect: "Plan", Commit: "Commit messages" };
const ROLE_NAMES: Record<Lang, Readonly<Record<string, string>>> = { en: EN_ROLE_NAMES, ko: KO_ROLE_NAMES };

/** Display name of a model role: stock's English name, translated for a built-in role. */
export function modelRoleName(lang: Lang, name: string): string {
	return ROLE_NAMES[lang][name] ?? name;
}

/** Every translated label/description for a setting path, for language-agnostic search. */
export function schemaSearchTexts(path: string): string[] {
	const entry = KO_SETTINGS[path];
	return entry ? [entry.label, entry.description ?? ""] : [];
}
