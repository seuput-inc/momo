/**
 * Settings search: one index over every place a setting lives — the
 * sections themselves, renderer-owned preferences, curated agent rows, and
 * every GUI-relevant agent schema entry (which land in Advanced). Matches
 * any UI language and wire names; title prefix matches rank first.
 */

import type { SettingEntry } from "../../../shared/rpc-types";
import { en } from "../../locales/en";
import { ko } from "../../locales/ko";
import { schemaSearchTexts } from "./schema-i18n";
import {
	CURATED_SCHEMA_ROWS,
	CUSTOM_SCHEMA_EDITORS,
	GUI_SEARCH_ITEMS,
	SETTINGS_SECTION_IDS,
	type SettingsSectionId,
	schemaSettingsOwner,
} from "./settings-catalog";
import { isSettingSupportedInGui } from "./settings-schema-utils";

export interface SettingsSearchResult {
	key: string;
	title: string;
	/** Where it lives ("Appearance", "Advanced › Model"). */
	location: string;
	/** `openSettings` target. */
	target: string;
	/** Row to scroll to and focus. */
	rowId?: string;
	/** Wire name shown for agent settings. */
	path?: string;
}

/** Extra match terms per section (wire words and the things a section manages). */
const SECTION_ALIASES: Record<SettingsSectionId, string[]> = {
	general: [
		"general language notifications profile window side panel sidebar shortcuts github proxy network",
		"언어 알림 프로필 창 프록시 네트워크",
	],
	appearance: [
		"appearance theme dark light font size density color transcript display",
		"테마 밝기 글꼴 크기 색상 표시",
	],
	keyboard: ["keyboard shortcuts hotkeys keymap", "단축키 키보드"],
	accounts: [
		"accounts providers sign in login logout api key cli claude codex gemini omp 계정 프로바이더 로그인 인증",
		"인증 제공자",
	],
	orchestration: [
		"orchestration worker review fast helper roles fallback failover models compare benchmark thinking retry 오케스트레이션 워커 리뷰 폴백 페일오버 역할",
		"모델 비교",
	],
	devicePermissions: [
		"macOS accessibility screen recording full disk access files folders automation notifications microphone",
		"손쉬운 사용 화면 기록 전체 디스크 접근 파일 폴더 자동화 알림 마이크",
	],
	permissions: ["permissions security approval secrets scan", "권한 보안 승인 비밀 검사"],
	agent: ["agent behavior plan goal loop ttsr advisor compaction retry speech", "에이전트 압축 재시도 음성"],
	tools: [
		"tools extensions skills mcp servers hooks commands plugins marketplace templates resources",
		"도구 확장 스킬 서버 훅 명령 플러그인",
	],
	workspace: [
		"workspace project folders directories dirs worktrees launch profile system prompt",
		"프로젝트 폴더 작업트리",
	],
	memory: [
		"memory remember pages search sessions handoff profile console password privacy delete purge lint sweep recorded 메모리 기억 페이지 검색 인계 핸드오프 프로필 개인정보 삭제",
		"기록 검색",
	],
	schedules: ["schedules scheduled runs timer cron daily interval omp -p print 예약 실행", "일정"],
	bots: ["bots bot soul memory look around tidy who can ask templates 봇 소울 기억", "자동화"],
	connections: [
		"ssh remote devices tailscale tailnet host connect other computer 원격 기기 연결 테일스케일",
		"장치 원격",
	],
	updates: ["updates version upgrade omp update about this computer setup doctor", "업데이트 버전 설치 진단"],
	advanced: ["advanced other stock settings schema", "기타 고급 설정"],
};

const DICTIONARIES = [en, ko] as const;

function allLanguages(key: string): string {
	return DICTIONARIES.map(dictionary => (dictionary as Record<string, string>)[key] ?? "").join(" ");
}

function normalize(text: string): string {
	return text.normalize("NFKC").toLowerCase();
}

