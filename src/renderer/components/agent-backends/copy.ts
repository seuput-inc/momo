/**
 * Bilingual (en / ko) copy for the 3-backend multi-agent runtime UI.
 *
 * Kept self-contained inside `components/agent-backends/` for zero-conflict Stage 3A isolation.
 * Korean copy strictly follows `locales/ko-glossary.ts` (해요체, 프로바이더, 세션, 새로고침, 로그인).
 */

import type {
	AuthReadiness,
	BackendKind,
	CapabilityRequirementKey,
	DiscoverySource,
	HealthStatus,
	InstallStatus,
} from "../../../shared/agent-backends";
import { type FullUiLanguage, fullUiLanguage } from "../../../shared/ui-language";
import type { Lang } from "../../lib/i18n";

export interface AgentBackendsCopy {
	panelTitle: string;
	panelDescription: string;
	availableSummary: (available: number, total: number) => string;
	scannedAt: (clock: string) => string;
	refreshDetect: string;
	detecting: string;
	filterLabel: string;
	clearFilters: string;
	noBackendsTitle: string;
	noBackendsDescription: string;
	noMatchingTitle: string;
	noMatchingDescription: string;
	optionalTag: string;
	defaultTag: string;
	setDefault: string;
	activeDefault: string;
	unavailableReason: string;
	checkHealth: string;
	checkingHealth: string;
	checkedAt: (clock: string) => string;
	tiers: Record<BackendKind, { title: string; subtitle: string }>;
	installStatus: Record<InstallStatus, string>;
	healthStatus: Record<HealthStatus, string>;
	authReadiness: Record<AuthReadiness, string>;
	discoverySource: Record<DiscoverySource, string>;
	capabilities: Record<CapabilityRequirementKey | "built_in_tool_loop", { short: string; full: string }>;
	selector: {
		ariaLabel: string;
		popoverTitle: string;
		refreshLabel: string;
		autoBackend: string;
		fallbackBadge: string;
		fallbackTitle: string;
		skippedPrefix: string;
		requiresPrefix: string;
		missingCapsPrefix: string;
		unavailableOption: string;
		selectedLabel: string;
		noOptions: string;
		hintMove: string;
		hintSelect: string;
		hintClose: string;
	};
}

const EN: AgentBackendsCopy = {
	panelTitle: "Agent backends",
	panelDescription: "Choose how Momo runs agent sessions across Provider CLIs, optional OMP, or Direct LLM APIs.",
	availableSummary: (available, total) => `${available} of ${total} ready`,
	scannedAt: clock => `Scanned ${clock}`,
	refreshDetect: "Re-detect",
	detecting: "Detecting…",
	filterLabel: "Required capabilities",
	clearFilters: "Clear filters",
	noBackendsTitle: "No agent backends registered",
	noBackendsDescription: "Run detection to scan installed CLIs and configured API credentials.",
	noMatchingTitle: "No backends match these filters",
	noMatchingDescription: "Clear one or more capability filters to see all registered backends.",
	optionalTag: "Optional",
	defaultTag: "Default",
	setDefault: "Set default",
	activeDefault: "Default",
	unavailableReason: "Install or authenticate this backend before setting it as default.",
	checkHealth: "Check health",
	checkingHealth: "Checking…",
	checkedAt: clock => `Checked ${clock}`,
	tiers: {
		provider_cli: {
			title: "Provider CLI",
			subtitle: "External vendor coding CLIs managed directly by the Rust core.",
		},
		omp: {
			title: "OMP (Optional Adapter)",
			subtitle: "Stock omp adapter with full gui-bridge support. Optional — Momo runs without it.",
		},
		direct_api: {
			title: "Direct LLM API",
			subtitle: "Native Rust HTTP streaming with a built-in local tool loop and zero external CLI.",
		},
	},
	installStatus: {
		available: "Ready",
		version_too_old: "Update needed",
		missing: "Not installed",
		unauthenticated: "Auth required",
		broken: "Unavailable",
	},
	healthStatus: {
		healthy: "Healthy",
		degraded: "Degraded",
		unauthenticated: "Unauthenticated",
		unavailable: "Unavailable",
	},
	authReadiness: {
		ready: "Auth ready",
		missing_credentials: "Missing credentials",
		managed_by_cli: "CLI sign-in",
		not_required: "No auth required",
		unknown: "Auth unknown",
	},
	discoverySource: {
		user_install: "User install",
		managed_copy: "Managed copy",
		environment_credentials: "Env credentials",
		builtin: "Built-in",
	},
	capabilities: {
		streaming_text: { short: "Streaming", full: "Streaming text deltas" },
		streaming_thinking: { short: "Thinking", full: "Streaming thinking deltas" },
		structured_tool_calls: { short: "Tools", full: "Structured tool calls" },
		tool_approvals: { short: "Approvals", full: "Interactive tool approvals" },
		mid_turn_steer: { short: "Steer", full: "Mid-turn steering" },
		interrupt: { short: "Interrupt", full: "Interrupt running turns" },
		resume: { short: "Resume", full: "Session resume" },
		idle_hibernation: { short: "Hibernate", full: "Idle hibernation" },
		mcp_bridge: { short: "MCP", full: "MCP tool bridge" },
		no_external_cli: { short: "Zero CLI", full: "Runs without an external CLI" },
		built_in_tool_loop: { short: "Rust tools", full: "Built-in Rust tool execution loop" },
	},
	selector: {
		ariaLabel: "Choose session backend",
		popoverTitle: "Session backend",
		refreshLabel: "Refresh backends",
		autoBackend: "Auto backend",
		fallbackBadge: "Fallback",
		fallbackTitle: "Fallback backend active",
		skippedPrefix: "Skipped:",
		requiresPrefix: "Requires:",
		missingCapsPrefix: "Missing:",
		unavailableOption: "Unavailable",
		selectedLabel: "Active",
		noOptions: "No backends available",
		hintMove: "move",
		hintSelect: "select",
		hintClose: "close",
	},
};

