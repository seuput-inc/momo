/**
 * Canonical Settings ownership. Navigation, schema editors and search share
 * this catalog so each setting has exactly one editing destination.
 */

import { GUI_DISPLAY_BOOL_FIELDS, GUI_DISPLAY_BOOL_PATHS } from "../../lib/display-preferences";
import { PLATFORM } from "../../lib/keymap";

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

export interface GuiSearchItem {
	/** Row id suffix: the row renders as `setting-gui-<id>`. */
	id: string;
	section: SettingsSectionId;
	sub?: string;
	rowId?: string;
	labelKey: string;
	/** Extra match terms (wire names, other-language synonyms). */
	aliases: string;
}

/** Search metadata for renderer-owned settings; points at existing rows, never a second store. */
export const GUI_SEARCH_ITEMS: readonly GuiSearchItem[] = [
	{ id: "language", section: "general", labelKey: "settings.gui.language", aliases: "language lang 언어" },
	{
		id: "replyLanguage",
		section: "general",
		labelKey: "settings.gui.replyLanguage",
		aliases: "reply language conversation answer agent 대화 언어 답변",
	},
	{
		id: "autoPreviewDevServer",
		section: "agent",
		labelKey: "settings.gui.autoPreviewDevServer",
		aliases:
			"dev server preview open automatically localhost vite next npm run dev smart automation 개발 서버 미리보기 자동 열기 스마트 자동화",
	},
	{
		id: "idleStop",
		section: "agent",
		labelKey: "settings.gui.idleStop",
		aliases:
			"stop idle agents after quiet hidden session sleep hibernate memory minutes never smart automation 유휴 에이전트 멈춤 숨긴 세션 메모리 분 안 함 스마트 자동화",
	},
	{
		id: "previewMemorySaver",
		section: "agent",
		labelKey: "settings.gui.previewMemorySaver",
		aliases:
			"preview memory saver free hidden pages browser hours reload smart automation 미리보기 메모리 절약 숨긴 페이지 시간 다시 불러오기 스마트 자동화",
	},
	{
		id: "autoOpenChanges",
		section: "agent",
		labelKey: "settings.gui.autoOpenChanges",
		aliases:
			"changes diff open automatically edits turn end side panel smart automation 변경 사항 자동 열기 편집 패널 스마트 자동화",
	},
	{
		id: "judgeAssist",
		section: "agent",
		labelKey: "settings.gui.judgeAssist",
		aliases:
			"judge model jev decision small question notification needs you title fits preview error blank smart automation 판정 모델 판단 모델 작은 판단 질문 알림 제목 미리보기 오류 빈 페이지 스마트 자동화",
	},
	{
		id: "dictationMicrophone",
		section: "agent",
		labelKey: "settings.dictation.microphone",
		aliases: "microphone mic input device dictation voice test level 마이크 입력 장치 받아쓰기 음성 테스트",
	},
	{
		id: "dictationTerms",
		section: "agent",
		labelKey: "settings.dictation.terms",
		aliases: "dictation terms glossary vocabulary dictionary spelling names 받아쓰기 용어 사전 어휘 표기 이름",
	},
	{
		id: "dictationCleanup",
		section: "agent",
		labelKey: "settings.dictation.cleanup",
		aliases: "dictation cleanup tidy punctuation small model tiny smol 받아쓰기 다듬기 문장부호 작은 모델",
	},
	{
		id: "nextPromptSuggestions",
		section: "agent",
		labelKey: "settings.gui.nextPromptSuggestions",
		aliases:
			"next prompt suggestion suggest predict placeholder chips autocomplete smol small model 다음 메시지 제안 추천 칩 자동 완성 작은 모델",
	},
	{
		id: "nextPromptInline",
		section: "agent",
		labelKey: "settings.gui.nextPromptInline",
		aliases: "inline completion ghost text complete as i type autocomplete 이어서 완성 입력 자동 완성 회색",
	},
	{
		id: "pstack",
		section: "agent",
		labelKey: "settings.gui.pstack",
		aliases:
			"pstack engineering mode playbooks principles skills rules poteto 엔지니어링 모드 플레이북 원칙 스킬 규칙",
	},
	{
		id: "ecc",
		section: "agent",
		labelKey: "settings.gui.ecc",
		aliases:
			"ecc everything claude code language framework skills go rust python java kotlin swift react 언어 프레임워크 스킬",
	},
	{
		id: "defaultBrowser",
		section: "agent",
		labelKey: "settings.gui.defaultBrowser",
		aliases:
			"default browser ego ego-browser chrome built-in builtin web browse browsing agent 기본 브라우저 브라우저 크롬 웹 에이전트 자동 내장",
	},
	{
		id: "computerUse",
		section: "agent",
		labelKey: "settings.gui.computerUse",
		aliases:
			"computer use engine agent-desktop desktop accessibility screen control mouse keyboard built-in builtin 컴퓨터 컴퓨터 조작 데스크톱 접근성 화면 조작 엔진 내장",
	},
	{
		id: "autoTitle",
		section: "agent",
		labelKey: "settings.gui.autoTitle",
		aliases:
			"auto title session name rename generate automatic first message small model 제목 이름 자동 생성 세션 첫 메시지 작은 모델",
	},
	{
		id: "autoTitleEvolve",
		section: "agent",
		labelKey: "settings.gui.autoTitleEvolve",
		aliases: "title evolve update refresh keep current as work changes 제목 갱신 업데이트 작업 변경 최신",
	},
	{
		id: "profileName",
		section: "general",
		labelKey: "settings.gui.profileName",
		aliases: "profile name nickname title address call me 프로필 이름 호칭 별명",
	},
	{
		id: "profileExperience",
		section: "general",
		labelKey: "settings.gui.profileExperience",
		aliases: "profile experience level beginner expert vibe coder junior 프로필 경험 입문자 전문가",
	},
	{
		id: "notifications",
		section: "general",
		labelKey: "settings.gui.notifications",
		aliases: "notifications 알림",
	},
	{
		id: "panelDefault",
		section: "general",
		labelKey: "settings.gui.panelDefault",
		aliases: "panelTab side panel 사이드 패널",
	},
	{
		id: "notificationSound",
		section: "general",
		labelKey: "settings.gui.notificationSound",
		aliases: "notification sound chime tone bell volume test 알림 소리 알림음 종류 볼륨",
	},
	{
		id: "linkPreview",
		section: "general",
		labelKey: "settings.gui.linkPreview",
		aliases: "link preview browser open links 링크 미리보기 브라우저",
	},
	{
		id: "previewHomePage",
		section: "general",
		labelKey: "settings.gui.previewHome",
		aliases:
			"preview home page start page new tab url address browser 미리보기 홈 페이지 시작 페이지 새 탭 주소 브라우저",
	},
	{
		id: "previewSearch",
		section: "general",
		labelKey: "settings.gui.previewSearch",
		aliases:
			"preview search engine google duckduckgo bing custom address bar omnibox 미리보기 검색 엔진 구글 덕덕고 빙 직접 지정 주소창",
	},
	{
		id: "panelSide",
		section: "general",
		labelKey: "settings.gui.panelSide",
		aliases: "side panel left right flip position 사이드 패널 왼쪽 오른쪽 위치",
	},
	// The row exists on Windows only (macOS keeps running with no window anyway).
	...(PLATFORM === "windows"
		? [
				{
					id: "closeToTray",
					section: "general",
					labelKey: "settings.gui.closeToTray",
					aliases: "close window tray hide quit 창 닫기 트레이 숨기기 종료",
				} satisfies GuiSearchItem,
			]
		: []),
	{
		id: "keepAwakeWorking",
		section: "general",
		labelKey: "settings.gui.keepAwakeWorking",
		aliases: "keep awake sleep power prevent 잠자기 절전 깨어 있기",
	},
	{
		id: "resumeInterrupted",
		section: "general",
		labelKey: "settings.gui.resumeInterrupted",
		aliases:
			"continue resume interrupted relaunch restart crash update quit work 이어서 재개 중단 다시 열 때 업데이트 비정상 종료",
	},
	{
		id: "githubAccount",
		section: "general",
		rowId: "setting-github-account",
		labelKey: "githubAuth.settings.title",
		aliases: "github gh login sign in sign out account switch git identity user.name user.email 깃허브 로그인 계정",
	},
	{
		id: "machineSetup",
		section: "updates",
		rowId: "setting-machine-setup",
		labelKey: "machineSetup.settings.title",
		aliases: "this computer setup install doctor bun git node gh omp tools 이 컴퓨터 설치 점검 도구",
	},
	{
		id: "appAutoUpdate",
		section: "updates",
		labelKey: "updates.appAuto",
		aliases: "momo app update upgrade install restart automatically auto 자동 업데이트 설치 재시작 앱",
	},
	{
		id: "autoCleanup",
		section: "updates",
		rowId: "setting-auto-cleanup",
		labelKey: "autoCleanup.title",
		aliases:
			"automatic cleanup auto clean up workspaces worktrees delete merged unchanged inactive run rules now keep ignored files per project 자동 정리 워크스페이스 워크트리 삭제 병합 변경 없음 지금 규칙 실행",
	},
	{
		id: "toolsAutoUpdate",
		section: "updates",
		labelKey: "toolsUpdate.auto",
		aliases:
			"omp cli tools extensions plugins marketplaces skills builtin packs pstack ecc ponytail interfaces matt mcp servers update upgrade automatically auto version npm claude code codex gemini cursor agent copilot gh node 도구 확장 플러그인 마켓플레이스 스킬 기본 내장 팩 포니테일 서버 자동 업데이트 업그레이드 버전 최신",
	},
	{ id: "theme", section: "appearance", labelKey: "settings.gui.theme", aliases: "theme dark light 테마 다크 라이트" },
	{
		id: "followAgentTheme",
		section: "appearance",
		labelKey: "settings.gui.followAgentTheme",
		aliases: "theme override terminal 테마",
	},
	{
		id: "fontSize",
		section: "appearance",
		labelKey: "settings.gui.fontSize",
		aliases: "fontSize font size 글꼴",
	},
	{
		id: "compactDensity",
		section: "appearance",
		labelKey: "settings.gui.compactDensity",
		aliases: "compactDensity compact density 간격 밀도",
	},
	{
		id: "colorBlindMode",
		section: "appearance",
		labelKey: "settings.gui.colorBlindMode",
		aliases: "colorBlindMode color blind 색각 색맹",
	},
	{
		id: "terminalFontScale",
		section: "appearance",
		labelKey: "settings.terminal.fontScale",
		aliases: "terminal text size font zoom 터미널 글자 크기 글꼴 확대",
	},
	{
		id: "terminalColors",
		section: "appearance",
		labelKey: "settings.terminal.colors",
		aliases: "terminal colors palette theme import ghostty kitty warp yaml ansi 터미널 색 색상 테마 가져오기 팔레트",
	},
	{
		id: "terminalGpu",
		section: "appearance",
		labelKey: "settings.terminal.gpu",
		aliases: "terminal gpu webgl renderer hardware acceleration 터미널 GPU 그래픽 가속 렌더러",
	},
	{
		id: "reduceVisualEffects",
		section: "appearance",
		labelKey: "settings.gui.reduceVisualEffects",
		aliases: "reduceVisualEffects blur transparency glass mica 투명 블러 흐림 효과",
	},
	{
		id: "desktopPet",
		section: "appearance",
		labelKey: "settings.gui.desktopPet",
		aliases: "desktopPet pet sprite mascot companion 펫 캐릭터 스프라이트",
	},
	{
		id: "transcriptDetail",
		section: "appearance",
		labelKey: "settings.gui.transcriptDetail",
		aliases: "transcriptDetail tools detail transcript 대화 도구",
	},
	{
		id: "thinkingDisplay",
		section: "appearance",
		labelKey: "settings.gui.thinkingDisplay",
		aliases:
			"thinkingExpanded hideThinkingBlock reasoning thinking hide expand collapse 사고 추론 숨기기 펼치기 접기",
	},
	{
		id: "lineNumbers",
		section: "appearance",
		labelKey: "codeblock.lineNumbers",
		aliases: "codeLineNumbers code lines 코드 줄 번호",
	},
	...GUI_DISPLAY_BOOL_FIELDS.filter(id => id !== "hideThinkingBlock").map(id => ({
		id,
		section: "appearance" as const,
		labelKey: `settings.display.${id}`,
		aliases: `${GUI_DISPLAY_BOOL_PATHS[id]} display 표시`,
	})),
	{
		id: "pasteMenuThreshold",
		section: "appearance",
		labelKey: "settings.display.pasteMenuThreshold",
		aliases: "paste.largeMenuThreshold paste 붙여넣기",
	},
	{
		id: "mobileEnterSends",
		section: "appearance",
		labelKey: "settings.display.mobileEnterSends",
		aliases: "mobileEnterSends enter newline touch keyboard phone 모바일 엔터 줄바꿈 키보드",
	},
	{
		id: "proxy",
		section: "general",
		labelKey: "settings.gui.proxy",
		aliases: "proxyUrl proxy network 프록시 네트워크",
	},
	{
		id: "launch",
		section: "workspace",
		labelKey: "settings.launch.title",
		aliases: "launchProfiles launch systemPrompt profile sessionDir 실행 시작 인수",
	},
	{
		id: "agentWorktrees",
		section: "workspace",
		rowId: "setting-agent-worktrees",
		labelKey: "settings.agentWorktrees",
		aliases: "worktree list clear orphaned omp wt 워크트리 정리",
	},
	{
		id: "roles",
		section: "orchestration",
		sub: "roles",
		rowId: "settings-orchestration-roles",
		labelKey: "orchestration.roles.title",
		aliases:
			"orchestration coordinator worker review design 디자인 fastHelper modelRoles advisor slow fast default plan task commit memory tiny vision image web speech dictation judge conversation agent work input output 오케스트레이션 조율 워커 리뷰 빠른 보조 모델 역할",
	},
	{
		id: "fallback",
		section: "orchestration",
		sub: "fallback",
		rowId: "settings-orchestration-fallback",
		labelKey: "orchestration.fallback.title",
		aliases: "fallback failover rate limit quota exhausted overloaded retry chain 폴백 페일오버 자동 전환 한도",
	},
	{
		id: "pools",
		section: "accounts",
		sub: "account-pools",
		rowId: "settings-models-account-pools",
		labelKey: "accountPools.title",
		aliases: "task.agentAccountPools accounts pools 계정 풀",
	},
	{
		id: "rotation",
		section: "accounts",
		sub: "rotation",
		rowId: "settings-models-rotation",
		labelKey: "providers.rotation.label",
		aliases: "accountRotation quota even rotation 계정 순환",
	},
	{
		id: "creditSpend",
		section: "accounts",
		sub: "rotation",
		rowId: "setting-models-creditSpend",
		labelKey: "providers.creditSpend.label",
		aliases: "creditSpend credits extra usage overage auto top-up billing 크레딧 추가 사용량 자동충전 요금",
	},
	{
		id: "reset-passes",
		section: "accounts",
		sub: "reset-passes",
		rowId: "settings-models-reset-passes",
		labelKey: "resetPasses.use",
		aliases: "codex claude reset passes redeem 초기화권 리셋",
	},
	{
		id: "setup",
		section: "orchestration",
		sub: "setup",
		rowId: "settings-models-setup",
		labelKey: "modelSetup.title",
		aliases: "model setup assistant 자동 설정 도우미",
	},
	{
		// Row id `setting-gui-agentControl` (AgentControlRow); `tools:mcp` opens its tab.
		id: "agentControl",
		section: "tools",
		sub: "mcp",
		labelKey: "settings.gui.agentControl",
		aliases:
			"momo control tools agent sessions open message result notify tabs orchestrate 조작 도구 세션 에이전트 알림 탭",
	},
	{
		id: "ssh",
		section: "connections",
		sub: "ssh",
		rowId: "settings-connections-ssh",
		labelKey: "ssh.title",
		aliases: "ssh host hostname port key user project SSH 호스트 포트 키",
	},
	{
		id: "remote",
		section: "connections",
		sub: "remote",
		rowId: "settings-connections-remote",
		labelKey: "settings.connections.sharing",
		aliases: "remote tailscale tailnet share computer address block keep awake 원격 기기 테일스케일 공유 차단 잠자기",
	},
	{
		id: "mobileWeb",
		section: "connections",
		sub: "mobile-web",
		rowId: "settings-connections-mobile-web",
		labelKey: "settings.connections.mobileWeb",
		aliases:
			"mobile web phone tablet tailscale serve pairing qr code link devices https magicdns 모바일 웹 폰 휴대폰 태블릿 페어링 큐알 링크 기기",
	},
	{
		id: "hostAppearance",
		section: "connections",
		sub: "remote",
		rowId: "setting-remote-host-appearance",
		labelKey: "remote.hosts.useHostAppearance",
		aliases: "host theme language remote device appearance 호스트 테마 언어 원격",
	},
	{
		id: "accounts",
		section: "accounts",
		sub: "accounts",
		rowId: "settings-accounts-list",
		labelKey: "accounts.section.title",
		aliases:
			"provider account login credentials OAuth API key claude code codex gemini omp 프로바이더 계정 로그인 인증",
	},
	{
		id: "custom",
		section: "accounts",
		sub: "custom",
		rowId: "settings-models-custom",
		labelKey: "settings.models.custom",
		aliases:
			"models.yml providers endpoint API baseUrl transport discovery price capabilities 직접 추가 엔드포인트 URL 가격",
	},
	{
		id: "localEngines",
		section: "accounts",
		sub: "custom",
		rowId: "setting-models-localEngines",
		labelKey: "settings.models.localEngines",
		aliases:
			"FreeToken colibri local inference engine detect loopback ollama 로컬 추론 엔진 자동 탐지 프리토큰 콜리브리",
	},
	{
		id: "modelOverrides",
		section: "accounts",
		sub: "custom",
		rowId: "settings-models-overrides",
		labelKey: "modelOverrides.title",
		aliases:
			"modelOverrides context window max output tokens reasoning levels effort wire api replay 모델 재정의 컨텍스트 사고 수준",
	},
	...[
		"systemPrompt",
		"appendSystemPrompt",
		"addDirs",
		"tools",
		"noRules",
		"noLsp",
		"profile",
		"sessionDir",
		"config",
	].map(field => ({
		id: `launch-${field}`,
		section: "workspace" as const,
		sub: `launch-${field}`,
		rowId: `settings-workspace-launch-${field}`,
		labelKey: `settings.launch.${field}`,
		aliases: `launchProfiles.${field} launch ${field} 실행`,
	})),
];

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
