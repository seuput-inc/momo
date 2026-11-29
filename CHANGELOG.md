# Changelog

## [0.1.1] - 2026-11-30

### 수정

- **`omp 19.3.0` MCP 호환성 수정**: `omp 19.3.0`에서 제거된 외부 사용자(foreign-user) 헬퍼를 기능 감지하도록 보완해, `omp 19.3.0+` 환경에서도 불필요한 호환성 경고 없이 MCP 서버 목록·토글·추가·새로고침이 정상 동작합니다.
- **Windows 타이틀바 창 제어 버튼 클릭 수정**: 프레임 없는(frameless) Tauri 창에서 최소화·최대화/복원·닫기 버튼 클릭이 Win32 캡처 및 `WM_SYSCOMMAND`로 정상 처리되도록 수정했으며, Windows 11 Snap Layouts 및 타이틀바 드래그·크기 조절도 그대로 유지합니다.

<!-- en -->
### Fixed

- **`omp 19.3.0` MCP compatibility**: feature-detect removed foreign-user helpers so MCP servers, toggling, adding, and reloading work cleanly on `omp 19.3.0+` without spurious compatibility warnings.
- **Windows frameless titlebar window controls**: track Win32 caption-button press capture and dispatch `WM_SYSCOMMAND` so Minimize, Maximize/Restore, and Close mouse clicks work reliably on Windows while preserving Windows 11 Snap Layouts and titlebar drag/resize.

## [0.1.0] - 2026-11-29

### 추가

- **Rust 기반 멀티 에이전트 런타임 (`trait AgentAdapter`)**: 탭마다 3가지 에이전트 백엔드를 자유롭게 전환합니다 — 프로바이더 CLI(Claude Code · Codex · Antigravity), 직접 LLM API(OpenAI · Anthropic · Gemini · OpenRouter · 사용자 정의 OpenAI 호환 엔드포인트), 선택적 스톡 `omp` 어댑터.
- **Peach-Orb 브랜드 & Orca 스타일 네이티브 데스크톱 UX**: macOS·Windows 통합 단일 커스텀 타이틀바, 최대 4분할 뷰, 실시간 작업 보드, Git 워크트리 및 오토파일럿, 멀티 세션 유휴 최대 절전(hibernation)과 Rust 프로세스 트리 메모리 가드.
- **리치 네이티브 채팅 UI**: 인라인 HTML 비주얼, 접을 수 있는 도구·diff 카드, 승인 카드, 뷰포트 점프 레일, 읽지 않음 표시기, 링크 미리보기 카드.
- **리빙 페이스(Living-Face) 봇**: 내장 애니메이션 봇 페이스(`momobot` MIT 라이선스 적용).
- **Windows WSL 실행 호스트**: 이미 등록된 기존 WSL 배포판 안에서 세션을 실행합니다(기존 WSL 배포판이나 설정을 수정하지 않으며 컨테이너를 사용하지 않습니다).
- **클린 스타트 데이터 경로**: 새 OS 표준 데이터 경로(`~/Library/Application Support/momo`, `%APPDATA%\momo`, `~/.momo`)로 스톡 `omp`의 `~/.omp`와 깔끔하게 분리됩니다.

<!-- en -->
### Added

- **Rust-first multi-agent runtime (`trait AgentAdapter`)**: switch between 3 agent runtimes per tab directly from the composer — Provider CLIs (Claude Code, Codex, Antigravity), Direct LLM APIs (OpenAI, Anthropic, Gemini, OpenRouter, custom OpenAI-compatible endpoints), and the optional stock `omp` adapter.
- **Peach-Orb identity & Orca-style native desktop UX**: unified single custom titlebar on macOS and Windows, up to 4-pane split view, live Work Board, Git worktrees and Autopilot, plus multi-session idle hibernation and Rust process-tree memory guards.
- **Rich native chat UI**: inline HTML visuals, collapsible tool and diff cards, approval cards, viewport jump rail, unread indicator, and link peek cards.
- **Living-Face bots**: built-in animated bot faces (preserving `momobot` MIT license attribution).
- **Windows WSL execution host**: runs sessions inside existing registered WSL distros without modifying existing WSL distros or settings and without using containers.
- **Clean-start data paths**: fresh OS-standard data paths (`~/Library/Application Support/momo`, `%APPDATA%\momo`, `~/.momo`), cleanly separated from stock `omp`'s `~/.omp`.
