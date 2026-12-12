/**
 * Canonical Settings ownership. Navigation, schema editors and search share
 * this catalog so each setting has exactly one editing destination.
 */

import { GUI_DISPLAY_BOOL_FIELDS, GUI_DISPLAY_BOOL_PATHS } from "../../lib/display-preferences";
import { PLATFORM } from "../../lib/keymap";
import { chromePlatform } from "../../lib/window-chrome";
import { webRuntime } from "../../web/runtime";

export const SETTINGS_SECTION_IDS = [
	"general",
	"appearance",
	"keyboard",
	"accounts",
	"orchestration",
	"agent",
	"memory",
	"tools",
	"permissions",
	"workspace",
	"schedules",
	"bots",
	"devicePermissions",
	"connections",
	"updates",
	"advanced",
] as const;
export type SettingsSectionId = (typeof SETTINGS_SECTION_IDS)[number];

export interface SettingsNavGroup {
	id: "app" | "agent" | "system";
	items: readonly SettingsSectionId[];
}

/** Left sub-nav: flat, always fully visible, grouped by who the setting is for. */
export const SETTINGS_NAV: readonly SettingsNavGroup[] = [
	{ id: "app", items: ["general", "appearance", "keyboard"] },
	{
		id: "agent",
		items: ["accounts", "orchestration", "agent", "memory", "tools", "permissions", "workspace", "schedules", "bots"],
	},
	{ id: "system", items: ["devicePermissions", "connections", "updates", "advanced"] },
];

/**
 * Whose settings a section shows while the focused tab runs on a paired host:
 * `app` = this device's own preferences, `host` = the host's agent (its omp,
 * files and credentials), `mixed` = both, each part marked in the section.
 */
export const SECTION_SCOPE: Record<SettingsSectionId, "app" | "host" | "mixed"> = {
	general: "app",
	appearance: "app",
	keyboard: "app",
	accounts: "host",
	orchestration: "host",
	permissions: "host",
	agent: "host",
	tools: "host",
	workspace: "host",
	// A paired host runs its own schedules, in its folders, while its Momo is open.
	schedules: "host",
	// Bots live on this computer (their folders are here), whichever tab is focused.
	bots: "app",
	// Memory runs on this computer for every omp Momo starts here: a paired host's tab never moves it.
	memory: "app",
	devicePermissions: "host",
	connections: "mixed",
	updates: "mixed",
	advanced: "host",
};

export const EXTENSIONS_TABS = ["skills", "mcp", "hooks", "contextFiles", "commands"] as const;
export type ExtensionsTab = (typeof EXTENSIONS_TABS)[number];
export const PLUGINS_TABS = ["plugins", "marketplaces", "templates"] as const;
export type PluginsTab = (typeof PLUGINS_TABS)[number];

export interface SettingsTarget {
	section: SettingsSectionId;
	/** Section-local sub-view (a tab, an Advanced category, a sub-section anchor). */
	sub?: string;
}

const LEGACY_ORCHESTRATION_SUBS = new Set(["roles", "fallback", "setup", "compare"]);

/** Canonical deep links use section ids with an optional editor/group anchor (plus legacy `models:*` aliases). */
export function resolveSettingsTarget(target: string | null | undefined): SettingsTarget {
	const [head = "", ...rest] = (target ?? "").split(":");
	const sub = rest.length > 0 ? rest.join(":") : undefined;
	if ((SETTINGS_SECTION_IDS as readonly string[]).includes(head)) return { section: head as SettingsSectionId, sub };
	if (head === "models") {
		if (sub && LEGACY_ORCHESTRATION_SUBS.has(sub)) return { section: "orchestration", sub };
		return { section: "accounts", sub };
	}
	return { section: "general" };
}

/** Curated agent-schema rows and the section that shows them (human copy: `settings.field.<path>`). */
export const CURATED_SCHEMA_ROWS: Readonly<Record<string, SettingsSectionId>> = {
	steeringMode: "agent",
	followUpMode: "agent",
	interruptMode: "agent",
	"compaction.enabled": "agent",
	"tui.renderMermaid": "agent",
	defaultThinkingLevel: "orchestration",
	"retry.maxRetries": "agent",
	"tools.approvalMode": "permissions",
	"tools.approval": "permissions",
	"secrets.enabled": "permissions",
	"goal.enabled": "agent",
	"ttsr.enabled": "agent",
	"advisor.enabled": "agent",
	"stt.enabled": "agent",
	"stt.submitTrigger": "agent",
};

