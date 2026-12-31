/**
 * Korean (ko) translations for the agent settings schema content:
 * group titles keyed by schema group name, setting labels/descriptions
 * keyed by setting path. SettingsWindow consults these only when the
 * active language is ko and falls back to the schema's English text
 * for anything missing.
 *
 * Boundary: the named tabs (appearance…providers) and the Advanced tab
 * (schema settings without ui metadata) are both fully covered.
 */

/** Section headings declared in the schema's TAB_GROUPS. */
export const KO_GROUP_TITLES: Record<string, string> = {
	"Binary Ninja": "Binary Ninja",
	Theme: "테마",
	"Status Line": "상태 표시줄",
	Display: "표시",
	Images: "이미지",
	Thinking: "사고",
	Sampling: "샘플링",
	Prompt: "프롬프트",
	Find: "Find",
	"Retry & Fallback": "재시도 및 대체 모델",
	Advisor: "어드바이저",
	Prewalk: "사전 탐색",
	Vision: "비전",
	Input: "입력",
	Approvals: "승인",
	Notifications: "질문과 유휴 요약",
	Speech: "음성",
	Collab: "협업",
	"Magic Keywords": "매직 키워드",
	"Startup & Updates": "시작 및 업데이트",
	Power: "전원",
	Agent: "에이전트",
	Git: "Git",
	General: "일반",
	Compaction: "압축",
	"Rules (TTSR)": "규칙(TTSR)",
	Experimental: "실험적 기능",
	"Auto-Learn": "자동 학습",
	Mnemopi: "Mnemopi",
	Hindsight: "Hindsight",
	Editing: "편집",
	Reading: "읽기",
	"Read Summaries": "읽기 요약",
	LSP: "LSP",
	Bash: "Bash",
	"Eval & Runtimes": "Eval 및 런타임",
	"Available Tools": "사용 가능한 도구",
	Todos: "할 일",
	"Grep & Browser": "Grep 및 브라우저",
	Computer: "데스크톱 제어",
	GitHub: "GitHub",
	"Output Limits": "출력 제한",
	Execution: "실행",
	"Discovery & MCP": "탐색 및 MCP",
	Extensions: "확장",
	Developer: "개발자",
	Modes: "모드",
	Subagents: "서브에이전트",
	Isolation: "격리",
	"Commands & Skills": "명령 및 스킬",
	Services: "서비스",
	Fireworks: "Fireworks",
	"Tiny Model": "초소형 모델",
	Protocol: "프로토콜",
	Timeouts: "타임아웃",
	Privacy: "개인정보",
	Composer: "입력창",
	Sharpshooter: "Sharpshooter",
	Skills: "스킬",
	"IDA Pro": "IDA Pro",
	Disassembler: "디스어셈블러",
	Ghidra: "Ghidra",
	Stream: "스트림",
};