const KO: AgentBackendsCopy = {
	panelTitle: "에이전트 백엔드",
	panelDescription: "프로바이더 CLI, 선택형 OMP, 직접 LLM API 중 세션 실행 방식을 관리해요.",
	availableSummary: (available, total) => `${total}개 중 ${available}개 준비됨`,
	scannedAt: clock => `${clock} 확인됨`,
	refreshDetect: "다시 감지",
	detecting: "감지 중…",
	filterLabel: "필요한 기능",
	clearFilters: "필터 초기화",
	noBackendsTitle: "등록된 에이전트 백엔드가 없어요",
	noBackendsDescription: "다시 감지를 실행해 설치된 CLI와 API 인증 상태를 확인해요.",
	noMatchingTitle: "조건에 맞는 백엔드가 없어요",
	noMatchingDescription: "기능 필터를 일부 해제하면 등록된 백엔드를 모두 볼 수 있어요.",
	optionalTag: "선택",
	defaultTag: "기본",
	setDefault: "기본으로 설정",
	activeDefault: "기본값",
	unavailableReason: "먼저 백엔드를 설치하거나 로그인해야 기본값으로 설정할 수 있어요.",
	checkHealth: "상태 점검",
	checkingHealth: "점검 중…",
	checkedAt: clock => `${clock} 점검됨`,
	tiers: {
		provider_cli: {
			title: "프로바이더 CLI",
			subtitle: "Rust 코어가 외부 벤더 코딩 CLI를 직접 실행해요.",
		},
		omp: {
			title: "OMP (선택 어댑터)",
			subtitle: "gui-bridge 전체 기능을 지원하는 기본 omp 어댑터예요. 없어도 Momo를 사용할 수 있어요.",
		},
		direct_api: {
			title: "직접 LLM API",
			subtitle: "외부 CLI 없이 내장 Rust 도구 루프와 HTTP 스트리밍으로 실행해요.",
		},
	},
	installStatus: {
		available: "준비됨",
		version_too_old: "업데이트 필요",
		missing: "미설치",
		unauthenticated: "로그인 필요",
		broken: "사용 불가",
	},
	healthStatus: {
		healthy: "정상",
		degraded: "성능 저하",
		unauthenticated: "미인증",
		unavailable: "사용 불가",
	},
	authReadiness: {
		ready: "인증됨",
		missing_credentials: "인증 정보 없음",
		managed_by_cli: "CLI 로그인",
		not_required: "인증 불필요",
		unknown: "인증 미확인",
	},
	discoverySource: {
		user_install: "사용자 설치",
		managed_copy: "관리 사본",
		environment_credentials: "환경 변수 인증",
		builtin: "내장",
	},
	capabilities: {
		streaming_text: { short: "스트리밍", full: "텍스트 스트리밍" },
		streaming_thinking: { short: "사고 과정", full: "사고 과정 스트리밍" },
		structured_tool_calls: { short: "도구", full: "구조화된 도구 호출" },
		tool_approvals: { short: "승인", full: "도구 실행 승인" },
		mid_turn_steer: { short: "추가 지시", full: "실행 중 추가 지시" },
		interrupt: { short: "중단", full: "실행 중단" },
		resume: { short: "이어하기", full: "세션 이어하기" },
		idle_hibernation: { short: "절전", full: "유휴 절전 전환" },
		mcp_bridge: { short: "MCP", full: "MCP 도구 브리지" },
		no_external_cli: { short: "CLI 없음", full: "외부 CLI 없이 실행" },
		built_in_tool_loop: { short: "Rust 도구", full: "내장 Rust 도구 실행 루프" },
	},
	selector: {
		ariaLabel: "세션 백엔드 선택",
		popoverTitle: "세션 백엔드",
		refreshLabel: "백엔드 새로고침",
		autoBackend: "자동 백엔드",
		fallbackBadge: "대체됨",
		fallbackTitle: "대체 백엔드로 실행 중이에요",
		skippedPrefix: "건너뜀:",
		requiresPrefix: "필수 기능:",
		missingCapsPrefix: "미지원:",
		unavailableOption: "사용 불가",
		selectedLabel: "사용 중",
		noOptions: "사용할 수 있는 백엔드가 없어요",
		hintMove: "이동",
		hintSelect: "선택",
		hintClose: "닫기",
	},
};

export const AGENT_BACKENDS_COPY: Record<FullUiLanguage, AgentBackendsCopy> = {
	en: EN,
	ko: KO,
};

export function getAgentBackendsCopy(lang: Lang): AgentBackendsCopy {
	return AGENT_BACKENDS_COPY[fullUiLanguage(lang)];
}