/** Structured settings are edited only by their dedicated editor. */
export const CUSTOM_SCHEMA_EDITORS: Readonly<
	Record<string, { section: SettingsSectionId; sub: string; rowId: string }>
> = {
	modelRoles: { section: "orchestration", sub: "roles", rowId: "settings-orchestration-roles" },
	"task.agentAccountPools": { section: "accounts", sub: "account-pools", rowId: "settings-models-account-pools" },
	"compaction.modelThresholds": { section: "agent", sub: "context", rowId: "settings-models-compaction-limits" },
	"retry.fallbackChains": { section: "orchestration", sub: "fallback", rowId: "settings-orchestration-fallback" },
	"retry.fallbackOn": { section: "orchestration", sub: "fallback", rowId: "settings-orchestration-fallback" },
	"retry.modelFallback": { section: "orchestration", sub: "fallback", rowId: "settings-orchestration-fallback" },
	disabledExtensions: { section: "tools", sub: "other-extensions", rowId: "settings-tools-other-extensions" },
};

/** Unknown future stock keys deliberately remain reachable in Other settings. */
export function schemaSettingsOwner(entry: { path: string; tab?: string; group?: string }): SettingsSectionId {
	const path = entry.path;
	const custom = CUSTOM_SCHEMA_EDITORS[path];
	if (custom) return custom.section;
	const curated = CURATED_SCHEMA_ROWS[path];
	if (curated) return curated;
	if (/^(codexResets|claudeResets|providers)\./.test(path)) return "accounts";
	if (path === "modelRoleStorage") return "orchestration";
	if (/^(tools\.approval|secrets\.|security\.)/.test(path)) return "permissions";
	if (/^(workspace|git|worktree)\./.test(path)) return "workspace";
	if (/^(update|power)\./.test(path)) return "updates";
	if (/^(retry|advisor|plan|goal|ttsr|compaction|prewalk|vision|prompt|task)\./.test(path)) return "agent";
	if (path === "disabledExtensions") return "tools";
	if (entry.tab === "interaction") {
		if (entry.group === "Approvals") return "permissions";
		if (entry.group === "Startup & Updates" || entry.group === "Power") return "updates";
		if (entry.group === "Git") return "workspace";
		if (entry.group === "Skills") return "tools";
	}
	if (
		entry.tab === "model" &&
		["Prompt", "Retry & Fallback", "Advisor", "Prewalk", "Vision"].includes(entry.group ?? "")
	)
		return "agent";
	if (entry.tab === "tasks" && entry.group === "Commands & Skills") return "tools";
	switch (entry.tab) {
		case "model":
			return "orchestration";
		case "providers":
			return "accounts";
		case "appearance":
			return "agent";
		case "interaction":
		case "context":
		case "tasks":
			return "agent";
		case "files":
		case "shell":
		case "tools":
			return "tools";
		default:
			return "advanced";
	}
}

export type AgentSettingsGroup = "messages" | "modes" | "context" | "io";
/** Agent's four groups are shared by composition and search breadcrumbs. */
export function agentSettingsGroup(entry: { path: string; tab?: string; group?: string }): AgentSettingsGroup {
	if (/^(advisor|plan|goal|ttsr|task)\./.test(entry.path) || entry.tab === "tasks") return "modes";
	if (entry.path.startsWith("compaction.") || entry.tab === "context") return "context";
	if (entry.tab === "interaction" || entry.tab === "appearance") return "io";
	return "messages";
}

/** The pet belongs to desktop windows, including a desktop viewing a paired host. */
export function showDesktopPetSetting() {
	return chromePlatform() !== "web" && webRuntime() === null;
}

export interface GuiSearchItem {
	/** Row id suffix: the row renders as `setting-gui-<id>`. */
	id: string;
	section: SettingsSectionId;
	sub?: string;
	rowId?: string;
	labelKey: string;
	/** Extra match terms (wire names, other-language synonyms). */
	aliases: string;
	visible?: () => boolean;
}