/** Per-setting row text, keyed by schema setting path. */
export const KO_SETTINGS: Record<string, { label: string; description?: string }> = {
	"auth.accountPolicies": { label: "계정별 인증 정책" },
	"auth.unpausedProviders": {
		label: "일시정지된 프로바이더 다시 사용",
		description:
			"일시정지된 프로바이더의 로그인·토큰 갱신·저장된 인증 정보를 다시 사용해요. 각 중지 사유에 표시된 계정 위험을 수락하는 설정이에요. 프로젝트 설정으로는 켤 수 없어요.",
	},
	"todo.backend": {
		label: "할 일 목록 연동",
		description: "할 일 목록을 복사할 확장 기능을 선택해요. 네이티브를 선택하면 목록을 세션 안에만 보관해요.",
	},
	"todo.midRunNudges": {
		label: "작업 중 할 일 알림",
		description: "긴 턴에서 수정이나 명령을 계속 실행하는 동안 할 일 목록 갱신을 얼마나 자주 알릴지 정해요.",
	},
	"commit.enabled": {
		label: "선택적 커밋",
		description: "이 에이전트와 서브에이전트가 작성한 줄만 커밋하는 commit eval 기능과 /commit을 사용해요.",
	},
	"bash.allowedEnvVars": {
		label: "허용할 Bash 환경 변수",
		description:
			"bash.patterns 허용 규칙과 대조할 때 명령 앞의 KEY=VALUE 접두어로 허용할 정확한 변수 이름이에요. 와일드카드는 지원하지 않아요. 어떤 값이든 허용하므로 안전한 빌드·시험 변수만 넣으세요. PATH·LD_PRELOAD·BASH_ENV·*_RUNNER·*_WRAPPER처럼 실행을 바꾸는 변수는 임의 명령 실행을 허용해요.",
	},
	"models.noJudge": { label: "판정 모델의 프로바이더 제한" },
	"models.noSpotlight": { label: "Spotlight 프로바이더 제한" },
	"models.offline": { label: "보조 모델의 프로바이더 제한" },
	modelPresets: { label: "모델 프리셋" },
	modelPreset: { label: "시작 모델 프리셋", description: "새 세션에 적용할 저장된 모델 프리셋의 이름이에요." },
	"terminal.programStatus": {
		label: "프로그램 상태 (OSC 7501)",
		description:
			"터미널 탭과 에이전트 수신함에 OSC 7501로 현재 작업과 상태(작업 중, 입력 대기, 완료, 실패), 실행 중인 백그라운드 작업을 알려요.",
	},
	"composer.predictions": {
		label: "다음 메시지 예측",
		description:
			"턴이 끝나면 현재 모델이 다음 메시지를 예측해 빈 입력창에 흐린 텍스트로 보여 줘요. Tab이나 오른쪽 화살표로 전송 없이 입력할 수 있어요. 추가 사용량: 완료된 턴마다 전체 대화를 포함한 유료 요청이 한 번 더 발생해요 (/stats에 집계돼요).",
	},
	"composer.predictionAlternatives": {
		label: "예측 후보 여러 개",
		description:
			"예측을 하나 대신 서로 다른 후보로 최대 네 개까지, 가능성이 높은 순서로 받아요. 흐린 텍스트는 입력 중인 초안과 맞는 첫 후보를 보여 주고, 하나를 넣은 뒤 Tab을 다시 누르면 다른 후보를 골라요. 같은 요청 한 번에 출력 토큰이 조금 더 들어요.",
	},
	"btw.inject": {
		label: "/btw 추가 지시 주입",
		description:
			"/btw에서 메인 세션에 전달할 요청이나 수정 사항, 선호 사항을 받으면 <inject> 태그로 추가 지시 초안을 제안해요.",
	},
	"btw.ternActions": {
		label: "Tern에서 /btw와 곁대화로 항목 열기",
		description:
			"요청하면 /btw와 곁대화에서 새 블록, 탭, 세션, 파일을 열 수 있어요. 명령 실행, 블록에 입력, 블록 이동과 닫기는 허용하지 않아요.",
	},
	"retry.fallbackOn": {
		label: "대체 모델로 바꾸는 때",
		description: "어떤 요청 실패에 설정된 대체 모델로 바꿀지 정해요.",
	},
	"providers.anthropic.slowMode": { label: "Anthropic 저속 모드" },
	"tts.localSpeed": {
		label: "로컬 TTS 속도",
		description: "로컬 음성 합성에 쓰는 말하기 속도예요. 1이 보통 속도이고 0.8~1.3 사이로 조절할 수 있어요.",
	},
	"speech.speed": {
		label: "응답 읽기 속도",
		description: "어시스턴트 출력을 소리 내어 읽는 속도예요. 1은 보통 속도이며 백엔드가 지원하는 범위로 제한돼요.",
	},
	"contextFiles.extra": {
		label: "추가 컨텍스트 파일",
		description:
			'AGENTS.md와 함께 불러올 추가 지침 파일 이름이에요. 경로가 아닌 이름의 JSON 목록을 사용해요 (예: ["AGENTS.local.md"]). []로 설정하면 추가 파일을 불러오지 않아요. 새 세션을 시작해야 적용돼요.',
	},
	"compaction.modelThresholds": { label: "모델별 압축 임계값" },
	"compaction.modelThresholdsEnabled": { label: "모델별 압축 임계값 사용" },
	"edit.modelVariants": { label: "모델별 편집 방식" },
	"bash.gitGuard": {
		label: "Git 보호",
		description:
			"bash 도구에서 공유 작업을 버리거나 이동하는 git 명령을 거부해요. stash, reset --hard 또는 다른 커밋으로의 reset, 병합·리베이스 충돌 해결 외의 checkout/switch/restore가 대상이에요.",
	},
	"worktree.onStart": {
		label: "시작 시 워크트리",
		description: "새 대화형 세션을 새 연결 워크트리에서 시작할지 정해요.",
	},
	"worktree.onExit": {
		label: "종료 시 워크트리",
		description: "omp 시작 이후 만들어진 워크트리(시작 시 또는 `/wt`로 생성)를 종료 시 어떻게 처리할지 정해요.",
	},
	"task.structured": {
		label: "구조화된 작업 결과",
		description:
			"task 도구에 outputSchema/schemaMode를 제공하고, 호출자 또는 에이전트의 출력 스키마로 검증한 서브에이전트 결과를 yield 도구로 반환해요. 끄면 task 서브에이전트는 yield 도구 없이 마지막 메시지를 일반 텍스트로 반환해요. Eval의 agent()/workpool로 실행한 에이전트는 항상 구조화된 결과를 사용해요.",
	},
	"task.file": {
		label: "파일에서 작업 지시 읽기",
		description: "task 도구가 서브에이전트 지시를 파일(taskFile)에서 읽고, 그 경로와 SHA-256을 기록해요.",
	},
	"task.autoParallel": {
		label: "자동 병렬 분할",
		description:
			"'judge' 역할로 정해진 네이티브 판정 모델에게 새 최상위 요청마다 어느 부분을 동시에 실행할 수 있는지 물어요. 네이티브 판정 모델과 task 도구가 있어야 하고, 없으면 아무것도 판정하지 않아요.",
	},
	"task.steps": {
		label: "순서 있는 작업 단계",
		description:
			"서브에이전트를 띄울 때 `task` 하나 대신 순서가 있는 `steps`를 받아요. 서브에이전트는 첫 단계를 받고, 앞 단계를 끝낼 때마다 다음 단계를 받아요. 4단계를 넘으면 앞쪽 메시지에 두 단계 이상이 함께 담겨요. 마지막 단계의 결과가 작업의 결과예요.",
	},
	systemPromptTemplates: {
		label: "모델별 시스템 프롬프트 템플릿",
	},
	"task.agentCompactionThresholdOverrides": { label: "에이전트별 압축 임계값 재정의" },
	"task.agentAccountPools": { label: "에이전트별 계정 풀" },
	"task.agentSoftRequestBudget": { label: "에이전트별 요청 예산" },
	"gc.stale": { label: "오래된 세션 정리" },
	"gc.staleRetainNewest": { label: "최근 세션 보관 수" },
	"gc.staleRetainDays": { label: "오래된 세션 보관 일수" },
	"providers.openai-codex.codeMode": {
		label: "Codex 코드 모드",
		description:
			"eval을 통해 코드 모드 모델을 사용해요. 다른 세션 도구는 eval에서 호출해요. 자동 모드는 모델 카탈로그의 기능 플래그를 따라요.",
	},
	"providers.openai-codex.codeModeDirectTools": {
		label: "코드 모드 추가 직접 도구",
		description: "eval, ask, todo, yield, think, checkpoint, rewind 외에 직접 호출을 허용할 도구예요.",
	},
	"providers.openai-codex.daybreak": {
		label: "Codex Daybreak Blue",
		description:
			"자격이 되는 ChatGPT 계정에서 Daybreak Blue 사이버 접근 프로그램을 자동으로 요청해요. OpenAI가 Daybreak Blue 세션 내용을 모델 개선에 쓸 수 있어요. 전용 Daybreak Blue 모델(gpt-daybreak-blue-*)은 여기에 해당하지 않으며 여전히 Daybreak 세션으로 실행될 수 있어요.",
	},
	"update.channel": {
		label: "omp 업데이트 채널",
		description:
			'omp update와 Core 시작 시 업데이트 확인에 사용할 채널이에요. 데스크톱 앱 업데이트는 "업데이트" 페이지에서 관리해요.',
	},
	"edit.autoRepair.enabled": {
		label: "파싱 오류 자동 복구",
		description:
			"편집으로 파일을 파싱할 수 없게 되면 작은 모델이 오류 영역을 고치고 다시 파싱해 검증해요. 복구에 실패하면 경고를 표시해요.",
	},
	"providers.cacheRetention": {
		label: "프롬프트 캐시 보존 기간",
		description:
			"지원하는 프로바이더에 캐시 보존 정책을 보내요. 자동은 프로바이더 기본값을 쓰고, 끄면 캐시 친화 라우팅도 함께 비활성화돼요.",
	},
	"commit.mapReduceThreshold": { label: "커밋 메시지 분할 생성 임계값" },
	"commit.mapBatchTokenBudget": { label: "커밋 분석 배치당 토큰 예산" },
	"commit.cacheEnabled": { label: "커밋 분석 결과 캐시" },
	"commit.cacheTtlDays": { label: "커밋 분석 캐시 보관 일수" },
	"judgment.attemptTimeoutMs": { label: "판정 시도 타임아웃(ms)" },
	"extensionHandlers.toolCallTimeoutMs": {
		label: "확장 도구 호출 타임아웃(ms)",
		description:
			"확장 tool_call 핸들러의 실제 경과 시간 제한이에요. omp 대화상자를 기다리는 동안은 계산하지 않으며, 잘못된 값은 30000ms로 대체돼요.",
	},
	"extensionHandlers.modeControl": {
		label: "확장의 모드 전환 허용",
		description:
			"확장이 ctx.sessionModes.set()으로 계획·vibe·goal·loop 모드에 들어가고 나올 수 있게 해요. 모드 상태 읽기는 꺼도 그대로 돼요.",
	},
	"session.worktreeScope": {
		label: "이어하기 워크트리 범위",
		description: "이어하기 목록의 현재 폴더에 같은 저장소의 다른 워크트리 세션도 넣을지 정해요",
	},
	"gc.autoCompress": { label: "GC 자동 압축" },
	"gc.strip": { label: "GC 오래된 세션 재생 데이터 제거" },
	"gc.stripAfterDays": { label: "재생 데이터 제거 대기 일수" },
	"display.advisorCollapsedLines": {
		label: "접힌 조언 카드 줄 수",
		description:
			"접힌 조언 카드가 머리글 아래에 보여 주는 메모 줄 수의 최대값이에요(0이면 미리보기를 전부 보여요. 도구 출력 토글로 펼쳐요)",
	},
	"retry.rateLimitWalksChain": {
		label: "사용량 제한 시 대체 모델로 넘어가기",
		description:
			"사용량 제한에 걸리면, 실패한 모델이 서명한 생각이 있는 턴이어도 retry.fallbackChains 순서대로 다음 모델로 넘어가요. 끄면(기본값) 그런 턴은 retry.maxRetries를 다 쓸 때까지 같은 모델로 다시 시도한 뒤에야 다음 모델로 넘어가요.",
	},
	"binja.installDir": {
		label: "Binary Ninja 설치 폴더",
		description:
			"핵심 라이브러리가 있는 폴더나 macOS 앱을 지정해요. 비워 두면 $BN_INSTALL_DIR, 사용자 폴더의 lastrun 파일, 기본 설치 위치 순서로 찾아요.",
	},
	"binja.python": {
		label: "Binary Ninja용 Python",
		description:
			"설치 경로 아래의 python 폴더에서 Binary Ninja API를 불러올 Python 3을 지정해요. 비워 두면 자동으로 찾아요.",
	},
	"edit.magic.model": {
		label: "매직 편집 모델",
		description: "매직 모드의 변경을 적용할 모델이나 역할(예: @slow)이에요. 비워 두면 smol 역할을 사용해요.",
	},
	"mcp.idleStopMinutes": {
		label: "미사용 MCP 서버 종료 시간",
		description: "공유 서버를 이 시간(분) 동안 쓰지 않으면 종료해요. 다음 요청이 오면 다시 시작해요.",
	},
	"mcp.shared": {
		label: "MCP 서버 공유",
		description:
			"omp들이 데몬을 통해 서버 프로세스와 도구 목록을 공유해요. 세션 상태가 있는 서버나 공유할 수 없는 서버는 따로 실행해요.",
	},
	"tools.commandDocs": {
		label: "프롬프트에 넣을 명령 도움말",
		description:
			"시스템 프롬프트에 어떤 명령의 --help를 넣을지 골라요. ‘내장만’이면 MCP와 확장 명령의 도움말은 필요할 때 읽어요.",
	},
	"tools.commandInline": {
		label: "도움말을 함께 넣을 명령",
		description:
			"‘내장만’일 때 이 패턴(예: mcp__context_mode_*)과 이름이 맞는 명령의 도움말도 넣어요. ‘목록만’에서는 적용하지 않아요.",
	},
	"tools.commandNotices": {
		label: "도구 명령 변경 알림",
		description:
			"MCP나 확장 도구가 명령 목록에 추가되거나 빠질 때 알려요. 꺼도 모델은 다음 프롬프트에서 변경을 확인해요.",
	},
	"tools.commands": {
		label: "도구를 bash 명령으로 사용",
		description:
			"자주 쓰지 않는 도구는 매번 스키마를 보내지 않고 bash 명령과 --help로 제공해요. 끄거나 bash가 없는 세션에서는 활성 도구를 모두 직접 제공해요.",
	},
	"tools.xdevNotices": {
		label: "xd:// 연결 알림",
		description:
			"MCP나 확장 도구가 연결되거나 해제될 때 `xd://: mounted …` 알림을 보여 줘요. 끄더라도 모델은 다음 프롬프트에서 바뀐 사실을 알게 돼요.",
	},
	// ── appearance ──────────────────────────────────────────────────────────
	"theme.dark": { label: "다크 테마", description: "TUI와 GUI가 다크 모드일 때 사용할 테마 색상이에요" },
	"theme.light": { label: "라이트 테마", description: "TUI와 GUI가 라이트 모드일 때 사용할 테마 색상이에요" },
	symbolPreset: { label: "기호 프리셋", description: "아이콘과 기호에 쓸 글리프 세트예요(Unicode, Nerd Font, ASCII)" },
	colorBlindMode: { label: "색맹 모드", description: "diff 추가 줄을 초록색 대신 파란색으로 표시해요" },
	"statusLine.preset": {
		label: "상태 프리셋",
		description: "TUI 상태 표시줄과 GUI 하단 상태 표시줄이 공유하는 레이아웃 프리셋이에요",
	},
	"statusLine.separator": { label: "상태 표시줄 구분자", description: "세그먼트 사이 구분자 스타일이에요" },
	"statusLine.sessionAccent": {
		label: "세션 강조색",
		description: "세션 이름 색상을 에디터 테두리와 상태 표시줄 간격에 적용해요",
	},
	"statusLine.transparent": {
		label: "투명 상태 표시줄",
		description:
			"상태 표시줄에 테마의 `statusLineBg` 대신 터미널 기본 배경을 사용해요. Powerline 끝 캡은 주변 터미널 영역으로 이어지려면 대비색 채움이 필요하므로 생략돼요.",
	},
	"statusLine.compactThinkingLevel": {
		label: "간결한 사고 수준 표시",
		description: "별도의 ` · <수준>` 접미사를 붙이는 대신 모델 이름에 아이콘 하나로 사고 수준을 표시해요.",
	},
	"statusLine.showHookStatus": { label: "훅 상태 표시", description: "상태 표시줄 아래에 훅 상태 메시지를 표시해요" },
	"terminal.showImages": { label: "인라인 이미지 표시", description: "터미널에서 이미지를 인라인으로 렌더링해요" },
	"images.autoResize": {
		label: "이미지 자동 크기 조정",
		description: "모델 호환성을 위해 큰 이미지를 최대 2000x2000으로 줄여요",
	},
	"images.blockImages": { label: "이미지 차단", description: "이미지가 LLM 프로바이더로 전송되지 않도록 차단해요" },
	"terminal.showProgress": {
		label: "네이티브 실행 진행률",
		description: "네이티브 실행 진행률을 표시해요: 터미널은 OSC 9;4, GUI는 Dock 배지와 창 진행 막대를 써요",
	},
	"tui.textSizing": {
		label: "큰 제목(Kitty)",
		description:
			"Kitty의 OSC 66 텍스트 크기 프로토콜로 Markdown H1 제목을 2배 크기로 렌더링해요. Kitty 터미널에서만 동작하고 다른 터미널은 무시해요. 기본값은 꺼짐이에요.",
	},
	"tui.renderMermaid": {
		label: "Mermaid 다이어그램 렌더링",
		description: "에이전트가 Mermaid 다이어그램을 사용할 수 있게 해요. TUI는 ASCII로, GUI는 그래픽으로 렌더링해요",
	},
	"tui.reactions": {
		label: "에이전트 이모지 반응",
		description: "에이전트가 답장 말풍선에 이모지 배지로 내 메시지에 반응할 수 있게 해요",
	},
	"tui.codexResetFireworks": {
		label: "Codex 리셋 불꽃놀이",
		description:
			"Codex 주간 사용량이 예기치 않게 리셋되거나 새로 적립된 리셋이 있으면 Escape를 누를 때까지 화면 상단 1/3에 불꽃놀이로 축하해요",
	},
	"tui.titleState": {
		label: "제목에 실행 상태 표시",
		description:
			"터미널 제목의 구분 기호로 작업 중, 사용자 차례, 응답 대기 상태를 알려요. OSC 7501로 상태를 직접 표시하는 터미널에서는 생략해요.",
	},
	"tui.hyperlinks": {
		label: "터미널 하이퍼링크",
		description:
			"경로와 URL을 OSC 8 하이퍼링크로 감싸 터미널에서 바로 클릭해 열 수 있게 해요(auto: 지원 감지, off: 사용 안 함, always: 항상)",
	},
	"tui.tight": { label: "촘촘한 UI 밀도", description: "TUI 출력과 GUI 인터페이스 간격을 줄여요" },
	"display.shimmer": { label: "쉬머 애니메이션", description: "작업 중/로딩 메시지의 애니메이션 스타일이에요" },
	"display.smoothStreaming": {
		label: "부드러운 스트리밍",
		description: "청크가 도착할 때 어시스턴트 텍스트와 스트리밍 도구 입력을 부드럽게 표시해요",
	},
	"display.showTokenUsage": {
		label: "토큰 사용량 표시",
		description: "어시스턴트 메시지에 턴별 토큰 사용량을 표시해요",
	},
	"display.cacheMissMarker": {
		label: "캐시 미스 표시",
		description: "어시스턴트 요청이 프롬프트 캐시를 놓친(미스) 턴 위에 구분선을 표시해요",
	},
	"display.collapseCompacted": {
		label: "압축된 기록 접기",
		description:
			"실시간 세션 기록에서 압축 이전 기록을 요약 구분선 뒤로 접어요. 끄면 전체 기록을 유지하고 압축 지점마다 구분선을 표시해요",
	},
	showHardwareCursor: { label: "하드웨어 커서 표시", description: "입력기(IME) 지원을 위해 터미널 커서를 표시해요" },
	"tui.imeSafeCursor": {
		label: "IME 안전 프롬프트 레이아웃",
		description: "macOS 입력기의 조합 중 텍스트가 프롬프트를 밀어내지 않도록 프롬프트 하단 테두리를 별도 줄로 옮겨요",
	},
	"task.showResolvedModelBadge": {
		label: "확정된 모델 배지 표시",
		description: "태스크 위젯 상태 줄에 각 서브에이전트가 실제로 사용한 모델 ID를 표시해요",
	},

	// ── model ───────────────────────────────────────────────────────────────
	"advisor.enabled": {
		label: "어드바이저 사용",
		description: "두 번째 모델('advisor' 역할에 할당)을 붙여 매 턴을 수동적으로 검토하고 주석을 주입해요.",
	},
	"prewalk.enabled": {
		label: "사전 탐색 사용",
		description:
			"현재 모델로 시작한 뒤, 계획 프롬프트의 할 일 목록이 만들어지고 첫 편집/쓰기가 일어날 때 빠르고 저렴한 모델(기본 'smol' 역할)로 전환해요. 강한 모델이 계획을 세우고 할 일을 등록해 구현을 시작한 다음 핸드오프해요. --prewalk / --no-prewalk로 세션별로 덮어쓸 수 있어요.",
	},
	"prewalk.auto": {
		label: "자동 사전 탐색",
		description:
			"'judge' 역할로 정해진 네이티브 판정 모델에게 새 최상위 작업마다 어려운 추론이 앞쪽에 몰려 있는지 물어요. 네이티브 판정 모델이 없으면 아무것도 분류하지 않아요. 사전 탐색 사용 설정과는 따로 동작해요.",
	},
	"prewalk.autoTarget": {
		label: "자동 사전 탐색 대상",
		description: "자동 사전 탐색이 첫 편집/쓰기 때 넘겨줄 모델이나 역할이에요(기본 '@smol').",
	},
	"prewalk.from": {
		label: "사전 탐색 계획 모델",
		description: "/prewalk restart가 계획하러 돌아갈 모델이나 역할이에요(기본 '@default').",
	},
	"prewalk.into": {
		label: "사전 탐색 대상",
		description:
			"첫 편집/쓰기 때 사전 탐색이 넘겨줄 모델이나 역할이에요(기본 '@smol'). /prewalk, /prewalk restart, 사전 탐색 사용, --prewalk에 쓰여요. 자동 사전 탐색은 따로 정한 대상을 써요.",
	},
	// 17.3.0에서 전역 advisor.subagents가 제거됨(task.agentAdvisor로 이전).
	"task.agentAdvisor": {
		label: "서브에이전트 어드바이저(에이전트별)",
		description:
			'에이전트 이름별 어드바이저 모델 설정(제거된 advisor.subagents 대체). 예: { task: "on" }은 task 서브에이전트에 기본 어드바이저를 켜요.',
	},
	"advisor.syncBacklog": {
		label: "어드바이저 동기화 백로그",
		description:
			"어드바이저가 이 턴 수만큼 뒤처지면 메인 에이전트를 최대 30초 멈춰요. Off는 따라잡기 지연을 끄는 설정이에요.",
	},
	"advisor.immuneTurns": {
		label: "어드바이저 면제 턴 수",
		description:
			"어드바이저의 우려나 차단으로 한 번 중단된 뒤, 이 수만큼의 메인 턴 동안은 이후 우려/차단을 중단 없이 전달해요.",
	},
	modelRoleStorage: {
		label: "모델 역할 저장 위치",
		description: "역할별 모델을 변경할 때 적용할 범위를 정해요.",
	},
	"images.describeForTextModels": {
		label: "텍스트 전용 모델용 이미지 설명",
		description:
			"비전을 지원하지 않는 모델에 이미지를 첨부하면 버리지 않고 local://에 저장한 뒤 비전 모델의 설명을 주입해요",
	},
	"images.urls.enabled": {
		label: "이미지를 URL로 전송",
		description:
			"설정된 백엔드로 이미지를 게시하고, URL을 가져올 수 있는 프로바이더에는 짧은 링크를 보내요. 모든 백엔드가 실패하면 인라인 이미지로 자동 폴백해요",
	},
	"images.urls.backends": { label: "이미지 URL 백엔드", description: "이미지 게시 시 순서대로 시도할 대상이에요" },
	"images.urls.options": { label: "이미지 URL 백엔드 옵션", description: "각 게시 백엔드에서 사용할 JSON 옵션이에요" },
	"images.urls.credentials": {
		label: "이미지 URL 백엔드 자격 증명",
		description: "각 게시 백엔드에서 사용할 자격 증명. UI에서 값은 숨겨져요",
	},
	"images.urls.command": { label: "이미지 업로드 명령", description: "command 백엔드가 사용할 argv 템플릿이에요" },
	"images.urls.publicBaseUrl": {
		label: "이미지 공개 URL",
		description: "이미지 프록시 서비스의 외부 접근 가능한 기본 URL예요",
	},
	"images.urls.ttlHours": {
		label: "이미지 URL 유효 기간",
		description: "이미지 링크의 유효 시간(시간 단위). 0이면 broker가 실행되는 동안 계속 유효해요",
	},
	"images.urls.bindHost": {
		label: "이미지 서비스 바인드 주소",
		description: "이미지 blob 서비스가 수신할 호스트 주소예요",
	},
	"images.urls.sshTarget": {
		label: "이미지 SSH 대상",
		description: "SSH 리버스 포워딩을 설정할 user@host 대상이에요",
	},
	"images.urls.sshRemotePort": {
		label: "이미지 SSH 원격 포트",
		description: "SSH 리버스 포워딩에 사용할 원격 수신 포트예요",
	},
	defaultThinkingLevel: { label: "사고 수준", description: "사고를 지원하는 모델의 사고 깊이예요" },
	hideThinkingBlock: { label: "사고 블록 숨기기", description: "어시스턴트 응답에서 사고 블록을 숨겨요" },
	proseOnlyThinking: { label: "산문 전용 사고", description: "사고 요약에서 코드 블록을 생략하고 줄임표로 대체해요" },
	omitThinking: {
		label: "사고 요약 생략",
		description: "상위 프로바이더에 응답에서 사고 요약을 완전히 생략하도록 지시해요(지원되는 경우)",
	},
	"model.loopGuard.enabled": {
		label: "루프 가드",
		description: "모델 사고 과정과 산문 출력에서 스트리밍 루프를 자동으로 감지해요",
	},
	"model.loopGuard.checkAssistantContent": {
		label: "루프 가드 산문 검사",
		description: "사고 로그뿐 아니라 어시스턴트 산문 메시지에도 루프 가드를 적용해요",
	},
	"model.loopGuard.toolCallReminder": {
		label: "루프 가드 도구 호출 알림",
		description:
			"Gemini 사고 스트림이 도구를 호출하지 않고 계획 제목만 연달아 출력하면 중단하고 도구 호출을 요구하는 알림을 주입해요(루프 가드 활성화 필요)",
	},
	"model.toolCallLoopGuard.enabled": {
		label: "도구 호출 루프 가드",
		description: "여러 턴에 걸친 연속된 동일 도구 호출을 감지하고 교정 안내를 주입해요",
	},
	"model.toolCallLoopGuard.threshold": {
		label: "도구 호출 루프 임계값",
		description: "교정 안내를 주입하기 위한 연속 동일 도구 호출 횟수예요",
	},
	"model.toolCallLoopGuard.exemptTools": {
		label: "루프 가드 예외 도구",
		description: "여러 턴 루프 가드를 발동하지 않고 연속 반복이 허용되는 도구 이름이에요",
	},
	inlineToolDescriptors: {
		label: "인라인 도구 설명자",
		description:
			"시스템 프롬프트에 전체 도구 설명자를 렌더링하고 프로바이더 도구 스키마에서 최상위/중첩 설명을 제거해 설명 텍스트를 한 번만 보내요. Auto는 Gemini 모델에서 켜고 다른 모델에서는 꺼요",
	},
	includeModelInPrompt: {
		label: "프롬프트에 모델 포함",
		description: "시스템 프롬프트에 현재 모델 식별자를 노출해 에이전트가 어떤 모델을 쓰는지 알 수 있게 해요",
	},
	includeWorkspaceTree: {
		label: "프로젝트 트리 포함",
		description:
			"시스템 프롬프트에 프로젝트 폴더 트리를 렌더링해요. 경고: 파일이 바뀌면 세션 간 프롬프트 캐시가 깨질 수 있어요.",
	},
	encourageEdits: {
		label: "edit 도구 사용 강제",
		description: "파일 수정에 edit 도구를 쓰게 하고 sed/perl/python으로 고치는 것을 막아요",
	},
	skillful: {
		label: "프롬프트에 스킬 나열",
		description:
			"시스템 프롬프트에 사용 가능한 스킬을 나열해요. 끄면 컨텍스트를 절약할 수 있고 /skillful로 세션별 전환이 가능해요",
	},
	personality: { label: "성격", description: "시스템 프롬프트의 성격 블록에 렌더링되는 소통 스타일이에요" },
	temperature: { label: "온도", description: "샘플링 온도예요(0 = 결정적, 1 = 창의적, -1 = 프로바이더 기본값)" },
	topP: { label: "Top P", description: "누클리어스 샘플링 컷오프예요(0-1, -1 = 프로바이더 기본값)" },
	topK: { label: "Top K", description: "확률 상위 K개 토큰에서 샘플링이에요(-1 = 프로바이더 기본값)" },
	minP: { label: "Min P", description: "최소 확률 임계값이에요(0-1, -1 = 프로바이더 기본값)" },
	presencePenalty: {
		label: "존재 페널티",
		description: "이미 등장한 토큰 도입에 대한 페널티예요(-1 = 프로바이더 기본값)",
	},
	repetitionPenalty: { label: "반복 페널티", description: "반복 토큰에 대한 페널티예요(-1 = 프로바이더 기본값)" },
	textVerbosity: {
		label: "텍스트 상세도",
		description: "OpenAI Responses와 Codex의 응답 상세도예요(low, medium, high)",
	},
	"tier.openai": {
		label: "서비스 티어 — OpenAI",
		description:
			"OpenAI / OpenAI-Codex 요청과 OpenRouter로 라우팅되는 OpenAI 계열 모델의 처리 티어(none = 보내지 않음). `service_tier`로 전송돼요.",
	},
	"tier.anthropic": {
		label: "서비스 티어 — Anthropic",
		description:
			'Claude 요청의 처리 티어예요. `priority`는 지원되는 Anthropic 직접 연결 모델에서 빠른 모드(`speed: "fast"`)를 구현해요. Bedrock/Vertex Claude와 OpenRouter 경유 시에는 무시돼요.',
	},
	"tier.google": {
		label: "서비스 티어 — Google",
		description:
			"Gemini(Google AI Studio + Vertex) 요청과 OpenRouter로 라우팅되는 Google 계열 모델의 처리 티어(none = 보내지 않음). 최상위 `serviceTier` 필드로 전송돼요.",
	},
	"tier.subagent": {
		label: "서비스 티어 — 서브에이전트",
		description:
			"생성된 task/eval 서브에이전트의 서비스 티어예요. Inherit = 메인 에이전트의 현재 벤더별 티어를 따름(/fast에 따라 변경). 특정 값을 고르면 서브에이전트 모델의 벤더에 적용돼요.",
	},
	"tier.advisor": {
		label: "서비스 티어 — 어드바이저",
		description:
			"어드바이저 모델의 서비스 티어예요. None = 표준 처리, Inherit = 메인 에이전트의 현재 벤더별 티어를 따름. 특정 값을 고르면 어드바이저 모델의 벤더에 적용돼요.",
	},
	"retry.maxRetries": { label: "재시도 횟수", description: "API 오류 시 최대 재시도 횟수예요" },
	"retry.maxDelayMs": {
		label: "최대 재시도 지연",
		description:
			"재시도 사이 최대 대기 시간(ms)이에요. 프로바이더가 이보다 긴 대기를 요구하고 다른 계정이나 대체 모델로도 바꾸지 못하면 대기하지 않고 바로 실패해요(예: Anthropic의 최대 3시간 속도 제한 창).",
	},
	"retry.modelFallback": {
		label: "대체 모델 사용",
		description: "재시도 복구 때 설정된 대체 모델로 바꿀 수 있게 해요",
	},
	"retry.waitForUsageReset": {
		label: "사용량 리셋 대기",
		description:
			"프로바이더가 명확한 사용량 리셋 시각을 알려 주면 최대 재시도 지연을 넘더라도 리셋 후 재시도해요. 대기는 언제든 중단할 수 있고, 서브에이전트도 함께 대기해요.",
	},
	"retry.usageAwareFallback": {
		label: "사용량 인식 대체 모델",
		description:
			"신뢰할 수 있는 코딩 요금제 사용량 보고를 활용해, 사용량 하드 한도에 닿기 전에 같은 프로바이더 계정을 우선 선택하고 그다음 설정된 대체 모델을 써요. 일반 API 키는 대상이 아니에요.",
	},
	"retry.usageReservePct": {
		label: "예비 여유분",
		description:
			"남은 사용량이 이 비율 아래로 떨어지면 코딩 요금제 모델을 한도 근접으로 간주해요. 사용량을 모르거나 매핑되지 않으면 기본 모델을 유지해요.",
	},
	"retry.usageReservePolicy": {
		label: "예비 정책",
		description: "같은 프로바이더의 모든 코딩 요금제 계정이 예비 여유분에 들어갔을 때의 처리 방식이에요.",
	},
	"retry.fallbackChains": {
		label: "대체 모델 순서",
		description:
			'모델 역할, 모델 선택자("provider/model-id") 또는 프로바이더 와일드카드("provider/*")를 순서가 있는 대체 모델 선택자 목록에 매핑하는 JSON 객체예요. 예: {"default":["openai/gpt-4o-mini"],"google-antigravity/*":["google/*","google-vertex/*"]}. 모델 대상 키는 역할과 무관하게 해당 모델/프로바이더가 활성일 때 적용되고, "provider/*" 항목은 실패한 모델의 id를 유지한 채 프로바이더만 바꿔요. id 접두사가 붙은 와일드카드("openrouter/google/*")는 실패한 모델의 순수 id에 접두사를 다시 붙이며(google-antigravity/gemini-x -> openrouter/google/gemini-x), 키로 쓰면 해당 프로바이더의 그 접두사 아래 id에만 일치해요.',
	},
	"retry.fallbackRevertPolicy": {
		label: "대체 모델에서 돌아오는 때",
		description: "대체 모델로 바꾼 뒤 언제 원래 모델로 돌아갈지예요",
	},
	"providers.anthropic.serverSideFallback": {
		label: "Anthropic 서버 측 폴백(Fable 5)",
		description:
			"Claude Fable 5 / Mythos 5 요청이 Anthropic 안전 분류기에 막히면 서버 측에서 Claude Opus 4.8로 재시도해요(Anthropic `server-side-fallback-2026-06-01` 베타). 직접 켜야 하며, 꺼 두면 모든 요청이 폴백 이전 동작을 유지해요.",
	},
	"providers.autoThinkingMaxEffort": {
		label: "자동 사고 최대 강도",
		description:
			"`auto` 분류기가 선택할 수 있는 최고 강도예요. `xhigh`는 분류기를 최고 단계보다 한 단계 낮게 제한해 명시적인 `ultrathink`만 `max`에 도달하게 해요. `max`는 분류기가 이례적이라고 판단한 턴을 해당 단계를 제공하는 모델에서 최고 단계로 과금할 수 있게 해요.",
	},

	// ── interaction ─────────────────────────────────────────────────────────
	autoResume: { label: "자동 재개", description: "현재 폴더의 가장 최근 세션을 자동으로 재개해요" },
	"power.sleepPrevention": {
		label: "잠자기 방지",
		description:
			"에이전트가 턴을 실행하는 동안 시스템이 잠자기에 들지 않게 해요. 유휴 세션이나 백그라운드 작업을 기다리는 세션은 잠자기를 막지 않아요. 각 단계는 누적되어 하위 단계의 플래그를 모두 포함해요.",
	},
	"session.warnCost": { label: "비용 경고 기준(USD)" },
	"session.maxCost": { label: "비용 상한(USD)" },
	"git.enabled": {
		label: "Git 연동 사용",
		description: "TUI에 git 브랜치, 상태, PR 정보를 표시하고 저장소 메타데이터를 감시해요.",
	},
	steeringMode: { label: "추가 지시 모드", description: "에이전트 실행 중 대기열 메시지 처리 방식이에요" },
	followUpMode: { label: "후속 모드", description: "턴이 끝난 뒤 후속 메시지를 내보내는 방식이에요" },
	interruptMode: { label: "중단 모드", description: "추가 지시 메시지가 도구 실행을 중단하는 시점이에요" },
	"loop.mode": { label: "루프 모드", description: "/loop 반복 사이, 프롬프트를 다시 제출하기 전에 수행할 동작이에요" },
	doubleEscapeAction: {
		label: "Escape 두 번 동작",
		description: "에디터가 비어 있을 때 Escape를 두 번 누르면 실행할 동작이에요",
	},
	treeFilterMode: { label: "세션 트리 필터", description: "세션 트리를 열 때의 기본 필터 모드예요" },
	autocompleteMaxVisible: {
		label: "자동 완성 항목 수",
		description: "자동 완성 드롭다운에 보이는 최대 항목 수예요(3-20)",
	},
	emojiAutocomplete: {
		label: "이모지 자동 완성",
		description: "`:name:` 단축 코드로 이모지를 제안하고 `:D`나 `:-)` 같은 텍스트 이모티콘을 펼쳐요",
	},
	"paste.largeMenuThreshold": {
		label: "대용량 붙여넣기 메뉴",
		description:
			"이 줄 수 이상을 붙여넣으면 코드 블록이나 XML 태그로 감싸거나 파일로 저장할 수 있는 메뉴가 열려요. 0으로 설정하면 메뉴가 꺼지고 긴 내용은 여전히 칩으로 접혀요.",
	},
	"startup.quiet": { label: "조용한 시작", description: "환영 화면과 시작 상태 메시지를 건너뛰어요" },
	"startup.showSplash": {
		label: "스플래시 화면 표시",
		description:
			"일반 대화형 시작 시 설정을 다시 실행하지 않고 전체 애니메이션 설정 화면을 보여 줘요. 조용한 시작에서는 계속 숨겨져요.",
	},
	"startup.setupWizard": {
		label: "설정 마법사",
		description: "설정 버전마다 새로 추가된 온보딩 단계를 한 번씩 표시해요",
	},
	"startup.checkUpdate": { label: "업데이트 확인", description: "시작할 때 omp 업데이트를 확인해요" },
	"marketplace.autoUpdate": {
		label: "플러그인 마켓플레이스 자동 업데이트",
		description: "시작할 때 플러그인 업데이트를 확인해요",
	},
	"startup.changelogMode": {
		label: "시작 시 변경 로그",
		description: "업데이트 노트를 요약, 전체 내용으로 시작하거나 숨길지 선택해요",
	},
	"magicKeywords.enabled": {
		label: "매직 키워드",
		description: "단독으로 쓴 ultrathink, orchestrate, workflowz 키워드에 숨은 프롬프트를 붙여요",
	},
	"magicKeywords.ultrathink": {
		label: "Ultrathink 키워드",
		description: "단독 ultrathink가 최대 자동 사고를 요청하고 숨은 프롬프트를 붙일 수 있게 해요",
	},
	"magicKeywords.orchestrate": {
		label: "Orchestrate 키워드",
		description: "단독 orchestrate가 숨은 멀티 에이전트 오케스트레이션 프롬프트를 붙일 수 있게 해요",
	},
	"magicKeywords.workflow": {
		label: "Workflow 키워드",
		description: "단독 workflowz가 숨은 eval 워크플로 프롬프트를 붙일 수 있게 해요",
	},
	"magicKeywords.jevify": {
		label: "Jevify 키워드",
		description: "단독으로 쓴 jevify가 숨겨진 일괄 판정 분류 안내를 덧붙이도록 해요.",
	},
	"ask.timeout": {
		label: "질문 타임아웃",
		description: "이 초가 지나면 추천 질문 옵션을 자동 선택해요(0이면 사용 안 함)",
	},
	"recap.enabled": {
		label: "유휴 요약",
		description: "터미널이 한동안 유휴 상태면 현재 진행 상황을 짧게 정리한 LLM 요약을 생성해요",
	},
	"recap.idleSeconds": { label: "유휴 요약 지연", description: "요약을 표시하기 전 유휴 대기 시간이에요(초)" },
	"collab.relayUrl": { label: "릴레이 URL", description: "/collab이 사용할 릴레이예요(wss://host[:port])" },
	"collab.webUrl": {
		label: "웹 UI URL",
		description:
			"/collab 링크에 사용할 브라우저 UI. 비워 두면 collab.relayUrl에서 유도해요. 명시적 http://는 localhost만 허용돼요",
	},
	"collab.displayName": {
		label: "표시 이름",
		description: "다른 협업 참여자에게 보이는 이름이에요(기본값: OS 사용자 이름)",
	},
	"share.serverUrl": {
		label: "공유 서버",
		description:
			"/share가 사용할 공유 보기/업로드 기본 주소예요(암호화된 blob 업로드 + 뷰어, 링크 형식 <base>/<id>#<key>)",
	},
	"share.store": { label: "공유 저장소", description: "/share가 암호화된 세션 blob을 업로드할 위치예요" },
	"share.redactSecrets": {
		label: "공유 시 비밀 정보 가리기",
		description: "업로드 전에 /share 스냅샷에 비밀 정보 난독화기를 실행해요(secrets.* 설정 사용)",
	},
	"stt.enabled": { label: "음성 인식", description: "마이크 음성을 텍스트로 변환해 입력해요" },
	"stt.submitTrigger": {
		label: "음성 받아쓰기 제출 트리거",
		description:
			'음성 받아쓰기를 자동 제출할 시점을 선택해요: 안 함, 키를 뗄 때(2단어 이상), 키를 떼고 문장이 끝났을 때, "제출"이라고 말할 때.',
	},
	"tools.approval": {
		label: "도구 승인 정책",
		description:
			"도구별 승인 정책이에요. 'allow'는 자동 승인, 'prompt'는 확인 요청, 'deny'는 차단이에요. 이 설정은 어떤 승인 모드에서도 적용돼요.",
	},
	"tools.restrictedFolders": {
		label: "제한 폴더",
		description:
			'승인 모드나 기억된 허용과 관계없이 읽기, 쓰기, 편집, 검색, 명령 실행마다 명시적 승인이 필요한 폴더예요. 해당 폴더와 그 아래 전체가 제한되고, 명령은 실행되는 폴더로 판단해요. 경로 JSON 목록으로 입력해요(예: ["~/secrets"]).',
	},
	"tools.approvalMode": {
		label: "도구 승인",
		description:
			"도구 호출의 기본 승인 방식이에요. '항상 묻기'는 읽기 전용 도구만 자동 승인해요. '묻고 기억하기'는 파일을 읽기 전에도 묻고, 허용한 파일이나 폴더를 기억해요. '쓰기'는 읽기와 프로젝트 쓰기 도구를 자동 승인해요. 'Yolo'는 모든 단계를 자동 승인하지만, 사용자 정책이 있으면 확인하거나 차단해요.",
	},
	"features.unexpectedStopDetection": {
		label: "예기치 않은 중단 감지",
		description:
			"어시스턴트가 계속하겠다고 해 놓고 도구 호출 없이 멈추는 경우를 작은 모델로 감지해 자동으로 계속하도록 요청해요.",
	},
	"features.yieldToAsk": {
		label: "확인이나 선택이 필요할 때 질문 양식 열기",
		description: "어시스턴트가 답변에서 확인이나 선택을 요청하고 멈추면 턴을 마치기 전에 질문 양식을 열어요.",
	},

	// ── context ─────────────────────────────────────────────────────────────
	"workspace.additionalDirectories": {
		label: "추가 프로젝트 폴더",
		description:
			"모든 세션의 프로젝트에 추가 루트로 넣을 폴더예요(멀티 루트). /add-dir와 /remove-dir로 실시간 관리할 수 있어요. 경로는 cwd 기준으로 해석되며 절대 경로를 권장해요. 에이전트는 이 루트들의 존재를 알고 read/grep/glob을 사용할 수 있어요.",
	},
	"contextPromotion.enabled": {
		label: "컨텍스트 자동 승격",
		description: "컨텍스트가 넘치면 압축하는 대신 더 큰 컨텍스트 모델로 승격해요",
	},
	extendedContext: {
		label: "확장 컨텍스트",
		description:
			"지원하는 모델에서 더 큰 컨텍스트 창을 사용해요. 비용이 늘 수 있으며, 끄면 기본 또는 표준 과금 창을 사용해요.",
	},
	"compaction.enabled": { label: "자동 압축", description: "컨텍스트가 너무 커지면 자동으로 압축해요" },
	"compaction.snapcompactReminder": {
		label: "SnapCompact 압축 후 이전 기록 안내",
		description:
			"SnapCompact로 압축한 뒤 모델에 history://current/archive에서 이전 도구 호출과 결과를 검색하고 읽을 수 있다고 알려요.",
	},
	"compaction.midTurnEnabled": {
		label: "턴 중 압축",
		description: "다음 프로바이더 요청 전에 안전한 턴 중 도구 루프 경계에서 임계값을 확인해요",
	},
	"compaction.methodOrder": {
		label: "압축 방법 순서",
		description:
			"자동 컨텍스트 관리 시 이 순서대로 시도해요. 현재 방법을 쓸 수 없거나 실패하면 다음 방법으로 넘어가요.",
	},
	"compaction.thresholdPercent": {
		label: "압축 임계값",
		description: "컨텍스트 관리의 비율 임계값. Default로 설정하면 기존 예약량 기반 동작을 사용해요",
	},
	"compaction.thresholdTokens": {
		label: "압축 토큰 한도",
		description: "컨텍스트 관리의 고정 토큰 한도. 설정하면 비율 임계값보다 우선해요",
	},
	"compaction.handoffSaveToDisk": {
		label: "핸드오프 문서 저장",
		description: "자동 핸드오프 과정에서 생성된 핸드오프 문서를 markdown 파일로 저장해요",
	},
	"compaction.remoteStreamingV2Enabled": {
		label: "원격 압축 V2",
		description: "호환되는 원격 압축 모델에 Responses 스트리밍 압축을 사용해요",
	},
	"compaction.asyncEnabled": {
		label: "비동기 압축",
		description:
			"임계값에 가까워지면 백그라운드에서 압축 결과를 미리 만들고, 임계값에 도달하면 바로 현재 세션에 적용해요.",
	},
	"compaction.idleEnabled": {
		label: "유휴 압축",
		description: "토큰 수가 임계값을 넘으면 유휴 시간에 컨텍스트를 압축해요",
	},
	"compaction.idleThresholdTokens": { label: "유휴 압축 임계값", description: "유휴 압축을 발동하는 토큰 수예요" },
	"compaction.idleTimeoutSeconds": {
		label: "유휴 압축 지연",
		description: "압축을 시작하기 전 유휴 대기 시간이에요(초)",
	},
	"compaction.supersedeReads": {
		label: "오래된 읽기 대체",
		description: "같은 파일을 다시 읽으면 이전 읽기 결과를 정리해요(캐시 인식, 매 턴 실행)",
	},
	"compaction.dropUseless": {
		label: "쓸모없는 결과 생략",
		description:
			"도구 결과가 소비된 뒤 컨텍스트에 쓸모없다고 표시된 결과(일치 없음, 대기 타임아웃)를 정리해요(캐시 인식)",
	},
	"snapcompact.systemPrompt": {
		label: "Snapcompact 시스템 프롬프트",
		description:
			"실험적: 선택한 시스템 프롬프트 텍스트를 고밀도 PNG 이미지로 렌더링해 첫 사용자 메시지에 첨부해요(비전 모델 전용). 토큰을 아끼지만 이미지화된 텍스트는 프롬프트 캐시를 잃어요.",
	},
	"snapcompact.toolResults": {
		label: "Snapcompact 도구 결과",
		description:
			"실험적: 큰 과거 도구 결과를 텍스트 대신 고밀도 PNG 이미지로 렌더링해요(비전 모델 전용). 누적된 읽기/검색 출력의 토큰을 절약해요.",
	},
	"tools.format": {
		label: "도구 호출 모드",
		description:
			"도구를 모델에 노출하는 방식을 제어해요. Auto는 프로바이더 네이티브 도구 호출을 쓰되, 선택한 모델이 미지원으로 표시되어 있으면 GLM 자체 방언으로 폴백해요. Native는 프로바이더 네이티브 도구를 강제하고, 다른 값은 지정한 자체 방언을 강제해요. 세션 시작 시 적용돼요.",
	},
	"snapcompact.shape": {
		label: "Snapcompact 형태",
		description:
			"snapcompact가 텍스트를 찍을 프레임 형태(압축 아카이브와 인라인 이미지화). Auto는 현재 모델에 맞춰진 형태를 골라요.",
	},
	"branchSummary.enabled": { label: "브랜치 요약", description: "브랜치를 떠날 때 요약 생성을 제안해요" },
	"ttsr.enabled": {
		label: "TTSR",
		description: "출력이 규칙 패턴과 일치하면 에이전트 스트리밍을 중단해요(Time-Traveling Stream Rules)",
	},
	"ttsr.contextMode": { label: "TTSR 컨텍스트 모드", description: "TTSR이 발동했을 때 부분 출력 처리 방식이에요" },
	"ttsr.interruptMode": {
		label: "TTSR 중단 모드",
		description: "스트림 중 바로 중단할지, 완료 후 경고를 주입할지예요",
	},
	"ttsr.repeatMode": {
		label: "TTSR 반복 모드",
		description: "규칙을 다시 발동하는 방식이에요(세션당 한 번 또는 일정 메시지 간격 후)",
	},
	"ttsr.repeatGap": { label: "TTSR 반복 간격", description: "규칙이 다시 발동하기 전에 필요한 메시지 수예요" },
	"ttsr.builtinRules": {
		label: "내장 규칙",
		description: "에이전트에 포함된 기본 규칙을 불러와요(ttsr.disabledRules로 개별 재정의 가능)",
	},
	"ttsr.disabledRules": {
		label: "비활성 규칙",
		description: "완전히 무시할 규칙 이름이에요(내장 기본 규칙과 직접 만든 규칙 모두 적용)",
	},
	"ttsr.judge": {
		label: "판정 규칙",
		description:
			"완료된 응답, 사고 과정, 도구 호출에 대해 judge 모델 역할에 각 `question` 규칙을 물어보고, yes이면 규칙을 경고로 주입해요.",
	},

	// ── files ───────────────────────────────────────────────────────────────
	"edit.mode": { label: "편집 모드", description: "편집 도구 변형을 선택해요(replace, patch, hashline, apply_patch)" },
	"edit.fuzzyMatch": { label: "퍼지 매칭", description: "공백 차이에 대해 신뢰도 높은 퍼지 매칭을 허용해요" },
	"edit.fuzzyThreshold": { label: "퍼지 매칭 임계값", description: "퍼지 매칭을 허용할 유사도 임계값이에요(0-1)" },
	"edit.streamingAbort": {
		label: "미리보기 실패 시 중단",
		description: "패치 미리보기가 실패하면 스트리밍 편집 도구 호출을 중단해요",
	},
	"edit.recoverInlineEdits": {
		label: "인라인 편집 내용 복구",
		description:
			"텍스트 도구 호출을 허용한 모델이 답변에 쓴 편집 내용을 edit 도구로 실행해요. 모델이 인용한 편집 내용도 실행될 수 있어요.",
	},
	"edit.blockAutoGenerated": {
		label: "자동 생성 파일 차단",
		description: "자동 생성된 것으로 보이는 파일(protoc, sqlc, swagger 등)의 편집을 차단해요",
	},
	"edit.enforceSeenLines": {
		label: "본 줄 가드 강제",
		description: "이전 읽기/검색에서 전체가 표시된 적 없는 줄에 고정된 편집을 거부해요",
	},
	"edit.blackbox.enabled": {
		label: "편집 파싱 회귀 기록",
		description: "편집으로 AST 파싱이 실패하면 수정 전후 소스와 호출 정보를 로컬 진단 로그에 추가해요",
	},
	readLineNumbers: { label: "줄 번호", description: "기본적으로 읽기 도구 출력 앞에 줄 번호를 추가해요" },
	"read.defaultLimit": {
		label: "기본 읽기 줄 수",
		description: "에이전트가 줄 수 제한 없이 read를 호출할 때 기본으로 반환하는 줄 수예요",
	},
	"read.renderMarkdown": {
		label: "Markdown 미리보기",
		description: "Markdown 읽기 결과를 원본 소스 대신 서식 있는 터미널 Markdown 미리보기로 렌더링해요",
	},
	"read.summarize.enabled": {
		label: "읽기 요약",
		description: "명시적 선택자 없이 read를 호출하면 구조화된 코드 요약을 반환해요",
	},
	"read.summarize.prose": {
		label: "산문 요약",
		description: "Markdown과 일반 텍스트 읽기에 구조화된 요약을 반환해요",
	},
	"read.summarize.minBodyLines": {
		label: "요약 접기 본문 줄 수",
		description: "여러 줄 함수 본문이나 리터럴이 이 줄 수를 넘어야 읽기 요약에서 접어요",
	},
	"read.summarize.minCommentLines": {
		label: "요약 접기 주석 줄 수",
		description: "여러 줄 블록 주석이 이 줄 수를 넘어야 읽기 요약에서 접어요",
	},
	"read.summarize.minTotalLines": {
		label: "요약 최소 파일 줄 수",
		description: "전체 줄 수가 이 값보다 적은 파일은 구조화 요약 없이 원문 그대로 읽어요",
	},
	"read.summarize.unfoldUntil": {
		label: "요약 펼치기 목표",
		description:
			"요약이 최소 이 줄 수만큼 보일 때까지 생략 가능한 구간을 BFS로 펼쳐요. 0이면 최외곽 생략만 유지해요.",
	},
	"read.summarize.unfoldLimit": {
		label: "요약 펼치기 상한",
		description:
			"BFS 펼치기 시 요약 크기의 하드 상한이에요. 어떤 펼치기로 보이는 줄 수가 이 값을 넘게 되면 그 펼치기는 건너뛰고(해당 구간은 접힌 채 유지) 나머지 구간을 계속 펼쳐요.",
	},
	"read.toolResultPreview": {
		label: "인라인 읽기 미리보기",
		description: "세션 기록에서 읽기 도구 결과를 요약 줄 대신 인라인으로 렌더링해요",
	},
	"lsp.enabled": {
		label: "LSP",
		description: "코드 인텔리전스(정의, 참조, 진단, 이름 변경)를 위해 lsp 도구를 사용해요",
	},
	"lsp.lazy": {
		label: "LSP 지연 시작",
		description: "세션 시작 시가 아니라 처음 사용할 때(lsp 도구 또는 일치하는 파일 형식 편집) 언어 서버를 시작해요",
	},
	"lsp.formatOnWrite": { label: "쓰기 후 포맷", description: "코드 파일을 쓴 뒤 LSP로 자동 포맷해요" },
	"lsp.diagnosticsOnWrite": { label: "쓰기 후 진단", description: "코드 파일을 쓴 뒤 LSP 진단을 반환해요" },
	"lsp.diagnosticsOnEdit": { label: "편집 후 진단", description: "코드 파일을 편집한 뒤 LSP 진단을 반환해요" },
	"lsp.requestTimeout": {
		label: "요청 제한 시간",
		description:
			"에이전트가 제한 시간을 정하지 않았을 때 언어 서버의 진단·호버 같은 응답을 기다리는 시간(초)이에요. 늦게 오는 편집 후 진단도 최소 이만큼 기다려요. 처음 켤 때 느린 서버라면 늘려 주세요. lsp 도구의 timeout 인자로 호출마다 늘리거나 줄일 수 있어요",
	},
	"lsp.diagnosticsDeduplicate": {
		label: "진단 중복 제거",
		description: "파일에서 이미 표시된 편집 후 LSP 진단은 숨기고 새로 생기거나 바뀐 것만 표시해요",
	},

	// ── shell ───────────────────────────────────────────────────────────────
	"bash.enabled": { label: "Bash", description: "shell 명령 실행을 위해 bash 도구를 사용해요" },
	"bash.allowCompoundCommands": {
		label: "복합 명령 개별 승인",
		description:
			"&&로 연결된 단순 명령마다 승인 규칙을 개별 매칭해요. 매칭되지 않은 명령은 일반 Bash 승인 정책을 따라요.",
	},
	"bash.autoBackground.enabled": {
		label: "Bash 자동 백그라운드",
		description: "오래 실행되는 bash 명령을 자동으로 백그라운드로 보내고 나중에 결과를 전달해요",
	},
	"bash.reapBackground": {
		label: "백그라운드 프로세스 정리",
		description:
			"에이전트가 멈추면 Bash에서 cmd & 또는 nohup으로 남겨 둔 프로세스를 알려줘요. 세션이 끝나면 &로 실행한 프로세스 중 서비스로 등록하지 않은 것을 종료해요. RPC 모드에서는 꺼져 있어요.",
	},
	"bash.patterns": {
		label: "Bash 승인 패턴",
		description:
			"순서가 있는 bash 명령 승인 규칙이에요. 각 항목에 match와 approval 필드가 있고 '*' 와일드카드만 지원해요.",
	},
	"bashInterceptor.enabled": { label: "Bash 인터셉터", description: "전용 도구가 있는 shell 명령을 차단해요" },
	"bash.direnv": {
		label: "direnv 자동 로드",
		description:
			"저장소의 direnv/devenv `.envrc`를 bash 세션에 자동으로 불러와 수동 `direnv exec` 없이 devenv 도구와 환경 변수를 쓸 수 있게 해요. direnv 허용 목록을 따르며, `direnv allow`되지 않은 `.envrc`는 절대 실행하지 않아요",
	},
	"bash.direnvLoadTimeoutMs": {
		label: "direnv 로드 타임아웃(ms)",
		description:
			"첫 `direnv export`의 최대 대기 시간(콜드 스타트 devenv shell은 느릴 수 있음). 시간이 초과되면 세션은 direnv 환경 없이 실행돼요",
	},
	"shellMinimizer.enabled": {
		label: "셸 출력 압축",
		description: "에이전트에 반환하기 전에 장황한 shell 출력(git, npm, cargo 등)을 압축해요",
	},
	"shellMinimizer.sourceOutlineLevel": {
		label: "셸 압축 소스 개요",
		description: "소스 파일을 cat/read할 때 쓰는 소스 개요 모드예요(default 또는 aggressive)",
	},
	"eval.py": { label: "Python Eval 백엔드", description: "eval 도구가 Python 셀을 IPython 커널로 보내도록 허용해요" },
	"eval.js": {
		label: "JavaScript Eval 백엔드",
		description: "eval 도구가 JavaScript 셀을 프로세스 내 런타임으로 보내도록 허용해요",
	},
	"eval.tools.enabled": {
		label: "Eval 정의 도구",
		description: "eval 셀이 task, agent(), workpool() 서브에이전트가 호출할 수 있는 도구를 정의하도록 허용해요",
	},
	"eval.workpool.freshAgents": {
		label: "Workpool에 새 에이전트 사용",
		description: "workpool 항목마다 새 서브에이전트를 시작하고 worker 재사용이나 대기 항목 일괄 처리를 하지 않아요",
	},
	"python.kernelMode": {
		label: "Python 커널 모드",
		description: "eval 호출 사이에 IPython 커널을 유지하거나 매번 새로 시작해요",
	},
	"python.interpreter": {
		label: "Python 인터프리터",
		description: "정확한 Python 실행 파일을 가리키는 선택적 경로예요. 설정하면 Python 런타임 자동 탐지를 건너뛰어요.",
	},

	// ── tools ───────────────────────────────────────────────────────────────
	"tools.artifactSpillThreshold": {
		label: "아티팩트 분리 임계값(KB)",
		description: "이 크기를 넘는 도구 출력은 artifact로 저장하고 끝부분만 인라인으로 유지해요",
	},
	"tools.artifactTailBytes": {
		label: "아티팩트 끝부분 크기(KB)",
		description: "출력이 artifact로 분리될 때 인라인으로 유지할 끝부분 분량이에요",
	},
	"tools.artifactHeadBytes": {
		label: "아티팩트 앞부분 크기(KB)",
		description:
			"출력이 artifact로 분리될 때 끝부분과 함께 인라인으로 유지할 앞부분 분량(중간 생략)이에요. 0이면 끄고 끝부분만 유지해요.",
	},
	"tools.outputMaxColumns": {
		label: "출력 열 제한",
		description:
			"스트리밍 도구 출력(bash, python, js eval)과 `read`의 줄당 바이트 제한이에요. 이 너비를 넘는 줄은 줄임표로 잘리고, 다음 줄바꿈까지 남은 바이트는 버려져요. 0이면 사용 안 함이에요.",
	},
	"tools.artifactTailLines": {
		label: "아티팩트 끝부분 줄 수",
		description: "출력이 artifact로 분리될 때 인라인으로 유지할 최대 끝부분 줄 수예요",
	},
	"todo.enabled": { label: "할 일", description: "할 일을 추적하는 todo 도구를 사용해요" },
	"todo.reminders": { label: "할 일 알림", description: "에이전트가 멈추기 전에 할 일을 끝내도록 알려요" },
	"todo.remindersMax": { label: "할 일 알림 상한", description: "포기하기 전 최대 할 일 알림 횟수예요" },
	"todo.eager": { label: "할 일 자동 생성", description: "첫 메시지 후 할 일 목록 자동 생성을 유도하는 강도예요" },
	"glob.enabled": { label: "Glob", description: "glob 패턴으로 파일을 찾는 glob 도구를 사용해요" },
	"grep.enabled": { label: "Grep", description: "정규식으로 내용을 검색하는 grep 도구를 사용해요" },
	"grep.contextBefore": { label: "Grep 앞 컨텍스트", description: "각 grep 일치 앞에 표시할 컨텍스트 줄 수예요" },
	"grep.contextAfter": { label: "Grep 뒤 컨텍스트", description: "각 grep 일치 뒤에 표시할 컨텍스트 줄 수예요" },
	"astGrep.enabled": { label: "AST Grep", description: "구조적 AST 검색을 위해 ast_grep 도구를 사용해요" },
	"astEdit.enabled": { label: "AST 편집", description: "구조적 AST 재작성을 위해 ast_edit 도구를 사용해요" },
	"debug.enabled": { label: "디버그", description: "DAP 기반 디버깅을 위해 debug 도구를 사용해요" },
	"launch.enabled": {
		label: "프로세스 실행",
		description: "공유되는 장기 실행 프로젝트 프로세스를 관리하는 launch 도구를 사용해요",
	},
	"launch.persist": {
		label: "서비스 유지",
		description:
			"프로젝트의 마지막 omp 프로세스가 끝나도 그 프로젝트에서 시작한 서비스를 끄지 않아요. Momo는 직접 켜지 않는 한 꺼 둬서, 세션이 시작한 서비스가 앱보다 오래 남지 않아요",
	},
	"media.enabled": {
		label: "미디어",
		description:
			"eval에서 이미지, 음성 합성과 전사, 오디오, 동영상, 3D 메시, 원격 작업을 사용해요. 로컬 모델과 로그인한 프로바이더에 따라 사용 가능한 기능이 달라져요.",
	},
	"speechgen.enabled": {
		label: "음성 생성",
		description: "온디바이스 또는 xAI Grok Voice로 음성 파일을 합성하는 tts 도구를 사용해요",
	},
	"generate_image.enabled": {
		label: "이미지 생성",
		description: "generate_image 도구로 설명에 맞는 이미지를 만들거나 기존 이미지를 편집해요.",
	},
	"computer.enabled": {
		label: "데스크톱 제어",
		description: "스크립트로 호스트 데스크톱을 다루는 eval 프렐류드(스크린샷, 입력, 접근성)를 사용해요",
	},
	"computer.takeover": {
		label: "데스크톱 입력 전환",
		description:
			"창에 백그라운드로 입력하는 대신 실제 포인터와 키보드를 사용할 때를 정해요. Esc 키를 누르면 제어가 멈춰요.",
	},
	"computer.display": {
		label: "데스크톱 제어 디스플레이",
		description: "활성 창의 디스플레이(active), 모든 디스플레이(all), 또는 네이티브 디스플레이 id 하나예요",
	},
	"computer.maxWidth": { label: "스크린샷 최대 너비", description: "스크린샷의 최대 너비예요(픽셀)" },
	"computer.maxHeight": { label: "스크린샷 최대 높이", description: "스크린샷의 최대 높이예요(픽셀)" },
	"computer.backgroundFallback": {
		label: "백그라운드 입력 불가 시 동작",
		description:
			"창 입력의 백그라운드 경로를 쓸 수 없을 때의 동작이에요. takeover는 그 호출만 앞으로 가져와 실행한 뒤 내 앱으로 포커스를 돌려 주고(macOS, 다른 OS는 단순 전환), refuse는 거부하며 에이전트가 직접 앞으로 가져오거나 macOS 메뉴를 여는 것도 막아요",
	},
	"images.questionTimeoutMs": {
		label: "이미지 질문과 녹음 전사 제한 시간",
		description:
			"read 도구가 이미지 질문(?q=)이나 녹음 전사(:transcript)를 요청할 때 응답을 기다리는 시간(ms)이에요. 0이면 시간 제한을 꺼요.",
	},
	"checkpoint.enabled": {
		label: "체크포인트/되감기",
		description: "컨텍스트 체크포인트 관리를 위해 checkpoint와 rewind 도구를 사용해요",
	},

	"fetch.enabled": { label: "URL 읽기", description: "read 도구가 URL을 가져와 처리하도록 허용해요" },
	"vault.enabled": {
		label: "Obsidian 볼트",
		description:
			"Obsidian CLI로 Obsidian 볼트 내용을 읽고 쓰는 vault:// 내부 URL을 활성화해요. 비활성화하면 vault:// 해석이 거부되고 시스템 프롬프트의 vault:// 항목도 생략돼요.",
	},
	"github.enabled": {
		label: "GitHub CLI",
		description:
			"github 도구를 활성화해요(op 기반 디스패치로 저장소, issue, pull request, diff, 검색, checkout, push, Actions 감시 워크플로를 다뤄요)",
	},
	"github.cache.enabled": {
		label: "GitHub 뷰 캐시",
		description: "렌더링된 issue/PR 뷰 출력을 ~/.omp/cache/github-cache.db에 캐시해 반복 읽기 비용을 없애요",
	},
	"github.cache.softTtlSec": {
		label: "GitHub 캐시 소프트 TTL",
		description: "이 시간 안에는 캐시된 issue/PR 뷰를 그대로 반환해요(초, 기본 5분)",
	},
	"github.cache.hardTtlSec": {
		label: "GitHub 캐시 하드 TTL",
		description:
			"소프트 TTL이 지나면 캐시를 반환하고 백그라운드에서 갱신해요. 하드 TTL이 지나면 폐기해요(초, 기본 7일)",
	},
	"web_search.enabled": { label: "웹 검색", description: "실시간 웹 결과를 가져오는 web_search 도구를 활성화해요" },
	"security.enabled": {
		label: "보안",
		description: "omp 네이티브 보안 스캔의 계획·실행과 읽기 전용 security:// 리소스 네임스페이스를 활성화해요",
	},
	"ask.enabled": { label: "질문", description: "사용자에게 대화형으로 질문하는 ask 도구를 활성화해요" },
	"browser.enabled": {
		label: "브라우저",
		description: "스크립트 기반 Chromium 자동화(puppeteer)용 browser 도구를 활성화해요",
	},
	"browser.cdpUrl": {
		label: "브라우저 CDP URL",
		description:
			"새 브라우저를 띄우는 대신 기존 브라우저에 연결할 기본 HTTP CDP 검색 엔드포인트(예: http://127.0.0.1:9222). 도구 호출에 명시한 app.cdp_url 또는 app.path가 우선해요.",
	},
	"browser.headless": {
		label: "헤드리스 브라우저",
		description: "브라우저를 헤드리스 모드로 실행해요(비활성화하면 브라우저 창을 표시해요)",
	},
	"browser.cmux": {
		label: "cmux 브라우저",
		description:
			"cmux 소켓을 사용할 수 있으면 cmux WKWebView 화면으로 브라우저를 자동화해요. PI_BROWSER_CMUX=0 또는 PI_BROWSER_CMUX=1로 덮어쓸 수 있어요.",
	},
	"browser.screenshotDir": {
		label: "스크린샷 폴더",
		description:
			"스크린샷을 저장할 폴더예요. 설정하지 않으면 임시 파일에 저장해요. ~를 지원해요. 예: ~/Downloads, ~/Desktop, /sdcard/Download(Android)",
	},
	"tools.intentTracing": {
		label: "의도 추적",
		description: "에이전트가 각 도구 호출 전에 의도를 설명하도록 요구해요",
	},
	"out.enabled": {
		label: "작업 중 답하기",
		description:
			"에이전트가 out://에 써서 턴을 끝내지 않고 작업 중에 답할 수 있어요. 답변처럼 보여요. 지정하지 않으면 대화형 TUI에서는 켜지고 print, RPC, ACP에서는 꺼져요",
	},
	"extensionRenderers.assistantText": {
		label: "확장의 답변 렌더러",
		description:
			"확장이 에이전트 답변을 그리는 방식을 바꾸고, 답변을 제자리에서 다시 그리고, 자기 링크의 클릭을 받을 수 있어요. 세션, 내보내기, 모델 컨텍스트에는 답변이 쓴 그대로 남아요",
	},
	"tools.abortOnFabricatedResult": {
		label: "조작된 도구 결과 시 중단",
		description:
			"인밴드 도구 호출을 쓸 때 모델이 턴 중에 도구 결과를 지어내기 시작하면 즉시 중단해요. 비활성화하면 생성을 마치게 한 뒤 지어낸 후속 내용을 버려요.",
	},
	"tools.maxTimeout": {
		label: "도구 타임아웃 상한",
		description: "에이전트가 도구에 설정할 수 있는 최대 타임아웃이에요(초, 0 = 무제한)",
	},
	"async.printWake": {
		label: "작업 결과로 출력 모드 깨우기",
		description:
			"출력 모드(-p, --mode json)에서 마지막 프롬프트 뒤에도 이 실행의 백그라운드 작업이 남아 있으면 계속 실행하고, 작업 결과가 올 때마다 같은 세션에서 새 턴을 시작해요. 대기 중인 작업이나 결과가 없으면 종료해요. 끄면 프롬프트를 마친 뒤 종료하며 실행 중인 작업을 취소해요.",
	},
	"async.enabled": { label: "비동기 실행", description: "비동기 bash 명령과 백그라운드 실행을 활성화해요" },
	"async.widgets": {
		label: "실시간 작업 위젯",
		description:
			"실행 중인 백그라운드 작업마다 출력에서 만든 실시간 위젯(차트, 막대, 상태 격자)을 wait 카드, 작업 알약, 작업 시트에 그려요. `widget` 모델 역할(기본값: `smol`)이 작업마다 사양을 하나 쓰고, 이후 갱신에는 모델 호출이 더 필요 없어요",
	},
	"tools.xdev": {
		label: "xd:// 도구",
		description:
			"자주 쓰지 않는(검색 가능한) 도구를 xd:// 디바이스 URL 아래에 마운트해, 매 요청마다 스키마를 보내는 대신 read/write로 구동해요. 비활성화하면 활성화된 모든 도구를 최상위에 노출해요.",
	},
	"tools.xdevDocs": {
		label: "xd:// 프롬프트 문서",
		description:
			"마운트된 디바이스 중 어떤 문서와 스키마를 시스템 프롬프트에 인라인할지 선택해요. Built-ins는 핵심 도구를 인라인하고 MCP와 확장 도구는 필요할 때만 불러와요.",
	},
	"tools.xdevInlineDevices": {
		label: "xd:// 인라인 디바이스",
		description:
			'xd:// 프롬프트 문서가 "내장만"일 때 이름이 이 glob 패턴과 일치하는 동적 디바이스(예: mcp__context_mode_*)를 인라인해요. "목록만"에서는 이 설정을 무시해요.',
	},
	"mcp.enableProjectConfig": {
		label: "MCP 프로젝트 설정",
		description: "프로젝트 루트에서 .mcp.json/mcp.json을 불러와요",
	},
	"mcp.renderMarkdownResults": {
		label: "MCP Markdown 결과",
		description: "JSON이 아닌 MCP 텍스트 결과를 트랜스크립트에서 Markdown으로 렌더링해요",
	},
	"mcp.notifications": { label: "MCP 업데이트 주입", description: "MCP 리소스 업데이트를 에이전트 세션에 주입해요" },
	"mcp.notificationDebounceMs": {
		label: "MCP 알림 디바운스",
		description: "MCP 리소스 업데이트를 세션에 주입하기 전 디바운스 시간이에요(밀리초)",
	},
	"mcp.startupTimeoutMs": {
		label: "MCP 시작 대기 시간",
		description: "초기 MCP 도구 검색을 이 밀리초만큼 기다려요. 0이면 연결이 안정될 때까지 기다려요.",
	},
	"tasks.todoClearDelay": {
		label: "할 일 자동 삭제 지연",
		description: "완료되거나 포기한 할 일을 할 일 위젯에서 제거하기 전 지연 시간이에요",
	},
	"dev.autoqa": {
		label: "자동 QA",
		description:
			"자동 도구 문제 보고(xd://report_issue)예요. 기본으로 켜져 있고 첫 보고 때 동의를 구해요. 거부하면 다시 명시적으로 켤 때까지 보고하지 않아요",
	},
	"dev.autoqaPush.endpoint": {
		label: "자동 QA 푸시 엔드포인트",
		description: "자동 QA JSON 보고를 받을 전체 URL예요(기본 https://qa.omp.sh/v1/grievances)",
	},

	// ── tasks ───────────────────────────────────────────────────────────────
	"plan.enabled": {
		label: "계획 모드",
		description: "계획 모드를 활성화해요: 실행 전에 읽기 전용으로 탐색하고 계획해요",
	},
	"plan.defaultOnStartup": { label: "계획 모드로 시작", description: "새 세션마다 자동으로 계획 모드에 들어가요" },
	"goal.enabled": { label: "목표 모드", description: "세션별 목표 모드와 숨겨진 goal 도구를 활성화해요" },
	"goal.statusInFooter": {
		label: "하단 바에 목표 상태 표시",
		description: "상태 표시줄의 목표 표시 옆에 토큰 예산을 보여 줘요",
	},
	"goal.continuationModes": {
		label: "목표 이어가기 모드",
		description: "활성 목표가 턴 사이에 자동으로 이어갈 수 있는 실행 모드예요",
	},
	"title.refreshOnReplan": {
		label: "재계획 시 제목 갱신",
		description: "할 일 초기화로 재계획되면 생성된 세션 제목을 갱신해요. 사용자가 정한 제목은 제외해요",
	},
	"title.refreshAfterPrompts": {
		label: "프롬프트 후 제목 갱신",
		description:
			"사용자 프롬프트가 이 횟수만큼 쌓일 때마다 판정 모델에게 생성된 세션 제목이 아직 대화에 맞는지 묻고, 맞지 않으면 다시 만들어요",
	},
	"task.isolation.enabled": {
		label: "서브에이전트 격리",
		description: "체크아웃한 격리 사본에서 서브에이전트를 실행하고 완료 후 변경 사항을 통합해요",
	},
	"isolation.backend": {
		label: "격리 백엔드",
		description: "서브에이전트 격리와 워크트리 클론에 쓰는 백엔드예요",
	},
	"worktree.clone": {
		label: "현재 체크아웃을 워크트리로 클론",
		description:
			"새 워크트리는 현재 체크아웃을 copy-on-write로 클론해 node_modules, target 등 무시된 빌드 산출물을 함께 유지해요. 지원하지 않으면 일반 체크아웃으로 대체해요",
	},
	"worktree.cleanSource": {
		label: "/wt 생성 후 원본 체크아웃 정리",
		description:
			"/wt로 워크트리를 만들어 변경 사항을 옮긴 뒤 원본 체크아웃의 추적 중인 변경을 되돌리고 추적되지 않는 파일을 삭제해요",
	},
	"task.isolation.apply": {
		label: "격리 변경 사항 적용",
		description:
			"성공한 격리 서브에이전트의 변경 사항을 부모 체크아웃에 자동으로 적용해요. 비활성화하면 patch 또는 브랜치 산출물로 남겨요",
	},
	"task.isolation.merge": {
		label: "격리 병합 전략",
		description: "격리 서브에이전트 변경 사항을 통합하는 방식이에요(patch 적용 또는 브랜치 병합)",
	},
	"task.isolation.commits": {
		label: "격리 커밋 스타일",
		description: "중첩 저장소 변경의 커밋 메시지 스타일이에요(일반 또는 AI 생성)",
	},
	"worktree.base": {
		label: "워크트리 기본 폴더",
		description:
			"에이전트가 관리하는 워크트리의 기본 폴더로, 서브에이전트 격리 사본, `github` PR 체크아웃, `omp worktree` 정리가 모두 여기에 있어요. 설정하지 않으면 ~/.omp/wt를 써요. 절대 경로나 ~ 기준 경로여야 하며 상대 경로는 무시돼요. OMP_WORKTREE_DIR 환경 변수로 덮어쓸 수 있어요.",
	},
	"task.eager": { label: "서브에이전트 위임 우선", description: "일을 서브에이전트에 위임하도록 유도하는 강도예요" },
	"task.batch": {
		label: "일괄 서브에이전트 호출",
		description:
			"task 도구를 일괄 형태로 바꿔요. 한 번의 호출에 { context, tasks[] }를 담아 항목마다 서브에이전트 하나를 띄우고, 항목별로 agent(기본은 세션 생성 정책 agent)와 격리를 지정할 수 있어요. 모든 항목 앞에는 공유 컨텍스트가 붙어요. async.enabled=true이면 각 생성이 독립 백그라운드 에이전트로 실행되어 일반 idle/parked 수명 주기를 따르고, 아니면 호출이 병합된 결과를 기다리며 블록돼요. 끄면 단일 생성 스키마로 돌아가요.",
	},
	"task.enableEffort": {
		label: "서브에이전트별 강도 지정",
		description:
			"서브에이전트 생성에 선택적 effort 파라미터를 노출해 호출자가 서브에이전트별 사고 수준을 덮어쓸 수 있게 해요",
	},
	"task.perCallModel": {
		label: "호출별 모델 지정",
		description:
			"서브에이전트 호출이 provider/model-id[@upstream][:level] 형식의 정확한 선택자 하나로 모델을 고를 수 있는지 정해요. @upstream 고정은 모델 정체성의 일부이며 애그리게이터만 지원해요. 설정에서 이미 연결된 모델만 받아요. 프로젝트 설정은 이 기능을 끌 수만 있고 켤 수는 없으며, 모델을 승인하지도 못해요.",
	},
	"task.perCallModelAllow": {
		label: "호출별 모델 허용 목록",
		description:
			"정확한 선택자 `provider/model-id` 목록이에요. `@upstream`은 고정된 OpenRouter/Vercel 경로에만 붙여요(예: `openrouter/x@y`). 목록이 있으면 호출별 모델도 여기에 있어야 해요. 비어 있으면 설정이 허용하는 모든 모델을 받아요. 프로젝트 목록은 이 목록을 좁히기만 할 수 있어요.",
	},
	"task.maxConcurrency": {
		label: "최대 동시 서브에이전트 수",
		description: "동시에 실행되는 서브에이전트의 최대 수예요",
	},
	"task.enableLsp": {
		label: "서브에이전트 LSP 사용",
		description:
			"task 도구가 생성한 서브에이전트가 lsp 도구를 쓰도록 허용해요. 서브에이전트 비용을 낮추려고 기본은 꺼져 있어요. LSP 기반 위임이 추가 토큰만큼 가치 있을 때 켜세요.",
	},
	"task.maxRecursionDepth": {
		label: "서브에이전트 재귀 깊이 상한",
		description: "서브에이전트가 자기 서브에이전트를 생성할 수 있는 깊이예요",
	},
	"task.maxRuntimeMs": {
		label: "서브에이전트 실행 시간 상한",
		description:
			'서브에이전트별 실제 경과 시간 하드 제한(밀리초)이에요. 0이면 비활성화해요. 추론 계층 감시를 벗어난 프로바이더 측 스트리밍 멈춤을 막아 주며, 걸리면 "타임아웃" 사유로 서브에이전트를 정상 중단해요.',
	},
	"task.agentIdleTtlMs": {
		label: "에이전트 유휴 TTL",
		description:
			"유휴 서브에이전트를 메모리에 유지하다가 디스크로 파킹하기까지의 시간(밀리초)이에요. 파킹된 에이전트는 메시지를 받거나 재개되면 자동으로 깨어나요. 0이면 유휴 에이전트를 종료할 때까지 유지해요.",
	},
	"task.softRequestBudget": {
		label: "서브에이전트 소프트 요청 예산",
		description:
			"서브에이전트별 소프트 요청 예산(실행당 어시스턴트 요청 수)이에요. 넘으면 마무리 안내 프롬프트를 주입하고(task.softRequestBudgetNotice 참고), 예산의 1.5배에 이르면 실행을 강제로 멈추고 에이전트가 부분 결론을 제출해야 해요. 0이면 이 가드를 비활성화해요. 내장 scout/sonic 에이전트는 더 낮은 내장 상한이 있어 그보다 낮은 값만 적용돼요.",
	},
	"task.softRequestBudgetNotice": {
		label: "소프트 요청 예산 안내",
		description:
			"서브에이전트가 소프트 요청 예산을 넘으면 1.5배 강제 제출 전에 마무리하라는 안내 프롬프트를 주입해요.",
	},
	"task.maxEffort": {
		label: "서브에이전트별 사고 강도 상한",
		description:
			"task 도구로 서브에이전트를 시작하거나 다시 불러올 때 지정하거나 물려받은 사고 강도를 제한해요. 호출할 때 고른 모델은 상한 이하의 강도를 지원해야 해요. max로 설정해도 지속 모드는 제외돼요.",
	},
	"task.prewalk": {
		label: "범용 서브에이전트 사전 탐색",
		description:
			"내장 범용 `task` 서브에이전트에 사전 탐색(prewalk)을 활성화해요: 해석된 모델로 시작해 계획하고 구현을 시작한 뒤, 첫 편집/쓰기 시점에 'smol' 역할로 핸드오프해요. 에이전트별 덮어쓰기(task.agentPrewalk, /agents에서 P로 전환)와 사용자 에이전트의 `prewalk` frontmatter는 이 스위치의 영향을 받지 않아요.",
	},
	"skills.enableSkillCommands": { label: "스킬 명령", description: "스킬을 /skill:name 명령으로 등록해요" },
	"commands.enableClaudeUser": { label: "Claude 사용자 명령", description: "~/.claude/commands/에서 명령을 불러와요" },
	"commands.enableClaudeProject": {
		label: "Claude 프로젝트 명령",
		description: ".claude/commands/에서 명령을 불러와요",
	},
	"commands.enableOpencodeUser": {
		label: "OpenCode 사용자 명령",
		description: "~/.config/opencode/commands/에서 명령을 불러와요",
	},
	"commands.enableOpencodeProject": {
		label: "OpenCode 프로젝트 명령",
		description: ".opencode/commands/에서 명령을 불러와요",
	},

	// ── providers ───────────────────────────────────────────────────────────
	"providers.maxInFlightRequests": {
		label: "최대 동시 요청 수",
		description:
			'프로바이더 id별(예: "openai" 또는 "anthropic") 최대 동시 LLM 요청 수로, 이 설정 루트를 쓰는 로컬 omp 프로세스끼리 공유해요. 목록에 없는 프로바이더는 제한하지 않아요.',
	},
	"secrets.enabled": {
		label: "시크릿 숨기기",
		description: "AI 프로바이더에 보내기 전에 설정된 시크릿을 난독화하고 자격 증명 형태의 토큰을 가려요",
	},
	"providers.ollama-cloud.maxConcurrency": {
		label: "Ollama Cloud 최대 동시 실행",
		description:
			"프로세스별 Ollama Cloud 서브에이전트 동시 실행 상한이에요. 0이면 이 프로바이더 전용 제한을 비활성화해요",
	},
	"providers.antigravityEndpoint": {
		label: "Antigravity 엔드포인트 모드",
		description: "google-antigravity 프로바이더의 엔드포인트 라우팅 전략이에요(chat, search, image, discovery)",
	},
	"providers.fireworksTier": {
		label: "Fireworks 등급",
		description:
			"Fireworks 요청을 처리할 등급이에요. 우선 등급은 혼잡할 때 더 안정적이지만 요금이 높아요. 우선 등급을 지원하지 않는 모델에는 적용되지 않아요.",
	},
	"providers.antigravity-cli.conversationSweep": {
		label: "오래된 Antigravity CLI 대화 정리",
		description:
			"매일 확인해 14일간 사용하지 않은 Antigravity CLI 대화를 삭제해요. 세션을 다시 열면 기록을 재생해요.",
	},
	"providers.deltaTunnel": {
		label: "변경분만 전송",
		description:
			"OMP 패스와 인증 게이트웨이 요청을 세션별 WebSocket 하나로 보내고 직전 요청과 달라진 부분만 전송해요. 서버가 거부하면 HTTP를 사용해요.",
	},
	"providers.geminiStreamToolArguments": {
		label: "Gemini 도구 인수 스트리밍",
		description:
			"Vertex AI와 Google AI Ultra에서 Gemini 3 이상이 도구 호출 인수를 생성하는 대로 받아요. 긴 호출의 진행 상황을 볼 수 있지만 형식 오류로 실패하는 일이 훨씬 잦아져요.",
	},
	"live.provider": {
		label: "실시간 음성 서비스",
		description: "실시간 음성 통화에 쓸 서비스예요. live.endpoint를 지정하면 해당 주소를 우선 사용해요.",
	},
	"live.model": {
		label: "실시간 음성 모델",
		description:
			"Stencil Cloud 통화에 쓸 음성 모델이에요. Codex와 사용자 지정 엔드포인트는 각각 자체 모델을 사용해요.",
	},
	"live.voice": {
		label: "실시간 음성 목소리",
		description: "실시간 음성 세션에 쓸 목소리의 ID나 이름이에요. 비워 두면 서비스의 기본 목소리를 써요.",
	},
	"live.inputDevice": {
		label: "실시간 통화 마이크",
		description: "이 컴퓨터에서 통화에 쓸 마이크의 기기 ID예요. 비워 두면 시스템 기본 마이크를 써요.",
	},
	"live.outputDevice": {
		label: "실시간 통화 스피커",
		description: "이 컴퓨터에서 통화에 쓸 스피커의 기기 ID예요. 비워 두면 시스템 기본 스피커를 써요.",
	},
	"live.echoCancellation": {
		label: "실시간 통화 에코 제거",
		description: "스피커로 나온 통화 소리가 마이크를 통해 다시 전달되지 않도록 해요.",
	},
	"live.noiseSuppression": {
		label: "실시간 통화 소음 억제",
		description: "통화 중 이 컴퓨터의 마이크에 들어오는 일정한 배경 소음을 줄여요.",
	},
	"live.autoGain": {
		label: "실시간 통화 마이크 음량 자동 조절",
		description: "통화 중 이 컴퓨터의 마이크 음량을 자동으로 맞춰요.",
	},
	"live.idleStopMinutes": {
		label: "실시간 통화 자동 종료 시간(분)",
		description:
			"이 컴퓨터나 Tern 뷰어에서 음성 입력과 에이전트 작업 없이 이 시간이 지나면 통화를 종료해요. 음소거 중에도 분 단위로 요금이 부과돼요. 0이면 직접 종료할 때까지 통화를 유지해요.",
	},
	"live.endpoint": {
		label: "실시간 엔드포인트",
		description:
			"실시간 음성에 쓸 OpenAI Realtime WebRTC 호환 서버의 기본 URL이에요. 비워 두면 설정된 음성 서비스를 써요.",
	},
	"live.apiKey": {
		label: "실시간 엔드포인트 API 키",
		description:
			"실시간 엔드포인트에만 보내는 Bearer 키예요. 값을 그대로 적거나, 환경 변수 이름이나 !command 형식의 명령을 적어요",
	},
	"tts.localVoice": {
		label: "로컬 TTS 목소리",
		description: "로컬 TTS 백엔드가 쓰는 목소리예요(미국/영국식, 여성/남성)",
	},
	"speech.enabled": { label: "음성 읽기", description: "어시스턴트 출력이 스트리밍되는 대로 스피커로 읽어 줘요" },
	"speech.mode": {
		label: "음성 읽기 모드",
		description: "읽을 내용: all = 어시스턴트 메시지 + 사고, assistant = 메시지만, yield = 턴 종료 시 최종 메시지만",
	},
	"speech.enhanced": {
		label: "향상된 음성 재작성",
		description:
			"합성 전에 tiny/smol 모델로 어시스턴트 출력을 자연스러운 구어체로 바꿔요(코드를 설명하고 링크와 markdown을 제거). 실패하면 기계적 정리로 대체해요",
	},
	"speech.voice": { label: "음성 읽기 목소리", description: "어시스턴트 출력을 읽을 때 쓸 목소리예요" },
	"providers.tinyModelDevice": {
		label: "Tiny 모델 디바이스",
		description:
			"로컬 tiny 모델(제목 + 메모리)의 ONNX 실행 프로바이더예요. 기본은 CPU 추론만 해요. PI_TINY_DEVICE 환경 변수로 덮어쓸 수 있어요.",
	},
	"providers.tinyModelDtype": {
		label: "Tiny 모델 정밀도",
		description:
			"로컬 tiny 모델의 ONNX 양자화/정밀도예요. 기본은 각 모델의 dtype(q4)을 써요. 낮은 정밀도는 더 빠르고 높은 정밀도는 더 정확해요. PI_TINY_DTYPE 환경 변수로 덮어쓸 수 있어요.",
	},
	"providers.kimiApiFormat": {
		label: "Kimi API 형식",
		description: "Kimi Code 프로바이더의 API 형식이에요(auto는 실시간 모델 메타데이터를 따라요)",
	},
	"providers.openaiWebsockets": {
		label: "OpenAI WebSockets",
		description: "OpenAI Codex 모델의 websocket 정책이에요(auto는 모델 기본값, on은 강제 사용, off는 비활성화)",
	},
	"providers.streamFirstEventTimeoutSeconds": {
		label: "스트림 첫 이벤트 타임아웃",
		description: "모델 스트림의 첫 이벤트를 기다리는 초. -1은 프로바이더/환경 변수 기본값, 0은 감시를 비활성화해요",
	},
	"providers.streamIdleTimeoutSeconds": {
		label: "스트림 유휴 타임아웃",
		description:
			"모델 스트림이 이벤트 사이에 조용히 있어도 되는 초. -1은 프로바이더/환경 변수 기본값, 0은 감시를 비활성화해요",
	},
	"providers.openrouterVariant": {
		label: "OpenRouter 라우팅",
		description: "OpenRouter 모델 ID에 붙일 기본 라우팅 변형 접미사예요(선택자에 변형이 지정되면 무시돼요)",
	},
	"providers.fetch": { label: "가져오기 프로바이더", description: "fetch/read URL 도구의 리더 백엔드 우선순위예요" },
	"codexResets.autoRedeem": {
		label: "Codex 저장된 리셋 자동 사용",
		description:
			"저장된 Codex 사용량 리셋을 자동으로 써요: 턴이 막히고 대신할 다른 계정이 없을 때 5시간 또는 주간 한도 소진으로 잠긴 계정을 복구하고, 곧 만료될 크레딧을 살려요. unset은 처음 쓰기 전에 묻고, yes는 묻지 않고 쓰며, no는 두 검사를 모두 꺼요.",
	},
	"codexResets.autoRedeem5h": {
		label: "Codex 저장된 리셋 자동 사용 (5시간)",
		description:
			"5시간 한도에만 막혔을 때와, 가장 많이 찬 채팅 한도가 5시간 한도인 크레딧이 곧 만료될 때 저장된 Codex 리셋을 써요. unset은 쓰기 전에 묻고 묻지 않고는 쓰지 않아요. yes는 묻지 않고 쓰고, no는 쓰지 않아요.",
	},
	"codexResets.autoRedeemWeekly": {
		label: "Codex 저장된 리셋 자동 사용 (주간)",
		description:
			"주간 한도에 막혔을 때와, 가장 많이 찬 채팅 한도가 주간 한도인 크레딧이 곧 만료될 때 저장된 Codex 리셋을 써요. 짧은 429 대기로만 알게 된 차단에는 Codex 두 한도의 설정이 모두 필요해요. unset은 쓰기 전에 묻고 묻지 않고는 쓰지 않아요. yes는 묻지 않고 쓰고, no는 쓰지 않아요.",
	},
	"codexResets.minBlockedMinutes": {
		label: "Codex 자동 사용 최소 잠금 시간",
		description:
			"자연 해제(소진된 5시간/주간 한도 중 가장 늦은 리셋)까지 최소 이 분 수가 남았을 때만 자동 사용해요(짧은 대기를 피하려고 귀한 크레딧을 쓰지 않도록). 크게(예: 360) 설정하면 5시간 한도만의 잠금은 무시해요.",
	},
	"codexResets.keepCredits": {
		label: "Codex 자동 사용 보유량",
		description:
			"저장된 리셋이 이 수보다 적으면 자동으로 쓰지 않아요(0 = 마지막 크레딧까지 자동 사용). 곧 만료될 크레딧은 예외예요. 남겨 둔 크레딧이 만료되면 아무것도 남지 않으니까요.",
	},
	"codexResets.salvageHorizonHours": {
		label: "Codex 리셋 살리기 기간",
		description:
			"저장된 Codex 리셋이 이 시간 안에 만료되고, 채팅 한도(5시간 또는 주간) 중 하나에 복구 가능한 실사용량이 있으면 자동으로 써요(0이면 만료 살리기를 비활성화해요).",
	},
	"provider.appendOnlyContext": {
		label: "추가 전용 컨텍스트",
		description:
			"시스템 프롬프트와 도구 스펙을 캐시하고 메시지 로그를 추가 전용으로 유지해 프로바이더 프리픽스 캐시(DeepSeek, Xiaomi/SGLang, Anthropic) 적중률을 최대화해요. Auto는 프리픽스 캐시를 지원하는 것으로 알려진 프로바이더에서 활성화해요.",
	},
	"exa.enabled": { label: "Exa", description: "모든 Exa 검색 도구의 전체 스위치예요" },
	"exa.searchDelayMs": {
		label: "Exa 검색 지연",
		description: "Exa 웹 검색 요청 사이의 최소 지연(밀리초). 0이면 제한을 비활성화해요",
	},
	"searxng.endpoint": {
		label: "SearXNG 엔드포인트",
		description: "웹 검색에 쓸 자체 호스팅 SearXNG 인스턴스 기본 URL예요",
	},

	// ── advanced（ui 메타데이터 없음, Advanced 탭으로 분류）─────────────────────────
	// 일반
	setupVersion: {
		label: "설정 마법사 버전",
		description: "마지막으로 실행한 설정 마법사 버전을 기록해 버전별로 새 안내 단계만 보여 줘요",
	},
	"auth.broker.extensions": {
		label: "인증 브로커에서 확장 실행",
		description:
			"인증 브로커가 요청을 처리하거나 로그인하거나 계정을 나열할 때 설치된 확장을 불러와 실행하도록 허용해요.",
	},
	"auth.gateway.extensions": {
		label: "인증 게이트웨이에서 확장 실행",
		description: "인증 게이트웨이가 요청을 처리할 때 설치된 확장을 불러와 실행하도록 허용해요.",
	},
	"plugins.doctor.loadExtensions": {
		label: "플러그인 진단 중 확장 불러오기",
		description: "플러그인을 진단할 때 켜 둔 플러그인의 확장을 불러와 초기화하도록 허용해요.",
	},
	"auth.broker.url": {
		label: "인증 브로커 URL",
		description:
			"자격 증명을 중계하는 원격 `omp auth-broker serve` 호스트 주소예요. 보통 OMP_AUTH_BROKER_URL 환경 변수로 설정해요",
	},
	"auth.broker.token": {
		label: "인증 브로커 토큰",
		description: "인증 브로커에 접근하는 토큰이에요. 보통 OMP_AUTH_BROKER_TOKEN 환경 변수로 설정해요",
	},
	"auth.encrypt": {
		label: "자격 증명 암호화",
		description:
			"이 컴퓨터에 새로 저장하는 자격 증명을 OS 키체인의 마스터 키로 암호화할지 정해요. 비워 두면 저장소의 현재 방식을 따라요. 보통 OMP_AUTH_ENCRYPT 환경 변수로 설정해요",
	},
	"toolInterceptor.enabled": {
		label: "도구 호출 차단",
		description: "승인을 묻기 전에 차단 규칙이나 판정 질문에 걸리는 도구 호출을 막아요",
	},
	"toolInterceptor.rules": {
		label: "도구 호출 차단 규칙",
		description: "승인을 묻기 전에 도구 호출 차단이 확인하는 패턴과 판정 질문 목록이에요",
	},
	shellPath: { label: "셸 경로", description: "자동 감지 결과를 덮어쓰는 사용자 지정 shell 실행 파일 경로예요" },
	shellCommandPrefix: {
		label: "셸 명령 접두사",
		description: "레거시 확장에 전달하는 Pi 셸 명령 접두사예요. OMP 자체 셸에는 적용되지 않아요",
	},
	extensions: { label: "확장 경로", description: "시작 시 추가로 불러올 확장 경로 목록이에요" },
	enabledModels: {
		label: "모델 허용 목록",
		description:
			"사용 가능한 모델을 제한하는 선택자 패턴 목록이에요. 비어 있으면 제한하지 않아요(경로 범위별 설정 지원)",
	},
	enabledProviders: {
		label: "활성화된 기능 프로바이더",
		description: "추가로 활성화할 기능 검색 프로바이더 id 목록이에요(경로 범위별 설정 지원)",
	},
	disabledProviders: {
		label: "비활성화된 프로바이더",
		description: "비활성화할 프로바이더 id 목록으로, 기능 검색 소스와 모델 선택기의 프로바이더에 공통으로 적용돼요",
	},
	disabledExtensions: { label: "비활성화된 확장", description: "id로 비활성화한 확장 목록이에요(확장 패널에서 관리)" },
	modelRoles: {
		label: "모델 역할 할당",
		description: "역할(default, smol, slow, advisor 등)과 모델 선택자의 매핑이에요",
	},
	modelTags: { label: "모델 태그", description: "사용자 지정 모델 태그의 이름, 색상, 표시 여부를 설정해요" },
	modelProviderOrder: { label: "프로바이더 순서", description: "모델 선택기에 표시되는 프로바이더 순서예요" },
	cycleOrder: {
		label: "빠른 전환 순환",
		description: "모델 빠른 전환 순환의 역할 순서예요(기본 smol → default → slow)",
	},
	// 상태 표시줄과 인라인 이미지
	"statusLine.leftSegments": {
		label: "상태 표시줄 왼쪽 세그먼트",
		description: "상태 표시줄 왼쪽에 순서대로 표시할 세그먼트 id 목록이에요",
	},
	"statusLine.rightSegments": {
		label: "상태 표시줄 오른쪽 세그먼트",
		description: "상태 표시줄 오른쪽에 순서대로 표시할 세그먼트 id 목록이에요",
	},
	"statusLine.segmentOptions": {
		label: "상태 표시줄 세그먼트 옵션",
		description: "세그먼트 id별 렌더링 옵션을 덮어써요(키는 세그먼트 id)",
	},
	"tui.maxInlineImageColumns": {
		label: "인라인 이미지 너비 상한",
		description:
			"인라인 이미지의 최대 너비(터미널 열 수, 기본 100)예요. 0이면 제한하지 않아요(터미널 너비로만 제한).",
	},
	"tui.maxInlineImageRows": {
		label: "인라인 이미지 높이 상한",
		description:
			"인라인 이미지의 최대 높이(터미널 행 수, 기본 20)예요. 0이면 뷰포트 기반 제한(터미널 높이의 60%)만 써요.",
	},
	"tui.maxInlineImages": {
		label: "인라인 이미지 개수 상한",
		description:
			"실시간 터미널 그래픽으로 유지할 인라인 이미지 최대 개수(기본 8)예요. 넘으면 오래된 이미지는 전체 다시 그리기로 텍스트 자리 표시자로 바뀌어요. 0이면 모든 이미지를 유지해요(무제한).",
	},
	// 재시도
	"retry.enabled": { label: "재시도 활성화", description: "API 요청 실패 시 자동 재시도의 전체 스위치예요" },
	"retry.baseDelayMs": {
		label: "재시도 기본 지연",
		description: "재시도 사이 지수 백오프의 기본 대기 시간이에요(밀리초, 기본 500)",
	},
	// 음성
	"stt.language": { label: "음성 인식 언어", description: "음성-텍스트 변환의 인식 언어 코드예요(기본 en)" },
	// 압축
	"compaction.reserveTokens": {
		label: "압축 예약 토큰",
		description:
			"압축 후 모델 응답용으로 남겨 둘 토큰 수예요. 설정하지 않으면 명시적 선택이 없는 것으로 보고, 작은 창 복구 시 비율 기반 예약을 쓸 수 있어요.",
	},
	"compaction.keepRecentTokens": {
		label: "압축 시 최근 토큰 유지",
		description: "압축 시 그대로 유지할 최근 메시지 토큰 수예요(기본 20000)",
	},
	"compaction.autoContinue": {
		label: "압축 후 자동 계속",
		description: "자동 압축이 끝나면 현재 턴을 자동으로 이어가요",
	},
	"compaction.remoteEndpoint": {
		label: "원격 압축 엔드포인트",
		description: "원격 압축 서비스의 엔드포인트 URL이에요. 설정하지 않으면 기본 엔드포인트를 써요",
	},
	"compaction.v2RetainedMessageBudget": {
		label: "원격 압축 V2 유지 예산",
		description: "원격 압축 V2에서 그대로 유지할 메시지 토큰 예산이에요(기본 64000)",
	},
	"branchSummary.reserveTokens": {
		label: "브랜치 요약 예약 토큰",
		description: "브랜치 요약 생성용으로 남겨 둘 컨텍스트 토큰 수예요(기본 16384)",
	},
	// Shell과 도구
	"bashInterceptor.patterns": {
		label: "Bash 가로채기 규칙",
		description: "순서가 있는 bash 가로채기 규칙: 정규식 패턴이 일치하면 해당 전용 도구를 쓰도록 안내해요",
	},
	"shellMinimizer.settingsPath": {
		label: "셸 압축 설정 파일",
		description: "압축기 필드 기본값을 덮어쓰는 선택적 TOML 설정 파일 경로예요(~ 지원)",
	},
	"shellMinimizer.only": {
		label: "셸 압축 허용 목록",
		description: "이 프로그램 이름(예: git)에만 출력 압축을 적용해요. 비어 있으면 모든 내장 필터를 써요",
	},
	"shellMinimizer.except": { label: "셸 압축 제외 목록", description: "출력 압축을 하지 않을 프로그램 이름이에요" },
	"shellMinimizer.maxCaptureBytes": {
		label: "셸 압축 캡처 상한",
		description: "명령마다 캡처할 최대 바이트 수로, 넘으면 압축하지 않은 원본 출력으로 대체해요(기본 4 MiB)",
	},
	"shellMinimizer.legacyFilters": {
		label: "셸 레거시 필터",
		description:
			"grep/find/pytest의 레거시 필터 동작으로 되돌려요. 설정하지 않으면 OMP_MINIMIZER_LEGACY_FILTERS 환경 변수가 결정해요",
	},
	"async.maxJobs": {
		label: "백그라운드 실행 수 상한",
		description: "동시에 실행되는 백그라운드 실행 최대 수예요(기본 100)",
	},
	"bash.autoBackground.thresholdMs": {
		label: "자동 백그라운드 임계값",
		description: "bash 명령이 이 밀리초를 넘겨 실행되면 자동으로 백그라운드로 전환해요(기본 60000)",
	},
	"eval.autoBackground.enabled": {
		label: "Eval 자동 백그라운드",
		description: "오래 실행되는 eval 셀을 자동으로 백그라운드로 보내고 완료되면 결과를 전달해요.",
	},
	"eval.autoBackground.thresholdMs": {
		label: "Eval 자동 백그라운드 임계값",
		description: "eval 셀이 이 밀리초를 넘겨 실행되면 자동으로 백그라운드로 전환해요(기본 60000).",
	},
	"eval.autoProvision": {
		label: "Eval 환경 자동 준비",
		description: "처음 설치할 때 관리형 JavaScript eval 패키지 환경을 자동으로 만들어요.",
	},
	// 작업
	"task.disabledAgents": {
		label: "비활성화된 서브에이전트",
		description: "task 도구에서 더 이상 제공하지 않을 비활성화된 서브에이전트 이름 목록이에요(/agents 패널에서 관리)",
	},
	"task.agentModelOverrides": {
		label: "서브에이전트별 모델 덮어쓰기",
		description:
			"서브에이전트 이름과 모델 선택자의 매핑으로 각 에이전트의 기본 모델을 덮어써요(/agents 패널에서 관리)",
	},
	"task.agentPrewalk": {
		label: "서브에이전트별 사전 탐색 덮어쓰기",
		description: "서브에이전트 이름과 prewalk 켜짐 상태의 매핑이에요(/agents 패널에서 P로 전환)",
	},
	"task.agentPrewalkAuto": {
		label: "서브에이전트별 자동 사전 탐색 덮어쓰기",
		description: "서브에이전트 이름과 자동 prewalk 설정(on/off 또는 모델 패턴)의 매핑이에요",
	},
	// 스킬
	"skills.enabled": { label: "스킬 활성화", description: "스킬 검색과 로딩의 전체 스위치예요" },
	"skills.enableCodexUser": { label: "Codex 사용자 스킬", description: "~/.codex/skills에서 스킬을 불러와요" },
	"skills.enableClaudeUser": { label: "Claude 사용자 스킬", description: "~/.claude/skills에서 스킬을 불러와요" },
	"skills.enableClaudeProject": { label: "Claude 프로젝트 스킬", description: ".claude/skills에서 스킬을 불러와요" },
	"skills.enablePiUser": { label: "Pi 사용자 스킬", description: "~/.omp/agent/skills에서 스킬을 불러와요" },
	"skills.enablePiProject": { label: "Pi 프로젝트 스킬", description: ".omp/skills에서 스킬을 불러와요" },
	"skills.enableAgentsUser": {
		label: "Agents 사용자 스킬",
		description: "~/.agent/skills와 ~/.agents/skills에서 스킬을 불러와요",
	},
	"skills.enableAgentsProject": {
		label: "Agents 프로젝트 스킬",
		description: ".agent/skills와 .agents/skills에서 스킬을 불러와요",
	},
	"skills.customDirectories": {
		label: "사용자 지정 스킬 폴더",
		description: "스킬을 추가로 스캔할 사용자 지정 폴더 목록이에요",
	},
	"skills.ignoredSkills": { label: "무시할 스킬", description: "이름 glob 패턴으로 무시할 스킬 목록이에요" },
	"skills.includeSkills": {
		label: "포함할 스킬만",
		description: "비어 있지 않으면 이름이 이 glob 패턴과 일치하는 스킬만 불러와요",
	},
	"skills.registryUrl": {
		label: "스킬 레지스트리",
		description: "`omp skill`이 스킬 설치, 검색, 게시에 쓰는 Skillshare 레지스트리예요(https://host[:port]).",
	},
	// SearXNG
	"searxng.token": { label: "SearXNG 액세스 토큰", description: "SearXNG 인스턴스의 액세스 토큰이에요(토큰 인증)" },
	"searxng.basicUsername": {
		label: "SearXNG Basic 사용자 이름",
		description: "SearXNG 인스턴스 HTTP Basic 인증 사용자 이름이에요",
	},
	"searxng.basicPassword": {
		label: "SearXNG Basic 비밀번호",
		description: "SearXNG 인스턴스 HTTP Basic 인증 비밀번호예요",
	},
	"searxng.categories": {
		label: "SearXNG 카테고리",
		description: "검색을 제한할 카테고리예요(쉼표 구분, 예: general,news)",
	},
	"searxng.engines": { label: "SearXNG 엔진", description: "사용할 검색 엔진을 제한해요(쉼표 구분)" },
	"searxng.language": { label: "SearXNG 언어", description: "검색 결과 선호 언어 코드예요" },
	// 커밋
	"commit.mapReduceEnabled": {
		label: "커밋 분석 Map-Reduce",
		description: "큰 diff의 커밋 메시지 생성을 파일별 병렬 분석 후 취합하는 map-reduce 흐름으로 바꿔요",
	},
	"commit.changelogMaxDiffChars": {
		label: "변경 로그 Diff 문자 상한",
		description: "변경 로그 생성 시 모델에 제공할 diff 최대 문자 수예요(기본 120000)",
	},
	// 개발자
	"dev.autoqaPush.token": { label: "자동 QA 푸시 토큰", description: "자동 QA 보고를 푸시할 때 쓰는 인증 토큰이에요" },
	"dev.autoqaConsent": {
		label: "자동 QA 동의 상태",
		description:
			"자동 도구 문제 보고 공유 동의 여부: unset = 첫 보고 때 물어봐요, granted = 기록하고 (푸시가 설정되면) 전송해요, denied = 조용히 무시해요",
	},
	// 저장소 GC
	"gc.blobs": { label: "GC Blob 정리", description: "`omp gc` 실행 시 더 이상 참조되지 않는 세션 blob을 정리해요" },
	"gc.archive": {
		label: "GC 오래된 세션 보관",
		description: "`omp gc` 실행 시 오랫동안 활동이 없는 세션을 보관함으로 옮겨요",
	},
	"gc.wal": { label: "GC WAL 처리", description: "`omp gc` 실행 시 세션 저장소의 선행 기록 로그(WAL)를 처리해요" },
	"gc.coldArchiveAfterDays": {
		label: "콜드 보관 일수",
		description: "이 일수를 넘겨 활동이 없는 세션만 보관해요(기본 30)",
	},
	"gc.retainNewestGlobal": {
		label: "전역 최신 세션 유지 수",
		description: "오래되어도 항상 유지할 최신 비활성 세션 수예요(전역, 기본 20)",
	},
	"gc.retainNewestPerCwd": {
		label: "폴더별 최신 세션 유지 수",
		description: "작업 폴더마다 오래되어도 항상 유지할 최신 비활성 세션 수예요(기본 10)",
	},
	"gc.compress": {
		label: "GC 오래된 세션 압축",
		description: "`omp gc` 실행 시 오래된 세션 파일을 파일 시스템의 투명 압축(APFS, NTFS)으로 다시 써요",
	},
	"gc.compressAfterDays": {
		label: "압축 대기 일수",
		description: "이 일수를 넘겨 활동이 없는 세션 파일만 압축해요(기본 7)",
	},
	// 사고 예산
	"thinkingBudgets.minimal": {
		label: "사고 예산(minimal)",
		description: "minimal 사고 수준의 사고 토큰 예산이에요(기본 1024)",
	},
	"thinkingBudgets.low": { label: "사고 예산(low)", description: "low 사고 수준의 사고 토큰 예산이에요(기본 2048)" },
	"thinkingBudgets.medium": {
		label: "사고 예산(medium)",
		description: "medium 사고 수준의 사고 토큰 예산이에요(기본 8192)",
	},
	"thinkingBudgets.high": {
		label: "사고 예산(high)",
		description: "high 사고 수준의 사고 토큰 예산이에요(기본 16384)",
	},
	"thinkingBudgets.xhigh": {
		label: "사고 예산(xhigh)",
		description: "xhigh 사고 수준의 사고 토큰 예산이에요(기본 32768)",
	},
	"thinkingBudgets.max": { label: "사고 예산(max)", description: "max 사고 수준의 사고 토큰 예산이에요(기본 32768)" },
	"display.hideToolActivity": {
		label: "도구 활동 숨기기",
		description: "트랜스크립트에서 모델이 시작한 도구 호출과 결과를 숨겨요",
	},
	externalThinking: {
		label: "외부 사고",
		description: "비공개 think 도구를 쓰고 사고 과정을 GPT Responses 모델에 맡겨요",
	},
	"lsp.shared": {
		label: "공유 언어 서버",
		description:
			"데몬 프록시를 통해 같은 프로젝트의 omp 인스턴스가 언어 서버를 공유해요. 사용할 수 없으면 개별 서버로 대체해요",
	},
	"browser.relay": {
		label: "브라우저 릴레이",
		description:
			"omp 브라우저 릴레이로 내 Chrome 탭을 제어해요. 확장은 한 번만 설치하면 되고(`omp browser-relay install`), 브라우저 도구가 필요할 때 릴레이 서버를 자동으로 시작해요. 브라우저 CDP URL보다 우선하며 PI_BROWSER_RELAY=0 또는 PI_BROWSER_RELAY=1로 덮어쓸 수 있어요.",
	},
	"browser.relayUrl": {
		label: "브라우저 릴레이 URL",
		description: "omp 브라우저 릴레이 엔드포인트예요(기본 http://127.0.0.1:9224)",
	},
	"providers.webSearchTimeoutSeconds": {
		label: "웹 검색 타임아웃",
		description:
			"프로바이더별 검색 전송 하드 타임아웃이에요. 시간이 지나면 web_search가 다음 대체 항목을 시도해요. 단위는 초예요(최대 300)",
	},
	"providers.webKeyless": {
		label: "키 없는 웹 서비스",
		description:
			"웹 검색과 URL 읽기가 내 자격 증명 없이 제3자 서비스를 쓰게 해요. 키 없는 Parallel, Exa, Firecrawl, Keenable, Perplexity와 Jina 리더, 스크레이핑하는 검색 엔진(Startpage, DuckDuckGo, Ecosia, Google, Mojeek, Hacker News)이 해당돼요. 끄면 직접 설정한 서비스만 써요.",
	},
	"providers.openaiLiveSteering": {
		label: "OpenAI 실시간 추가 지시",
		description:
			"GPT-6 응답이 스트리밍되는 동안 입력한 메시지를 다음 도구 경계까지 기다리지 않고 Codex WebSocket으로 해당 응답에 바로 전달해요.",
	},
	"providers.muse-code.storeResponses": {
		label: "Muse Code 응답 저장",
		description:
			"Muse Code 결과를 Meta 서버에 저장해 연결이 끊긴 턴을 다시 실행하지 않고 복구해요. 저장된 실행은 프롬프트와 출력이 Meta 쪽에 남아요.",
	},
	"providers.cacheWarming": {
		label: "캐시 워밍",
		description: "프롬프트 캐시가 만료되기 직전에 출력량을 제한한 마지막 요청을 다시 보내 캐시를 갱신해요.",
	},
	"searxng.safesearch": { label: "SearXNG 세이프서치" },
	// ── omp 18.2.x 업스트림 신규 설정 ─────────────────────────────────────────────
	"advisor.maxNotesPerUpdate": {
		label: "어드바이저 업데이트당 최대 노트 수",
		description: "어드바이저가 한 번 업데이트할 때 쓸 수 있는 노트 상한이에요. 낮을수록 엄격하고 도배를 막아요.",
	},
	"advisor.reviewMode": {
		label: "어드바이저 검토 모드",
		description:
			"WATCHDOG.yml 명단이 없을 때의 기본 어드바이저 주기예요. turn은 모든 주 턴을 검토하고, agent-end는 최종 yield만 검토해요.",
	},
	"advisor.reviewInterval": {
		label: "어드바이저 검토 간격",
		description:
			"WATCHDOG.yml 명단이 없을 때의 기본 어드바이저 주기로, 대상 주 업데이트 N번마다 검토해요. 1 = 매 업데이트. 건너뛴 업데이트는 다음 예정 검토에 함께 보내요.",
	},
	"advisor.evictStaleResults": {
		label: "어드바이저 오래된 결과 제거",
		description: "각 검토 전에 이전 검토의 read/grep/glob 출력을 짧은 자리 표시자로 바꿔요. 최신 검토는 유지해요.",
	},
	"advisor.continueSeverity": {
		label: "어드바이저 이어가기 심각도",
		description:
			"에이전트가 최종 답변으로 끝난 뒤 다시 깨우는 어드바이저 노트의 최소 심각도예요. 그보다 낮은 노트는 대화 끝에 카드로 남고 다음 메시지와 함께 에이전트에게 전달돼요.",
	},
	"browser.freezeOnTurnEnd": {
		label: "턴 종료 시 브라우저 탭 고정",
		description: "턴이 끝나면 omp가 관리하는 브라우저 탭을 멈춰 백그라운드 탭이 계속 활동하지 않게 해요.",
	},
	"browser.idleCloseSec": {
		label: "브라우저 유휴 종료 타임아웃",
		description: "omp가 띄운 브라우저를 유휴 상태로 얼마나 지나면 닫을지(초)예요. 0이면 닫지 않아요.",
	},
	"browser.webkit": {
		label: "WebKit 브라우저",
		description:
			"엔진이 설치되어 있으면 관리형 Chromium 대신 omp의 자체 헤드리스 WebKit 엔진으로 브라우저 탭을 열어요(설치된 브라우저가 없으면 omp가 Chrome for Testing보다 먼저 ~/.o2/lib/abkit에 내려받아요. '브라우저 WebKit 경로' 참고). 엔진에 뷰어가 없는 곳에서 보이는 브라우저를 열 때와 엔진이 시작하지 못한 탭은 Chromium으로 열어요. 앱을 직접 지정한 경우, 릴레이, 브라우저 CDP URL, Tern, cmux가 우선이고, app \"chromium\"은 그 한 번만 WebKit을 쓰지 않아요. PI_BROWSER_WEBKIT=0 또는 PI_BROWSER_WEBKIT=1로 덮어쓸 수 있어요.",
	},
	"browser.webkitPath": {
		label: "브라우저 WebKit 경로",
		description:
			"omp의 WebKit 엔진이에요. 호스트 실행 파일이나, 그것을 ABHost(Windows는 ABHost.exe)로 담은 ABKit 엔진 폴더를 적어요. 비워 두면 설치된 엔진 ~/.o2/lib/abkit/ABHost(Windows는 ABHost.exe)를 써요. ~를 쓸 수 있어요. PI_BROWSER_WEBKIT_PATH가 이 값을 덮어써요.",
	},
	"browser.tern": {
		label: "Tern 브라우저",
		description:
			"Tern 창 안에서는 헤드리스 Chromium 대신 omp 창 위에 PIP(네이티브 웹 뷰)로 브라우저 탭을 열어요. 띄울 Tern 창이 없으면 Chromium으로 대체해요. 명시적 앱 옵션, 릴레이, Browser CDP URL이 우선하며, headed:false 또는 app.tern:false로 개별 열기를 제외할 수 있어요. PI_BROWSER_TERN=0 또는 PI_BROWSER_TERN=1로 재정의해요.",
	},
	"collab.autoStart": {
		label: "협업 자동 시작",
		description:
			"off는 /collab 실행 시에만 공유해요. view는 자동으로 호스팅하고 레지스트리가 읽기 전용 링크를 배포해요.",
	},
	"compaction.experimentalContextManagement": {
		label: "노트 기반 컨텍스트 창(실험적)",
		description: "실험적 압축 전략으로, 노트로 컨텍스트 창을 지탱해요. 압축과 회상 동작이 달라질 수 있어요.",
	},
	"composer.recallClearedDrafts": {
		label: "지운 초안 불러오기",
		description: "입력창을 지운 뒤에도 기록에서 그 초안을 다시 불러올 수 있어요.",
	},
	"composer.shape": {
		label: "입력창 형태",
		description: "입력 편집기와 상태 줄의 시각적 레이아웃이에요.",
	},
	"composer.tokenRate": {
		label: "생성 속도 표시",
		description: "입력창에 부드럽게 보정한 초당 토큰 생성 속도를 표시하고 턴 사이에도 계속 보여 줘요.",
	},
	"display.pinnedAgents": {
		label: "고정 에이전트 목록",
		description: "off는 고정 이동 목록을 숨겨요. collapsed는 몇 줄만 접어서 보여 주고 펼치기를 제공해요.",
	},
	"display.showTurnTime": {
		label: "턴 소요 시간 표시",
		description: "어시스턴트 메시지의 사용량 줄에 프롬프트부터 출력까지 걸린 총 시간(도구 호출 포함)을 표시해요.",
	},
	"display.subagentLivePreview": {
		label: "서브에이전트 실시간 미리보기",
		description: "고정된 각 서브에이전트 행 아래에 현재(또는 가장 최근) 도구 호출을 표시해요.",
	},
	"find.enabled": {
		label: "Find(시맨틱 검색)",
		description:
			"시맨틱 프로젝트 검색 도구를 활성화해 에이전트가 자연어로 동작과 심볼을 찾게 해요. 동작 관련 검색은 grep/glob보다 우선해요.",
	},
	"find.verifyModel": {
		label: "Find 검증 모델",
		description:
			"find의 구절 검증에 judge 역할보다 먼저 시도할 모델 선택자예요(예: openrouter/liquid/d1-ultra). 파일 이름과 스케치 순위는 계속 judge 역할이 맡아요. 비워 두면 judge 역할이 검증도 해요",
	},
	"find.hitThreshold": { label: "Find 적중 임계값" },
	"loop.conditionTimeoutMs": {
		label: "루프 조건 타임아웃(밀리초)",
		description: "loop 조건 평가 타임아웃이에요. 0이면 시간 제한이 없어요.",
	},
	"plan.autosave": {
		label: "계획 자동 저장",
		description: "계획 모드가 끝나면 승인된 계획을 디스크에 자동으로 저장해요.",
	},
	"plan.autosaveDir": {
		label: "자동 저장 폴더",
		description: "계획을 자동 저장할 폴더예요. 비워 두면 기본 위치를 써요.",
	},
	"spelling.autocomplete": {
		label: "단어 자동 완성(macOS)",
		description: "macOS 사전 완성을 인라인 힌트로 보여 주고 Tab으로 수락해요.",
	},
	"spelling.autocorrect": {
		label: "자동 수정(macOS)",
		description: "완성된 단어에 확실한 macOS 맞춤법 수정을 적용해요.",
	},
	"spelling.typoDetection": {
		label: "오타 감지(macOS)",
		description: "현재 macOS 사전으로 프롬프트의 오타를 표시해요.",
	},
	"statusLine.contextLine": {
		label: "컨텍스트 반응 선",
		description:
			"좌우 세그먼트 사이 구분선이 컨텍스트 사용량을 반영하는 방식이에요(box 입력창 전용). off는 강조색 실선이고, percentage는 사용한 부분만 강조색으로 칠하고 나머지는 흐리게 표시해요.",
	},
	"stream.redactPatterns": {
		label: "추가 가림 패턴",
		description: "라이브 화면 데이터를 내보내기 전에 추가로 일치시킬 가림 패턴이에요.",
	},
	"stream.serverUrl": {
		label: "라이브 서버",
		description: "omp stream이 쓰는 라이브 서버 주소예요.",
	},
	"task.agentServiceTierOverrides": {
		label: "서브에이전트 서비스 등급 덮어쓰기",
		description: "에이전트별로 서비스 등급을 덮어쓰는 키-값 매핑이에요.",
	},
	"task.speculativeLaunch": {
		label: "서브에이전트 선제 실행",
		description:
			"전체 task 호출을 기다리지 않고 tasks[] 항목 스트리밍이 끝나는 즉시 각 배치 서브에이전트를 시작해요. 완료된 호출이 검증에 실패하거나 차단되거나 인수가 바뀌면 시작된 에이전트를 중단해요. task 승인이 자동 허용이어야 하고 확장 도구 수명 주기 핸들러가 없어야 해요.",
	},
	"task.completionProbe": {
		label: "서브에이전트 완료도 확인",
		description:
			"/btw 같은 캐시된 사이드 요청으로 실행 중인 서브에이전트에게 진행률을 추정하게 해요. 2, 5, 10, 30분 뒤에 묻고 이후 매시간 물어요. 추정치는 wait와 task 화면의 서브에이전트 옆에 표시돼요. 대화형 세션의 메인 에이전트가 만든 서브에이전트에만 묻고, print, RPC, ACP, SDK 실행에서는 묻지 않아요.",
	},
	"tools.speculativeExecution.enabled": {
		label: "실험적 추측 실행",
		description: "지연을 줄이기 위해 일반 디스패치 전에 검증된 로컬 읽기 호출을 먼저 실행하도록 허용해요.",
	},
	"tools.speculativeExecution.maxInFlight": {
		label: "추측 실행 동시 실행 수",
		description: "일반 디스패치 전에 병렬로 실행할 수 있는 검증된 로컬 읽기 호출 상한이에요.",
	},
	"tools.artifactMaxBytes": {
		label: "아티팩트 파일 상한(MB)",
		description:
			"스트리밍 도구 출력(bash, python, js eval)을 저장하는 아티팩트 파일의 최대 크기예요. 초과하면 앞부분(최대 3 MB)과 가장 최근 나머지를 남기고 그 사이에 잘림 안내를 넣어요. 0 = 무제한.",
	},
	"tui.mouse": {
		label: "마우스 클릭 포커스",
		description: "마우스 클릭으로 터미널 창에 포커스할 수 있게 해요.",
	},
	"tui.resizeScrollback": {
		label: "스크롤백 재배치",
		description:
			"터미널 크기가 안정된 뒤 스크롤백의 트랜스크립트 줄을 갱신하는 방식이에요. append는 기존 기록 아래에 새 너비로 다시 출력하고, rebuild는 스크롤백을 지운 뒤 현재 너비의 트랜스크립트를 다시 출력해요.",
	},
	"tui.completeScrollback": {
		label: "스크롤백으로 바로 보내기",
		description:
			"HUD나 대화상자가 커지며 화면 밖으로 밀려난 트랜스크립트 줄을 바로 스크롤백으로 보내요. 줄어들면 새 출력이 채울 때까지 트랜스크립트와 입력창 사이에 빈 줄이 남아요",
	},
	"tui.titleSpinner": {
		label: "터미널 제목 스피너",
		description: "터미널 제목에 표시할 작업 중 스피너의 글리프 세트예요.",
	},
	"tui.vimMode": {
		label: "Vim 편집 모드",
		description: "입력창에서 Vim 키 바인딩 편집을 활성화해요.",
	},
	"tui.vimModeDisplay": {
		label: "Vim 모드 표시",
		description: "현재 Vim 모드(예: NORMAL / INSERT)를 표시해요.",
	},
	"tui.vimShowCommand": {
		label: "Vim 입력 중 명령 표시",
		description:
			"Vim의 showcmd처럼 입력 중인 명령을 상태 줄에 보여줘요. 15d는 마지막 d를 치기 전까지 보여요. 모드 표시를 숨겨도 보여요",
	},
	"tui.vimStartMode": {
		label: "Vim 시작 모드",
		description: "새 입력이 시작하는 모드예요. 시작할 때, 메시지를 보낸 뒤마다, 대화 상자의 입력란에서 적용돼요",
	},
	"tui.vimYankToClipboard": {
		label: "Vim 복사를 클립보드에도 복사",
		description:
			'Vim에서 clipboard=unnamed처럼 Vim으로 복사(yank)할 때마다 시스템 클립보드에도 복사해요. 끄면 "+y와 "*y만 클립보드에 복사해요',
	},
	"magicKeywords.chillax": {
		label: "Chillax 키워드",
		description:
			"단독으로 쓴 chillax가 사고 수준을 모델의 가장 낮은 단계로 내리고(메시지마다 노력 수준을 바꿀 수 있는 모델은 턴 중간에도) 숨은 안내를 덧붙이게 해요",
	},
	"providers.openaiResponsesWebsockets": {
		label: "OpenAI Responses WebSocket",
		description:
			"카탈로그가 지원하는 표준 Responses 모델에서 WebSocket을 켜요. 모델이나 요청에서 false로 정하면 꺼져요",
	},
	"ovnfs.path": {
		label: "ovnfs 실행 파일",
		description:
			"ovnfs 실행 파일이에요. 비워 두면 PATH에서 `ovnfs`를 찾아요. 찾으면 별도 사본이 필요한 모든 곳에 ovnfs 체크아웃(폴더의 쓰기 시 복사 보기로, 크기와 상관없이 약 1초면 준비돼요)을 써요. 시스템 프롬프트가 에이전트에게 git 워크트리나 복사 대신 체크아웃을 열라고 하고, 격리된 서브에이전트도(허용되고 `isolation.backend`가 auto일 때) 네이티브 클론 대신 체크아웃에서 돌아요",
	},
	"task.workerThreads": {
		label: "서브에이전트 워커 스레드",
		description:
			"서브에이전트용 워커 스레드의 최대 개수예요. 동시에 도는 서브에이전트가 8개까지는 메인 스레드에서 돌고, 9개가 되면 워커 하나가 붙고, 그 수가 두 배가 될 때마다(18, 36, 72) 하나씩 더 붙어요. 살아 있는 서브에이전트가 없는 워커는 1분 뒤에 멈춰요. 0이면 모든 서브에이전트가 메인 스레드에서 돌아요",
	},
	"skills.manualSkills": { label: "수동 스킬" },
	"spotlight.experiment.enabled": {
		label: "Spotlight 실험",
		description:
			"Stencil Spotlight로 도구 출력을 다듬고 find 결과의 순위를 매기며 컨텍스트를 압축해요. 다듬은 결과는 세션에 기록해요.",
	},
	"spotlight.experiment.find": {
		label: "Spotlight로 find 결과 정렬",
		description: "Spotlight 실험이 켜져 있을 때 find가 찾은 파일의 순위를 Spotlight로 매겨요.",
	},
	"spotlight.experiment.holdout": { label: "Spotlight 실험 대조군" },
	"spotlight.experiment.scoreFree": { label: "Spotlight 실험 무료 채점" },
	"spotlight.experiment.tools": { label: "Spotlight 실험 도구" },
	"spotlight.url": { label: "Spotlight URL" },
	"spotlight.model": {
		label: "Spotlight 모델",
		description:
			"Spotlight에서 순위를 매길 모델이에요. 사용자 지정 엔드포인트를 쓰면 해당 모델의 ID를 spotlight.model에 지정하세요.",
	},
	"spotlight.thinking": { label: "Spotlight 사고 수준" },
	"spotlight.timeoutMs": { label: "Spotlight 타임아웃(ms)" },
	"input.bareExitOnEmptySession": {
		label: "빈 세션에서 접두사 없이 종료",
		description: "첫 메시지 전에 정확히 `exit`, `quit`, `q`(대소문자 무관)만 입력하면 모델에 묻지 않고 종료해요.",
	},
	"input.bareSlashCommands": {
		label: "접두사 없는 슬래시 명령",
		description:
			"앞의 `/` 없이 명령 이름만 정확히 입력하면(예: `model`, `compact`) 해당 슬래시 명령을 실행해요. 세션에 메시지가 있으면 Enter를 두 번 눌러 확인해요.",
	},
	expandThinkingBlocks: {
		label: "사고 블록 펼치기",
		description: "턴이 끝나도 완료된 사고 블록을 접지 않고 펼친 상태로 유지해요.",
	},
	"claudeResets.autoRedeem": {
		label: "Claude 리셋 자동 사용",
		description:
			"사용 가능한 Claude Cedar 또는 Juniper 리셋을 자동으로 사용해요. Cedar는 적용 대상 한도에만 쓰고, Juniper는 단독 5시간 차단만 복구할 수 있어요. unset은 첫 사용 전에 묻고, yes는 묻지 않고 사용하며, no는 차단 복구와 만료 구제를 꺼요.",
	},
	"claudeResets.autoRedeem5h": {
		label: "Claude 리셋 자동 사용 (5시간)",
		description:
			"5시간 한도에만 막혔을 때와, 적용 대상 중 가장 많이 찬 한도가 5시간 한도인 리셋이 곧 만료될 때 Claude Cedar 또는 Juniper 리셋을 써요. unset은 쓰기 전에 묻고 묻지 않고는 쓰지 않아요. yes는 묻지 않고 쓰고, no는 쓰지 않아요.",
	},
	"claudeResets.autoRedeemWeekly": {
		label: "Claude 리셋 자동 사용 (주간)",
		description:
			"주간 한도나 모델별 한도에 막혔을 때와, 적용 대상 중 가장 많이 찬 한도가 주간 한도인 리셋이 곧 만료될 때 Claude Cedar 리셋을 써요. unset은 쓰기 전에 묻고 묻지 않고는 쓰지 않아요. yes는 묻지 않고 쓰고, no는 쓰지 않아요.",
	},
	"claudeResets.autoRedeemFable": {
		label: "Claude Fable 리셋 자동 사용",
		description:
			"Fable 주간 사용량과 5시간 한도를 되돌리는 Claude Fable 출시 기념 리셋을 써요. 이 리셋은 이 설정만 따라요. unset은 쓰기 전에 묻고 묻지 않고는 쓰지 않아요. yes는 묻지 않고 쓰고, no는 쓰지 않아요.",
	},
	"claudeResets.minBlockedMinutes": {
		label: "Claude 자동 사용 최소 차단 시간",
		description:
			"자연 해제 시점(소진된 적용 대상 창 중 가장 늦은 리셋)이 최소 이만큼의 분 이상 남았을 때만 자동 사용해요. 5시간 전용 리셋은 주간 또는 모델별 차단에는 절대 쓰지 않아요.",
	},
	"claudeResets.keepCredits": {
		label: "Claude 자동 사용 예비분",
		description:
			"Claude 리셋을 최소 이 개수만큼 남겨 둬요(0이면 마지막 사용 가능한 리셋도 자동으로 써요). 예비분은 만료 구제에도 적용돼요.",
	},
	"claudeResets.salvageHorizonHours": {
		label: "Claude 리셋 구제 기간",
		description:
			"만료까지 이 시간(시간 단위) 이내인 서버 선택 Cedar 리셋을, 적용 대상 창에 복구할 만한 사용량이 있고 조기 사용이 허용되거나 적용 대상 창이 소진된 경우에만 사용해요(0이면 구제 안 함).",
	},
	"telemetry.otlpExportEnabled": {
		label: "OTLP 텔레메트리 내보내기",
		description: "omp가 OTEL_* 엔드포인트로 트레이스, 로그, 메트릭을 내보내도록 허용해요. 다음 실행부터 적용돼요.",
	},
	"ratchet.enabled": {
		label: "Ratchet",
		description: "ratchet eval/hillclimb 프렐류드를 활성화해요. /ratchet으로 현재 세션에서 켤 수 있어요.",
	},
	"archive.enabled": {
		label: "아카이브",
		description: "읽기 전용 archive eval 프렐류드(프롬프트 기록, 최근 프로젝트, 이전 세션과 요약)를 활성화해요.",
	},
	"ida.enabled": {
		label: "IDA Pro",
		description:
			"`read`로 읽은 실행 파일을 IDA Pro(idalib)에서 열고 `ida` 도구를 활성화해요. IDA 설치가 없으면 동작하지 않아요.",
	},
	"ida.python": {
		label: "IDA Python",
		description: "ida_domain과 idapro를 import할 수 있는 Python 인터프리터예요. 비우면 자동 감지해요.",
	},
	"ida.installDir": {
		label: "IDA 설치 폴더",
		description:
			"libidalib가 있는 폴더로, IDADIR로 내보내요. 비우면 자동 감지해요($IDADIR, ida-config.json, 표준 설치 경로).",
	},
	"ida.maxOpen": {
		label: "IDA 최대 열린 데이터베이스",
		description:
			"프로젝트당 동시에 열 수 있는 IDA 데이터베이스(omp ps의 omp.ida.* 데몬) 수예요. 더 열면 가장 오래 사용하지 않은 유휴 데이터베이스를 저장하고 닫아요.",
	},
	"ida.idleCloseSec": {
		label: "IDA 유휴 닫기 시간",
		description:
			"이 초 수보다 오래 유휴 상태인 IDA 데이터베이스를 저장하고 닫아요(0 = 닫지 않음). 다시 열면 exec 네임스페이스가 초기화돼요.",
	},
	"disassembler.backend": {
		label: "디스어셈블러",
		description:
			"read의 분석 선택자와 eval의 dsm 네임스페이스가 쓰는 분석 엔진이에요. 선택자 없이 실행 파일을 읽으면 메타데이터만 보여요. 자동은 IDA Pro가 설치돼 있으면 IDA Pro를, 없으면 Ghidra(첫 분석 때 내려받음)를 써요.",
	},
	"disassembler.maxOpen": {
		label: "최대 열린 데이터베이스",
		description:
			"프로젝트당 동시에 열 수 있는 데이터베이스(omp ps의 omp.ida.*·omp.ghidra.* 데몬) 수예요. 더 열면 참조되지 않는 유휴 데이터베이스 하나를 닫아요. 다 쓴 dsm 핸들은 닫아 주세요.",
	},
	"disassembler.idleCloseSec": {
		label: "유휴 닫기 시간",
		description:
			"이 초 수보다 오래 유휴 상태인, 참조되지 않는 데이터베이스를 저장하고 닫아요(0 = 닫지 않음). 붙잡아 둔 dsm 핸들은 열린 채로 둬요. 다시 열면 exec 네임스페이스가 초기화돼요.",
	},
	"ghidra.installDir": {
		label: "Ghidra 설치 폴더",
		description:
			"Ghidra 12 이상의 설치 폴더(Ghidra/application.properties가 있는 곳)예요. 비우면 $GHIDRA_INSTALL_DIR, Homebrew 순으로 찾고, 없으면 ~/.omp/ghidra에 관리용으로 내려받아요.",
	},
	"ghidra.python": {
		label: "Ghidra Python",
		description:
			"pyghidra를 import할 수 있는 Python 인터프리터예요. 비우면 설치본에 들어 있는 wheel로 만든 관리용 가상 환경을 써요.",
	},
	"tui.renderSvg": {
		label: "SVG 그림 렌더링",
		description:
			"에이전트가 다이어그램과 차트를 SVG로 그리게 하고, 그래픽을 표시하는 터미널에서는 이미지로 바로 보여 줘요",
	},
	"tui.renderEmbeds": {
		label: "이미지와 웹 페이지 삽입 렌더링",
		description:
			"에이전트가 <img>로 그림을, <iframe>으로 웹 페이지를 보여 주게 해요. 원격 주소를 포함해 불러온 뒤, 그래픽을 표시하는 터미널에서는 바로 그려요",
	},
	"tui.autoGraph": {
		label: "표 자동 차트",
		description: "에이전트 답변의 숫자 표 아래에 테마 색으로 차트를 그려요. 그래픽을 표시하는 터미널에서 동작해요",
	},
	"title.icons": {
		label: "제목 아이콘",
		description: "생성된 세션 제목이 터미널 제목에 짧은 코드와 함께 표시할 아이콘이에요",
	},
	"title.generator": {
		label: "제목 생성 방식",
		description: "제목 없는 세션에 사용자의 메시지를 바탕으로 이름을 붙이는 방식이에요",
	},
	// ── omp 19.0 업스트림 신규 설정 ──────────────────────────────────────────────
	"mcp.builtinTransforms": {
		label: "MCP 내장 변환",
		description: "omp 자체 도구가 대신하는 MCP 서버는 건너뛰어요(eval이 JavaScript를 실행할 때 Codex의 node_repl)",
	},
	"mcp.evalNamespaces": {
		label: "MCP eval 네임스페이스",
		description:
			"각 MCP 서버를 eval 전역 객체(github.create_issue 등)로 제공해요. OMP에서 도구 수에 따른 자동 묶기가 켜져 있으면 이 설정을 꺼도 기준을 넘는 서버는 묶어서 제공해요.",
	},
	"providers.cacheWarmingCompactPercent": {
		label: "캐시 브리지 압축 비율",
		description:
			"긴 도구 호출을 압축으로 이어 주려면 프롬프트가 컨텍스트 창의 이 비율에 닿아야 해요. 이 값과 토큰 한도 중 낮은 쪽을 적용해요",
	},
	"providers.cacheWarmingCompactTokens": {
		label: "캐시 브리지 압축 토큰 수",
		description:
			"프롬프트가 이 토큰 수부터 긴 도구 호출을 압축으로 이어 줄 수 있어요. 이 값과 창 비율 중 낮은 쪽을 적용해요",
	},
	"providers.cacheWarmingStrategy": {
		label: "캐시 워밍 방식",
		description:
			"갱신이 더는 이득이 아닐 때 긴 도구 호출을 잇는 방식이에요. 캐시가 만료되기 전에 기록을 압축하거나 그대로 만료되게 둬요",
	},
	"task.crossInstance": {
		label: "인스턴스 간 에이전트 메시지",
		description: "이 폴더의 다른 omp 인스턴스가 에이전트 출력을 읽고, 에이전트를 깨울 수 있는 메시지를 보내게 해요",
	},
	// Settings added after omp 19.6.
	"computer.agentCursor": {
		label: "에이전트 커서 표시",
		description:
			"에이전트가 가리키거나 클릭하고 드래그하는 위치를 별도 커서로 보여 줘요. 내 포인터는 움직이지 않고 스크린샷에는 커서가 찍히지 않아요. 다음 데스크톱 세션부터 적용돼요.",
	},
	"context.applyToolChangesImmediately": {
		label: "도구 변경 즉시 적용",
		description:
			"도구나 MCP 서버를 켜거나 끄거나 연결하면 모델에 바로 적용해요. 이때 프롬프트 캐시가 무효화되어 다음 요청에는 전체 입력 요금이 부과돼요. 끄면 캐시가 유효한 동안에는 변경 내용을 모델에 알리고, 다음 갱신이나 압축, /reload 때 적용해요. 캐시가 만료되지 않는 모델에는 항상 바로 적용해요.",
	},
	"images.evictionStep": {
		label: "이미지와 오디오 정리 단위",
		description:
			"이미지 수나 용량 또는 디코딩한 오디오가 프로바이더 한도를 넘으면 한도의 이 비율만큼 오래된 항목부터 제거해요. 비율이 클수록 한 번에 더 많이 지우고 캐시를 덜 자주 갱신해요. 0이면 초과분만 지워서 한도를 넘긴 뒤에는 항목을 추가할 때마다 캐시가 무효화돼요.",
	},
	"mcp.namespaceThreshold": {
		label: "MCP 네임스페이스 기준",
		description:
			"도구 수가 이 값을 넘는 MCP 서버는 네임스페이스 하나로 묶어 eval 전역 객체와 mcp-<서버> bash 명령으로 제공해요. 도구는 auth_*, cloud_* 같은 공통 접두어로 묶어요. 0이면 도구 수에 따른 자동 묶기를 꺼요.",
	},
	"task.capEffortAtParent": {
		label: "서브에이전트의 사고 수준을 부모 수준으로 제한",
		description:
			"서브에이전트의 사고 수준과 effort 힌트가 부모의 사고 수준을 넘지 않도록 해요. 에이전트가 수준을 바꾸거나 다시 시작해도 적용돼요. 부모의 사고가 꺼져 있으면 자식도 꺼진 상태로 시작해요. 사용자가 직접 바꾼 수준(^model:level 태그 포함)은 제한 없이 다시 시작해도 유지돼요.",
	},
	"task.promptCacheFanout": {
		label: "서브에이전트끼리 프롬프트 캐시 공유",
		description:
			"OpenAI GPT-5.6 이상에서 여러 서브에이전트를 함께 시작할 때 첫 에이전트가 공통 시스템 프롬프트를 캐시에 저장해요. 다른 에이전트들은 첫 출력이 나올 때까지 기다렸다가 캐시를 읽어요.",
	},
	thinkingTitles: {
		label: "사고 요약 대신 제목 표시",
		description:
			"모델이 하는 일을 짧은 제목으로 실시간 표시해요. Anthropic API의 Claude 4 이상에서 제공하는 베타 기능으로, HIPAA가 적용되는 조직에서는 요청이 거부돼요.",
	},
	"tools.agentCursorStyle": {
		label: "에이전트 커서 모양",
		description: "컴퓨터 사용과 Chrome 릴레이에 쓰는 화살표 모양이에요. 터미널 테마와 별도로 정해요.",
	},
	"tools.textToolCallModels": {
		label: "모델별 텍스트 도구 호출 허용 여부(위험)",
		description:
			"프로바이더와 모델별로 텍스트 도구 호출 허용 여부를 따로 정해요. 파일, 웹페이지, 이미지가 모델에 특정 문구를 쓰도록 유도해 도구를 실행할 수 있어요.",
	},
	"tools.textToolCalls": {
		label: "텍스트로 작성된 도구 호출 실행(위험)",
		description:
			"모델이 답변에 쓴 도구 호출과 편집 내용을 실행해요. 파일, 웹페이지, 이미지가 유도한 호출도 구별할 수 없어 위험해요. 기본적으로 차단하고, 일반 도구 호출을 한 적이 없는 모델은 처음에 허용 여부를 물어요. 직접 끄면 묻지 않아요. /text-tools로 현재 모델의 설정을 바꿔요. 도구가 요구하는 실행 목적이 없으면 허용해도 거부해요. 프로젝트 설정에서는 바꿀 수 없어요.",
	},
	// Settings omp 19.6 added (the tested omp from #603).
	"act.enabled": {
		label: "Act(판정 모델이 고르는 클릭)",
		description:
			"브라우저 도구의 tab.act/tab.expect와 데스크톱 제어의 win.act/win.expect를 켜요. judge 역할의 판정 모델이 의도가 가리키는 요소를 고르거나 화면을 확인해요. 자동은 첫 번째로 사용할 수 있는 판정 모델이 네이티브일 때 켜요.",
	},
	"browser.relayBrowser": {
		label: "브라우저 릴레이 대상 브라우저",
		description:
			"`omp browser-relay install`이 확장을 등록하고 `omp browser-relay chill`이 다시 시작하는 브라우저예요. 자동은 Google Chrome이 설치되어 있으면 Google Chrome을, 없으면 처음 찾은 지원 브라우저를 골라요. 지정한 브라우저가 설치되어 있지 않으면 알려 주고, 다른 브라우저로 대신하지 않아요.",
	},
	"codexResets.expirySalvage": {
		label: "Codex 리셋 만료 살리기",
		description:
			"소진된 채팅 한도가 없어도 곧 만료될 저장된 Codex 리셋을 써요(전체 리셋을 쓰면 남은 주간 여유분이 사라지고 한도가 처음부터 다시 시작돼요). 끄면 자동 사용은 한도가 소진되어 막힌 계정만 복구하고, 만료되는 크레딧은 만료 5분 전 마지막 기회까지 포함해 그대로 소멸돼요.",
	},
	"compaction.handoffTimeoutSeconds": {
		label: "핸드오프 타임아웃",
		description:
			"핸드오프 문서 생성에 허용하는 시간(초)이에요. 넘으면 실패로 처리하고 자동 압축이 다음 방법을 시도해요. 0이면 제한하지 않아요.",
	},
	"compaction.idleMethodOrder": {
		label: "유휴 압축 방법 순서",
		description:
			"유휴 압축에서 선호하는 대체 순서예요. 프리픽스 캐시와 무관한 방법(shake, smolscan, snapcompact 등)은 콜드 재개 때로 미루고, 웜 프리픽스를 쓰는 방법(remote, handoff, soft)은 유휴 타이머에 맞춰 실행해요.",
	},
	"compaction.spotlightTargetTokens": {
		label: "Spotlight 목표 토큰 수",
		description: "Spotlight 문맥 기반 압축과 점진적 다듬기의 목표 토큰 예산이에요.",
	},
	"compaction.summaryMaxTokens": { label: "압축 요약 최대 토큰 수" },
	"composer.predictionTimeoutMs": {
		label: "예측 타임아웃",
		description:
			"예측을 기다리는 시간이에요. 그때까지 도착하지 않은 예측은 더 이상 표시하지 않아요. 예측이 자주 시간 초과되는 느린 프로바이더에서는 늘려 주세요.",
	},
	"composer.providerIcon": {
		label: "프로바이더 아이콘",
		description:
			"네이티브 입력창 바에서 모델 이름 앞에 프로바이더 아이콘을 붙여요. /model 허브에서 설정한 아이콘(models.yml의 `providerIcons`)을 쓰고, 없으면 Tern에 있는 해당 프로바이더 로고를 써요.",
	},
	"dev.perfSampling": {
		label: "백그라운드 CPU 샘플링",
		description:
			"에이전트 실행 중에 무작위 간격으로 모든 스레드를 5~20초 동안 CPU 프로파일링해요. 데몬이 CPU 핫스폿과 이벤트 루프 멈춤을 에이전트 폴더 아래 perf/perf.db에 모아요.",
	},
	"dev.perfPush.endpoint": {
		label: "CPU 샘플링 요약 수신 URL",
		description:
			"백그라운드 CPU 샘플링이 켜져 있고 전송 토큰을 설정하면 12시간마다 이 URL로 요약을 보내요. OMP의 함수, 스레드, 시간 정보만 보내며 프로젝트, 프롬프트, 명령은 포함하지 않아요.",
	},
	"dev.perfPush.token": {
		label: "CPU 샘플링 요약 전송 토큰",
		description: "CPU 샘플링 요약 수신 URL로 보내는 Bearer 토큰이에요.",
	},
	"display.stepSummaries": {
		label: "단계 요약",
		description:
			"도구를 호출한 각 단계의 사용량 행 위에 쉬운 영어로 설명을 달아요. 읽기 그룹으로 접힌 읽기 단계는 자기 행이 없어서 설명이 붙지 않아요. 설명마다 tiny 역할의 모델에 작은 요청을 하나 보내며, models.offline이 켜져 있지 않으면 다른 프로바이더일 수 있어요. 요청에는 단계의 텍스트와 도구 호출, 결과가 담기지만 내 요청이나 모델의 사고는 담기지 않아요.",
	},
	"display.toolActivity": {
		label: "도구 활동",
		description:
			"모델이 시작한 도구 호출을 트랜스크립트에 표시하는 방식이에요(간결하게 표시하면 호출마다 상태 행 하나를 그리고, 도구 출력 토글로 전체 카드를 열어요).",
	},
	"display.usage.enabled": {
		label: "사용량 줄",
		description: "어시스턴트 답변 아래에 사용량을 표시해요. 표시할 내용은 '사용량 항목'에서 골라요.",
	},
	"display.usage.items": {
		label: "사용량 항목",
		description:
			"턴 항목은 턴을 끝내는 답변 아래에 줄 하나로 그리고, 요청 항목은 요청마다 그 아래에 행 하나로 그려요.",
	},
	enabledExtensions: { label: "활성화된 확장" },
	"eval.envPassthrough.names": { label: "Eval에 전달할 환경 변수 이름" },
	"eval.envPassthrough.prefixes": { label: "Eval에 전달할 환경 변수 접두사" },
	"exa.searchMode": { label: "Exa 검색 모드", description: "API 키가 있을 때 Exa가 검색하는 방식이에요." },
	"find.timeoutMs": {
		label: "Find 타임아웃",
		description:
			"find 도구 호출 한 번에 허용하는 실제 경과 시간(밀리초, 1000~600000)이에요. 판정 모델이 느리거나 순차로 처리하면 늘려 주세요. 시간이 다 되면 find는 그때까지 검증한 결과를 반환해요.",
	},
	"git.childRepoDiscovery": {
		label: "하위 저장소 찾기",
		description:
			"저장소 밖에서는 바로 아래 하위 폴더를 살펴보고, 하위 체크아웃이 하나뿐이면 그것을 상태 표시줄, git/PR 조회, 프롬프트 컨텍스트에 써요.",
	},
	"gitlab.enabled": {
		label: "GitLab CLI",
		description:
			"gitlab 도구를 활성화해요(op 기반 디스패치로 프로젝트, 파일, issue, merge request, 토론, 검색, checkout, push, CI 파이프라인 워크플로를 다뤄요).",
	},
	"images.noAutoResize": {
		label: "원본 이미지 크기 유지",
		description:
			"모델 호환성을 위해 큰 이미지를 최대 1568px로 줄이지 않아요. 첨부한 이미지와 @file 이미지는 원본 크기를 유지하며, 프로바이더가 거부할 수 있어요. 확장의 before_agent_start 페이로드와 사용자 지정 메시지에서 온 이미지는 이 설정과 관계없이 크기 제한이 유지돼요. 확장 컨텍스트 훅이 추가한 이미지는 크기를 바꾸지 않아요. 단, 모델이 디코딩할 수 없는 WebP는 이 설정이 켜져 있으면 원본 크기로 다시 인코딩해요.",
	},
	"images.questionRouting": {
		label: "이미지 질문과 녹음 전사 모델",
		description:
			"자동으로 설정하면 이미지는 vision 역할, default 역할, 현재 모델 순으로 시도한 뒤 다른 프로바이더를 포함해 사용 가능한 비전 모델로 보내요. 녹음은 현재 모델이나 vision 또는 default 역할에 직접 지정한 모델로만 보내요. '현재 모델만'은 현재 모델이 처리하지 못하면 실패해요.",
	},
	"input.confirmClear": {
		label: "지우기 확인",
		description:
			"내용이 있는 프롬프트에서 ⌃C를 눌렀을 때 지우기 전에 할 동작이에요. 아무것도 하지 않고 바로 지우거나, 잠시 안에 한 번 더 눌러야 지우거나, 확인을 물을 수 있어요.",
	},
	"input.confirmExit": {
		label: "종료 확인",
		description:
			"빈 에디터에서 ⌃D를 눌렀을 때 종료하기 전에 할 동작이에요. 아무것도 하지 않고 바로 종료하거나, 잠시 안에 한 번 더 눌러야 종료하거나, 확인을 물을 수 있어요.",
	},
	"input.confirmInterrupt": {
		label: "턴 중단 확인",
		description: "메인 에이전트 턴이 실행 중일 때 ⎋를 누르면 중단하기 전에 물어요. 중단 버튼은 여전히 바로 중단해요.",
	},
	"input.continueShortcuts": {
		label: "계속하기 단축어",
		description:
			"이 중 하나만 정확히 입력해 보내면 메시지를 보내지 않고 에이전트를 재개해요. 실행 중인 턴이 있으면 중단해요. 선택하지 않은 항목은 일반 메시지로 보내요.",
	},
	"launch.ownerNotifications": { label: "서비스 소유자 알림" },
	"live.sleepPrevention": {
		label: "실시간 음성 잠자기 방지",
		description:
			"실시간 통화가 연결된 동안 내내 컴퓨터가 잠자기에 들지 않게 해요. 듣는 중이나 턴 사이에도 마찬가지예요. 수동 잠금은 그대로 동작해요.",
	},
	"lsp.localBinaries": {
		label: "프로젝트 로컬 LSP 실행 파일",
		description:
			"PATH보다 프로젝트 폴더(node_modules/.bin, .venv/bin, venv/bin, vendor/bundle/bin, bin, …)의 언어 서버 실행 파일을 우선해요. 끄면 PATH에서만 서버를 찾아요. 프로젝트 설정으로는 바꿀 수 없어요.",
	},
	"lsp.projectConfig": {
		label: "프로젝트 LSP 설정",
		description:
			"프로젝트에서 언어 서버 정의를 불러와요(작업 폴더의 lsp.json/.lsp.*, .omp/·.claude/ 등 프로젝트 설정 폴더 아래의 lsp.*, 프로젝트 범위 플러그인). 끄면 사용자 수준 설정만 적용돼요. 프로젝트 설정으로는 바꿀 수 없어요.",
	},
	"lsp.workspaceDiagnostics": {
		label: "워크스페이스 진단",
		description:
			'file "*"로 요청한 lsp 진단이 프로젝트 검사 도구(cargo check, npx tsc --noEmit, go build, pyright)를 실행하게 해요. 이 도구들은 프로젝트가 제어하는 코드와 설정을 실행해요. 프로젝트 설정으로는 바꿀 수 없어요.',
	},
	"mcp.acpServers": { label: "ACP 서버" },
	"mcp.allowedServers": { label: "허용된 MCP 서버" },
	"prewalk.escalateTimeoutMs": {
		label: "Escalate 판정 타임아웃",
		description:
			"자동 사전 탐색의 Escalate 모드가 준비 전에 판정 모델을 기다리는 시간(밀리초, 기본 1000)이에요. 이보다 늦게 답하면 작업은 현재 모델에 그대로 남아요. 판정 모델이 보통 1초 넘게 걸려 답하면 늘려 주세요.",
	},
	"providers.anthropic.cacheKeepalive": {
		label: "Anthropic 캐시 유지",
		description:
			"내가 활동하는 동안 Claude 구독 세션의 1시간 프롬프트 캐시를 30초마다 갱신해 유지해요(계정에서 제공하면 Anthropic `cache-keepalive-2026-09-03` 베타를 써요). 갱신하는 동안에는 캐시가 마지막 요청 후 1시간이 아니라 마지막 갱신 후 약 5분 뒤에 만료돼요.",
	},
	"providers.anthropic.dumpRefusals": {
		label: "거부된 요청 저장",
		description:
			"Claude가 요청을 거부하면 요청과 거부 전까지 스트리밍된 답변을 ~/.omp/logs/http-400-requests/에 저장해요(7일 동안, 전체 64 MB까지 보관). 오류 메시지에 파일 이름이 나와요.",
	},
	"providers.openaiExternalWebAccess": {
		label: "OpenAI 실시간 웹 검색",
		description:
			"OpenAI API 웹 검색이 실시간 페이지를 가져올 수 있게 해요. 끄면 OpenAI의 캐시된 인덱스만 검색하고, 헬스케어 모델은 자체 임상 인덱스만 검색해요.",
	},
	"providers.webSearchProviderChoice": {
		label: "모델의 검색 엔진 선택",
		description:
			"요청마다 모델이 웹 검색 체인에서 엔진 하나를 고르게 해요. 고른 엔진에서는 체인의 나머지 엔진으로 폴백하지 않아요.",
	},
	"speech.cloud": {
		label: "클라우드 음성 읽기",
		description:
			"modelRoles.speech에 지정한 클라우드 음성 모델과 대체 모델로 소리 내어 읽고, 읽는 구간마다 해당 엔드포인트로 보내요. 끄면 로컬 Phonon으로 읽어요.",
	},
	"ssh.multiplexing": {
		label: "SSH 멀티플렉싱",
		description:
			"ssh:// 읽기, 쓰기, 상태 확인에 호스트마다 OpenSSH ControlMaster 연결 하나를 공유해요. 끄면 ControlMaster/ControlPath/ControlPersist 옵션을 전달하지 않아 ssh_config(또는 ssh 래퍼)가 그대로 적용되고, 호출마다 따로 연결해요.",
	},
	"startup.modelScopeNotice": {
		label: "모델 범위 안내",
		description:
			"--models나 enabledModels로 모델 범위를 정했으면 시작할 때 Ctrl+P로 순환하는 모델을 나열해요. 조용한 시작이 켜져 있으면 여전히 표시하지 않아요.",
	},
	"task.agentCacheRetentionOverrides": { label: "에이전트별 캐시 보존 기간 재정의" },
	"task.agentMcp": { label: "에이전트별 MCP" },
	"task.agentSpotlightOverrides": {
		label: "에이전트별 Spotlight 사용 여부",
		description: "에이전트를 시작하거나 다시 불러올 때 Spotlight를 사용할지 에이전트별로 정해요.",
	},
	"task.maxEffortByModel": { label: "모델별 강도 상한" },
	"task.maxIdleAgents": {
		label: "유휴 에이전트 최대 수",
		description:
			"끝난 서브에이전트를 메모리에 한 번에 몇 개까지 유지할지 정해요. 이 수를 넘으면 가장 오래 유휴 상태인 것부터 유휴 TTL 전이라도 바로 디스크로 파킹해요. 파킹된 에이전트는 메시지를 받거나 재개되면 자동으로 깨어나요. 0이면 제한하지 않아요.",
	},
	"task.peerMessaging": {
		label: "서브에이전트 메시지",
		description:
			"서브에이전트가 다른 서브에이전트와 메인 에이전트에게 메시지를 보낼 수 있게 해요. 끄면 서브에이전트는 동료 목록을 받지 못하고 최종 결과로만 보고할 수 있어요.",
	},
	"task.pendingJobs": {
		label: "서브에이전트의 남은 작업",
		description: "서브에이전트가 시작한 백그라운드 작업이 아직 실행 중인데 서브에이전트가 끝나면 어떻게 할지 정해요.",
	},
	thinkingProgressUpdates: {
		label: "요약 대신 진행 상황 표시",
		description:
			"사고 요약 대신 모델이 도구 호출 사이에 쓰는 짧은 진행 메모를 보여 줘요(Claude Fable 5, Mythos 5.1+, Opus 5.5, Sonnet 5.5).",
	},
	"tier.devin": {
		label: "서비스 티어 — Devin",
		description:
			"Devin 요청의 처리 티어예요. `priority`는 모델에 빠른 경로가 있으면 그 경로(`-fast`, `-priority`, `-lightning` 전송 id)로 보내요. Devin 모델에서 `/fast`와 같은 스위치예요.",
	},
	"tools.approvalKeys": {
		label: "승인 키",
		description:
			"승인 요청에 응답하는 키예요. '엄격'은 Enter를 무시하고 화살표 키는 에디터에 맡겨서, 습관적으로 누른 Enter로 승인하거나 거부하거나 쓰다 만 초안을 보내지 않아요. 클릭이나 승인 키(Ctrl+Enter)로 승인하고 Esc로 거부해요.",
	},
	"tui.codeFrame": {
		label: "코드 블록 구분선",
		description:
			"코드 블록(들여쓴 블록 포함)을 ``` 줄 그대로 그리는 대신, 언어가 표시된 점선 구분선과 빈 구분선 사이에 그려요. 코드 줄을 선택하면 같은 텍스트가 복사되고, 블록 전체를 선택하면 ``` 펜스가 아니라 구분선이 복사돼요. 일반 터미널에서만 적용되고 네이티브 보기에서는 무시해요.",
	},
	"tui.copyOnSelect": {
		label: "전체 화면 선택 시 복사",
		description: "전체 화면에서 텍스트를 선택하고 버튼을 놓으면 복사해요(기본값 켜짐).",
	},
	"tui.exitTranscript": {
		label: "전체 화면 종료 시 트랜스크립트",
		description:
			"종료할 때 트랜스크립트를 일반 화면에 출력해요. 끄면 트랜스크립트를 덧붙이지 않고 원래 화면을 복원해요.",
	},
	"tui.fullscreenMouse": {
		label: "전체 화면 마우스",
		description:
			"트랜스크립트 선택, 스크롤바, 휠에 마우스를 써요. 끄면 선택은 터미널에 맡기고, 스크롤은 키보드로 해요.",
	},
	"tui.screen": {
		label: "화면",
		description:
			"일반 터미널에서 세션을 그릴 방식이에요(Tern은 자체적으로 그려요). 인라인은 트랜스크립트를 터미널 스크롤백에 남겨요. 전체 화면은 대체 화면을 쓰며 입력창을 맨 아래에 고정하고, 트랜스크립트는 omp 안에서 스크롤해요(PgUp/PgDn, Ctrl+Home/Ctrl+End, 마우스 휠). '전체 화면 종료 시 트랜스크립트'가 꺼져 있지 않으면 종료할 때 트랜스크립트를 터미널에 출력해요. 드래그해서 텍스트를 선택하고, 더블클릭하면 단어를, 트리플클릭하면 줄을 선택해요. ⇧+드래그(iTerm2에서는 Option+드래그)하면 omp 선택을 거치지 않아요.",
	},
	"tui.scrollbar": {
		label: "전체 화면 스크롤바",
		description: "내용이 화면을 넘치면 전체 화면 스크롤바를 표시해요(기본값 켜짐).",
	},
	"tui.showLinkUrl": {
		label: "링크 URL",
		description:
			"이름이 붙은 markdown 링크 뒤에 대상 URL을 괄호로 표시해요. 끄더라도 터미널 하이퍼링크로 링크 이름을 클릭할 수 있는 곳에서만 숨겨요.",
	},
	"tui.titlePrefix": {
		label: "터미널 제목 접두사",
		description:
			"omp 터미널 제목 앞에 붙일 텍스트예요(예: 프로필마다 다른 이모지, '🔵 π > project'). 비워 두면 붙이지 않아요. 확장이 정한 제목은 그대로 표시해요.",
	},
	"tui.wheelLines": {
		label: "전체 화면 휠 스크롤 줄 수",
		description: "전체 화면에서 휠 이벤트 한 번에 스크롤할 줄 수예요. 0이면 제스처 속도를 따라요.",
	},
	"usage.refreshInterval": {
		label: "사용량 새로고침",
		description:
			"상태 표시줄 할당량과 계정 순위를 위해 omp가 프로바이더 사용량 엔드포인트를 확인하는 주기예요. 끄면 백그라운드에서 확인하지 않고, 응답 헤더, /usage, 리셋에서 사용량을 얻어요. 인증 브로커는 자체 일정에 따라 확인해요.",
	},
	"wait.idleTimeout": {
		label: "wait 유휴 타임아웃",
		description:
			"`wait`가 에이전트 자신의 백그라운드 작업과 서비스를 기다리다가 새 소식이 없을 때, 아직 실행 중인 상태의 스냅숏을 반환하기까지의 시간이에요. 단계식은 처음 5초, 연달아 기다리면 4분이에요. 시간을 지정하면 매번 그 시간만큼 기다려요. 없음은 작업이나 서비스가 끝나거나 메시지, 추가 지시, 중단이 있어야만 끝나요. 답장을 기다리는 wait는 계속 단계식을 써요.",
	},
};