interface Candidate extends SettingsSearchResult {
	haystack: string;
}

export interface SettingsSearchInput {
	query: string;
	t: (key: string) => string;
	entries: readonly SettingEntry[];
	values: Record<string, unknown>;
	/** Label of an agent schema tab (`settings.tabs.<id>` or the schema label). */
	schemaTabLabel: (tabId: string) => string;
	/** Localized schema label for an entry. */
	schemaLabel: (entry: SettingEntry) => string;
	/** Sections the page does not list (an empty Other settings): no result opens them. */
	hiddenSections?: readonly SettingsSectionId[];
	limit?: number;
}

export function searchSettings({
	query,
	t,
	entries,
	schemaLabel,
	hiddenSections,
	limit = 60,
}: SettingsSearchInput): SettingsSearchResult[] {
	const words = normalize(query).trim().split(/\s+/).filter(Boolean);
	if (words.length === 0) return [];
	const sectionLabel = (id: SettingsSectionId) => t(`settings.section.${id}`);
	const candidates: Candidate[] = [];

	for (const id of SETTINGS_SECTION_IDS) {
		if (hiddenSections?.includes(id)) continue;
		candidates.push({
			key: `section:${id}`,
			title: sectionLabel(id),
			location: t("settings.search.page"),
			target: id,
			haystack: `${id} ${allLanguages(`settings.section.${id}`)} ${SECTION_ALIASES[id].join(" ")}`,
		});
	}
	for (const item of GUI_SEARCH_ITEMS) {
		if (item.visible && !item.visible()) continue;
		if (item.rowId && entries.some(entry => CUSTOM_SCHEMA_EDITORS[entry.path]?.rowId === item.rowId)) continue;
		candidates.push({
			key: `gui:${item.id}`,
			title: t(item.labelKey),
			location: sectionLabel(item.section),
			target: item.sub ? `${item.section}:${item.sub}` : item.section,
			rowId: item.rowId ?? `setting-gui-${item.id}`,
			haystack: `${item.id} ${allLanguages(item.labelKey)} ${item.aliases}`,
		});
	}
	for (const entry of entries) {
		if (!isSettingSupportedInGui(entry)) continue;
		const curated = CURATED_SCHEMA_ROWS[entry.path];
		const custom = CUSTOM_SCHEMA_EDITORS[entry.path];
		const owner = schemaSettingsOwner(entry);
		const schemaText = `${entry.path} ${entry.label ?? ""} ${entry.description ?? ""} ${schemaSearchTexts(entry.path).join(" ")}`;
		candidates.push({
			key: `schema:${entry.path}`,
			title: curated ? t(`settings.field.${entry.path}`) : schemaLabel(entry),
			location: sectionLabel(owner),
			target: custom
				? `${owner}:${custom.sub}`
				: owner === "accounts"
					? /^(codexResets|claudeResets)\./.test(entry.path)
						? "accounts:reset-passes"
						: "accounts:providers"
					: owner,
			rowId: custom?.rowId ?? `setting-${entry.path}`,
			path: entry.path,
			haystack: `${curated ? allLanguages(`settings.field.${entry.path}`) : ""} ${schemaText}`,
		});
	}

	const ranked: { candidate: Candidate; rank: number; order: number }[] = [];
	candidates.forEach((candidate, order) => {
		const haystack = normalize(`${candidate.title} ${candidate.haystack}`);
		if (!words.every(word => haystack.includes(word))) return;
		const title = normalize(candidate.title);
		const phrase = words.join(" ");
		const rank = title === phrase ? 0 : title.startsWith(phrase) ? 1 : title.includes(phrase) ? 2 : 3;
		ranked.push({ candidate, rank, order });
	});
	ranked.sort((a, b) => a.rank - b.rank || a.order - b.order);
	return ranked.slice(0, limit).map(({ candidate: { haystack: _haystack, ...result } }) => result);
}