type GuiSearchTuple = readonly [
	id: string,
	section: SettingsSectionId,
	labelKey: string,
	aliases: string,
	sub?: string,
	rowId?: string,
	visible?: () => boolean,
];

const GUI_SEARCH_ROWS: readonly GuiSearchTuple[] = [
	["language", "general", "settings.gui.language", "language lang 언어"],
	[
		"replyLanguage",
		"general",
		"settings.gui.replyLanguage",
		"reply language conversation answer agent 대화 언어 답변",
	],
	[
		"autoPreviewDevServer",
		"agent",
		"settings.gui.autoPreviewDevServer",
		"dev server preview open automatically localhost vite next npm run dev smart automation 개발 서버 미리보기 자동 열기 스마트 자동화",
	],
	[
		"idleStop",
		"agent",
		"settings.gui.idleStop",
		"stop idle agents after quiet hidden session sleep hibernate memory minutes never smart automation 유휴 에이전트 멈춤 숨긴 세션 메모리 분 안 함 스마트 자동화",
	],
	[
		"previewMemorySaver",
		"agent",
		"settings.gui.previewMemorySaver",
		"preview memory saver free hidden pages browser hours reload smart automation 미리보기 메모리 절약 숨긴 페이지 시간 다시 불러오기 스마트 자동화",
	],
	[
		"autoOpenChanges",
		"agent",
		"settings.gui.autoOpenChanges",
		"changes diff open automatically edits turn end side panel smart automation 변경 사항 자동 열기 편집 패널 스마트 자동화",
	],
	[
		"judgeAssist",
		"agent",
		"settings.gui.judgeAssist",
		"judge model jev decision small question notification needs you title fits preview error blank smart automation 판정 모델 판단 모델 작은 판단 질문 알림 제목 미리보기 오류 빈 페이지 스마트 자동화",
	],
	[
		"dictationMicrophone",
		"agent",
		"settings.dictation.microphone",
		"microphone mic input device dictation voice test level 마이크 입력 장치 받아쓰기 음성 테스트",
	],
	[
		"dictationTerms",
		"agent",
		"settings.dictation.terms",
		"dictation terms glossary vocabulary dictionary spelling names 받아쓰기 용어 사전 어휘 표기 이름",
	],
	[
		"dictationCleanup",
		"agent",
		"settings.dictation.cleanup",
		"dictation cleanup tidy punctuation small model tiny smol 받아쓰기 다듬기 문장부호 작은 모델",
	],
	[
		"nextPromptSuggestions",
		"agent",
		"settings.gui.nextPromptSuggestions",
		"next prompt suggestion suggest predict placeholder chips autocomplete smol small model 다음 메시지 제안 추천 칩 자동 완성 작은 모델",
	],
	[
		"nextPromptInline",
		"agent",
		"settings.gui.nextPromptInline",
		"inline completion ghost text complete as i type autocomplete 이어서 완성 입력 자동 완성 회색",
	],
	[
		"pstack",
		"agent",
		"settings.gui.pstack",
		"pstack engineering mode playbooks principles skills rules poteto 엔지니어링 모드 플레이북 원칙 스킬 규칙",
	],
	[
		"ecc",
		"agent",
		"settings.gui.ecc",
		"ecc everything claude code language framework skills go rust python java kotlin swift react 언어 프레임워크 스킬",
	],
	[
		"defaultBrowser",
		"agent",
		"settings.gui.defaultBrowser",
		"default browser ego ego-browser chrome built-in builtin web browse browsing agent 기본 브라우저 브라우저 크롬 웹 에이전트 자동 내장",
	],
	[
		"computerUse",
		"agent",
		"settings.gui.computerUse",
		"computer use engine agent-desktop desktop accessibility screen control mouse keyboard built-in builtin 컴퓨터 컴퓨터 조작 데스크톱 접근성 화면 조작 엔진 내장",
	],
	[
		"autoTitle",
		"agent",
		"settings.gui.autoTitle",
		"auto title session name rename generate automatic first message small model 제목 이름 자동 생성 세션 첫 메시지 작은 모델",
	],
	[
		"autoTitleEvolve",
		"agent",
		"settings.gui.autoTitleEvolve",
		"title evolve update refresh keep current as work changes 제목 갱신 업데이트 작업 변경 최신",
	],
	[
		"profileName",
		"general",
		"settings.gui.profileName",
		"profile name nickname title address call me 프로필 이름 호칭 별명",
	],
	[
		"profileExperience",
		"general",
		"settings.gui.profileExperience",
		"profile experience level beginner expert vibe coder junior 프로필 경험 입문자 전문가",
	],
	["notifications", "general", "settings.gui.notifications", "notifications 알림"],
	["panelDefault", "general", "settings.gui.panelDefault", "panelTab side panel 사이드 패널"],
	[
		"notificationSound",
		"general",
		"settings.gui.notificationSound",
		"notification sound chime tone bell volume test 알림 소리 알림음 종류 볼륨",
	],
	["linkPreview", "general", "settings.gui.linkPreview", "link preview browser open links 링크 미리보기 브라우저"],
	[
		"previewHomePage",
		"general",
		"settings.gui.previewHome",
		"preview home page start page new tab url address browser 미리보기 홈 페이지 시작 페이지 새 탭 주소 브라우저",
	],
	[
		"previewSearch",
		"general",
		"settings.gui.previewSearch",
		"preview search engine google duckduckgo bing custom address bar omnibox 미리보기 검색 엔진 구글 덕덕고 빙 직접 지정 주소창",
	],
	[
		"panelSide",
		"general",
		"settings.gui.panelSide",
		"side panel left right flip position 사이드 패널 왼쪽 오른쪽 위치",
	],
	...(PLATFORM === "windows"
		? [
				[
					"closeToTray",
					"general",
					"settings.gui.closeToTray",
					"close window tray hide quit 창 닫기 트레이 숨기기 종료",
				] as const,
			]
		: []),
	[
		"keepAwakeWorking",
		"general",
		"settings.gui.keepAwakeWorking",
		"keep awake sleep power prevent 잠자기 절전 깨어 있기",
	],
	[
		"resumeInterrupted",
		"general",
		"settings.gui.resumeInterrupted",
		"continue resume interrupted relaunch restart crash update quit work 이어서 재개 중단 다시 열 때 업데이트 비정상 종료",
	],
	[
		"githubAccount",
		"general",
		"githubAuth.settings.title",
		"github gh login sign in sign out account switch git identity user.name user.email 깃허브 로그인 계정",
		undefined,
		"setting-github-account",
	],
	[
		"machineSetup",
		"updates",
		"machineSetup.settings.title",
		"this computer setup install doctor bun git node gh omp tools 이 컴퓨터 설치 점검 도구",
		undefined,
		"setting-machine-setup",
	],
	[
		"appAutoUpdate",
		"updates",
		"updates.appAuto",
		"momo app update upgrade install restart automatically auto 자동 업데이트 설치 재시작 앱",
	],
	[
		"autoCleanup",
		"updates",
		"autoCleanup.title",
		"automatic cleanup auto clean up workspaces worktrees delete merged unchanged inactive run rules now keep ignored files per project 자동 정리 워크스페이스 워크트리 삭제 병합 변경 없음 지금 규칙 실행",
		undefined,
		"setting-auto-cleanup",
	],
	[
		"toolsAutoUpdate",
		"updates",
		"toolsUpdate.auto",
		"omp cli tools extensions plugins marketplaces skills builtin packs pstack ecc ponytail interfaces matt mcp servers update upgrade automatically auto version npm claude code codex gemini cursor agent copilot gh node 도구 확장 플러그인 마켓플레이스 스킬 기본 내장 팩 포니테일 서버 자동 업데이트 업그레이드 버전 최신",
	],
	["theme", "appearance", "settings.gui.theme", "theme dark light 테마 다크 라이트"],
	["followAgentTheme", "appearance", "settings.gui.followAgentTheme", "theme override terminal 테마"],
	["fontSize", "appearance", "settings.gui.fontSize", "fontSize font size 글꼴"],
	["compactDensity", "appearance", "settings.gui.compactDensity", "compactDensity compact density 간격 밀도"],
	["colorBlindMode", "appearance", "settings.gui.colorBlindMode", "colorBlindMode color blind 색각 색맹"],
	[
		"terminalFontScale",
		"appearance",
		"settings.terminal.fontScale",
		"terminal text size font zoom 터미널 글자 크기 글꼴 확대",
	],
	[
		"terminalColors",
		"appearance",
		"settings.terminal.colors",
		"terminal colors palette theme import ghostty kitty warp yaml ansi 터미널 색 색상 테마 가져오기 팔레트",
	],
	[
		"terminalGpu",
		"appearance",
		"settings.terminal.gpu",
		"terminal gpu webgl renderer hardware acceleration 터미널 GPU 그래픽 가속 렌더러",
	],
	[
		"reduceVisualEffects",
		"appearance",
		"settings.gui.reduceVisualEffects",
		"reduceVisualEffects blur transparency glass mica 투명 블러 흐림 효과",
	],
	[
		"desktopPet",
		"appearance",
		"settings.gui.desktopPet",
		"desktopPet pet sprite mascot companion 펫 캐릭터 스프라이트",
		undefined,
		undefined,
		showDesktopPetSetting,
	],
	[
		"transcriptDetail",
		"appearance",
		"settings.gui.transcriptDetail",
		"transcriptDetail tools detail transcript 대화 도구",
	],
	[
		"thinkingDisplay",
		"appearance",
		"settings.gui.thinkingDisplay",
		"thinkingExpanded hideThinkingBlock reasoning thinking hide expand collapse 사고 추론 숨기기 펼치기 접기",
	],
	["lineNumbers", "appearance", "codeblock.lineNumbers", "codeLineNumbers code lines 코드 줄 번호"],
	...GUI_DISPLAY_BOOL_FIELDS.filter(id => id !== "hideThinkingBlock").map(
		id => [id, "appearance", `settings.display.${id}`, `${GUI_DISPLAY_BOOL_PATHS[id]} display 표시`] as const,
	),
	[
		"pasteMenuThreshold",
		"appearance",
		"settings.display.pasteMenuThreshold",
		"paste.largeMenuThreshold paste 붙여넣기",
	],
	[
		"mobileEnterSends",
		"appearance",
		"settings.display.mobileEnterSends",
		"mobileEnterSends enter newline touch keyboard phone 모바일 엔터 줄바꿈 키보드",
	],
	["proxy", "general", "settings.gui.proxy", "proxyUrl proxy network 프록시 네트워크"],
	[
		"launch",
		"workspace",
		"settings.launch.title",
		"launchProfiles launch systemPrompt profile sessionDir 실행 시작 인수",
	],
	[
		"agentWorktrees",
		"workspace",
		"settings.agentWorktrees",
		"worktree list clear orphaned omp wt 워크트리 정리",
		undefined,
		"setting-agent-worktrees",
	],
	[
		"roles",
		"orchestration",
		"orchestration.roles.title",
		"orchestration coordinator worker review design 디자인 fastHelper modelRoles advisor slow fast default plan task commit memory tiny vision image web speech dictation judge conversation agent work input output 오케스트레이션 조율 워커 리뷰 빠른 보조 모델 역할",
		"roles",
		"settings-orchestration-roles",
	],
	[
		"fallback",
		"orchestration",
		"orchestration.fallback.title",
		"fallback failover rate limit quota exhausted overloaded retry chain 폴백 페일오버 자동 전환 한도",
		"fallback",
		"settings-orchestration-fallback",
	],
	[
		"pools",
		"accounts",
		"accountPools.title",
		"task.agentAccountPools accounts pools 계정 풀",
		"account-pools",
		"settings-models-account-pools",
	],
	[
		"rotation",
		"accounts",
		"providers.rotation.label",
		"accountRotation quota drain even rotation 계정 순환 한도 소진",
		"rotation",
		"settings-models-rotation",
	],
	[
		"creditSpend",
		"accounts",
		"providers.creditSpend.label",
		"creditSpend credits extra usage overage auto top-up billing 크레딧 추가 사용량 자동충전 요금",
		"rotation",
		"setting-models-creditSpend",
	],
	[
		"reset-passes",
		"accounts",
		"resetPasses.use",
		"codex claude reset passes redeem 초기화권 리셋",
		"reset-passes",
		"settings-models-reset-passes",
	],
	[
		"setup",
		"orchestration",
		"modelSetup.title",
		"model setup assistant 자동 설정 도우미",
		"setup",
		"settings-models-setup",
	],
	[
		"agentControl",
		"tools",
		"settings.gui.agentControl",
		"momo control tools agent sessions open message result notify tabs orchestrate 조작 도구 세션 에이전트 알림 탭",
		"mcp",
	],
	[
		"ssh",
		"connections",
		"ssh.title",
		"ssh host hostname port key user project SSH 호스트 포트 키",
		"ssh",
		"settings-connections-ssh",
	],
	[
		"remote",
		"connections",
		"settings.connections.sharing",
		"remote tailscale tailnet share computer address block keep awake 원격 기기 테일스케일 공유 차단 잠자기",
		"remote",
		"settings-connections-remote",
	],
	[
		"mobileWeb",
		"connections",
		"settings.connections.mobileWeb",
		"mobile web phone tablet tailscale serve pairing qr code link devices https magicdns 모바일 웹 폰 휴대폰 태블릿 페어링 큐알 링크 기기",
		"mobile-web",
		"settings-connections-mobile-web",
	],
	[
		"hostAppearance",
		"connections",
		"remote.hosts.useHostAppearance",
		"host theme language remote device appearance 호스트 테마 언어 원격",
		"remote",
		"setting-remote-host-appearance",
	],
	[
		"accounts",
		"accounts",
		"accounts.section.title",
		"provider account login credentials OAuth API key claude code codex gemini omp 프로바이더 계정 로그인 인증",
		"accounts",
		"settings-accounts-list",
	],
	[
		"custom",
		"accounts",
		"settings.models.custom",
		"models.yml providers endpoint API baseUrl transport discovery price capabilities 직접 추가 엔드포인트 URL 가격",
		"custom",
		"settings-models-custom",
	],
	[
		"localEngines",
		"accounts",
		"settings.models.localEngines",
		"FreeToken colibri local inference engine detect loopback ollama 로컬 추론 엔진 자동 탐지 프리토큰 콜리브리",
		"custom",
		"setting-models-localEngines",
	],
	[
		"modelOverrides",
		"accounts",
		"modelOverrides.title",
		"modelOverrides context window max output tokens reasoning levels effort wire api replay 모델 재정의 컨텍스트 사고 수준",
		"custom",
		"settings-models-overrides",
	],
	...(
		[
			"systemPrompt",
			"appendSystemPrompt",
			"addDirs",
			"tools",
			"noRules",
			"noLsp",
			"profile",
			"sessionDir",
			"config",
		] as const
	).map(
		field =>
			[
				`launch-${field}`,
				"workspace",
				`settings.launch.${field}`,
				`launchProfiles.${field} launch ${field} 실행`,
				`launch-${field}`,
				`settings-workspace-launch-${field}`,
			] as const,
	),
];

/** Search metadata for renderer-owned settings; points at existing rows, never a second store. */
export const GUI_SEARCH_ITEMS: readonly GuiSearchItem[] = GUI_SEARCH_ROWS.map(
	([id, section, labelKey, aliases, sub, rowId, visible]) => ({
		...(visible ? { visible } : {}),
		id,
		section,
		labelKey,
		aliases,
		...(sub ? { sub } : {}),
		...(rowId ? { rowId } : {}),
	}),
);

/** Launch-profile text fields that commit on blur (switches/chips apply immediately). */
export type LaunchTextField = "systemPrompt" | "appendSystemPrompt" | "profile" | "sessionDir" | "config";
export const LAUNCH_TEXT_FIELDS: readonly LaunchTextField[] = [
	"systemPrompt",
	"appendSystemPrompt",
	"profile",
	"sessionDir",
	"config",
];
/** Prompt fields keep whitespace verbatim (the CLI takes the literal value); the rest trim. */
export const LAUNCH_VERBATIM_FIELDS: Partial<Record<LaunchTextField, true>> = {
	systemPrompt: true,
	appendSystemPrompt: true,
};
