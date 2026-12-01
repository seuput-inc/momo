# Changelog

## [0.1.2] - 2026-12-01

이번 업데이트는 설정 화면에서 이미 열린 세션으로 돌아가지 못하던 문제와 제목 표시줄을 두 번 클릭하면 앱이 멈추던 문제를 고치고, 좁은 창에서 오른쪽 패널이 채팅을 가리지 않게 합니다.

### 수정

- **열린 세션으로 바로 전환**: 설정이나 다른 화면에 있을 때 사이드바에서 이미 열려 있는 세션을 누르면, "이미 열려 있음" 오류 없이 그 세션으로 바로 돌아갑니다.
- **제목 표시줄 두 번 클릭 멈춤**: Windows와 macOS에서 제목 표시줄을 두 번 클릭해 창을 최대화하거나 원래 크기로 되돌릴 때 앱이 멈추던 문제를 고쳤습니다. macOS에서는 두 번째 클릭 뒤 창을 끌기 시작하면 최대화 대신 끌기로 처리합니다.

### 변경

- **좁은 창의 오른쪽 패널**: 창이 좁아도 오른쪽 패널이 채팅 위를 덮지 않고 옆으로 자리를 나눕니다. 왼쪽 목록, 오른쪽 패널, 채팅이 함께 창 안에 맞춰지며, 화면을 둘로 나눌 만큼 넓지 않으면 한 화면과 전환 버튼으로 보여 줍니다. 터치 태블릿에서는 패널 제목 줄이 Files 도구 줄에 가려지지 않습니다.
- **내장 스킬 팩**: 함께 설치되는 스킬 팩(matt, pstack)을 새 버전으로 올렸습니다.

### 안내와 고지

- **첫 실행 안내**: macOS Gatekeeper와 Windows SmartScreen에서 처음 실행할 때 실제로 거치는 단계에 맞춰 설치 안내를 고쳤습니다. macOS 15 이상에서는 경고를 닫은 뒤 **시스템 설정 → 개인정보 보호 및 보안**에서 **그래도 열기**를 누르고, Windows에서는 **추가 정보 → 실행**을 누릅니다.
- **오픈소스 고지**: Momo가 Orca를 참고해 만든 코드의 출처와 Orca의 MIT 라이선스 원문을 제3자 고지에 추가했습니다.

<!-- en -->

This update fixes switching back to a session that is already open when you are in Settings, fixes the app freezing when you double-click the title bar, and keeps the right panel from covering the chat in a narrow window.

### Fixed

- **Switching to an open session**: clicking a session that is already open in the sidebar while you are in Settings or another screen now takes you straight to it instead of failing with "already open".
- **Title bar double-click freeze**: double-clicking the title bar to maximize or restore the window no longer freezes the app on Windows and macOS. On macOS, starting to drag after the second click now drags the window instead of maximizing it.

### Changed

- **Right panel in a narrow window**: the right panel now makes room beside the chat instead of covering it. The left list, the right panel and the chat fit in the window together, and when the window is too narrow to split, it shows one pane with a switcher. On touch tablets the panel's title row is no longer covered by the Files tool row.
- **Built-in skill packs**: the bundled skill packs (matt, pstack) are updated to their new versions.

### Install guide and notices

- **First launch**: the install guide now matches what macOS Gatekeeper and Windows SmartScreen actually show the first time. On macOS 15 and later, close the warning, then click **Open Anyway** in **System Settings → Privacy & Security**; on Windows, click **More info → Run anyway**.
- **Open-source notices**: the third-party notices now credit the code Momo adapted from Orca and include Orca's MIT license text.

## [0.1.1] - 2026-11-30

### 개선

- **인라인 채팅 질문 & 질문 수신함 허브**: 활성 채팅 안에서 에이전트 질문을 바로 확인하고 답변할 수 있으며, 질문 수신함(Question Inbox)은 여러 채팅의 미응답 질문을 한눈에 모아 보고 **채팅에서 열기**로 바로 이동하는 통합 허브로 동작합니다.
- **앱 전반 IPC·레이아웃 성능 최적화 & Rust 페이지 IPC 직접 라우팅 전환 완료 (Phase F)**: 페이지 IPC 직접 라우팅을 Rust `Route::Core`(`main` 0 / `core` 233 / `shell` 12, `system:open-external`은 코어를 거쳐 Node 호스트로 전달)로 전환하고, 창 크기 조절·푸시 IPC·사이드바 및 미리보기 레이아웃 병목을 제거해 반응성을 크게 개선했습니다.

### 수정

- **`omp 19.3.0` MCP 호환성 수정**: `omp 19.3.0`에서 제거된 외부 사용자(foreign-user) 헬퍼를 기능 감지하도록 보완해, `omp 19.3.0+` 환경에서도 불필요한 호환성 경고 없이 MCP 서버 목록·토글·추가·새로고침이 정상 동작합니다.
- **Windows 타이틀바 창 제어 버튼 클릭 수정**: 프레임 없는(frameless) Tauri 창에서 최소화·최대화/복원·닫기 버튼 클릭이 Win32 캡처 및 `WM_SYSCOMMAND`로 정상 처리되도록 수정했으며, Windows 11 Snap Layouts 및 타이틀바 드래그·크기 조절도 그대로 유지합니다.
- **Windows 창 크기 조절 멈춤(프리징) 수정**: 리사이즈 중 Win32 프레임 동기화와 WebView 페인트 대기 경합을 해소해 창 크기를 조절할 때 화면이 멈추지 않고 부드럽게 반응합니다.
- **삭제·종료·휴면 채팅 "다른 곳에서 이미 열림" 점유 오류 수정**: 삭제된 세션을 깔끔하게 제거하고 유령 점유 항목으로 남지 않도록 차단했으며, 원자적 점유 검사(`rejectIfBusy`)와 사이드카 종료 대기를 적용해 새 봇 채팅과 종료·휴면 채팅이 잘못된 "다른 곳에서 이미 열림" 오류 없이 정상적으로 열리도록 수정했습니다.

<!-- en -->
### Improved

- **Inline chat questions & Question Inbox hub**: answer agent questions directly inside the active chat, while Question Inbox serves as a multi-chat overview hub with **Open in chat** navigation.
- **App-wide IPC / layout performance & Rust direct page IPC cutover (Phase F)**: moved page IPC direct routing to Rust `Route::Core` (`main` 0 / `core` 233 / `shell` 12, with `system:open-external` forwarding via core to the Node host) and eliminated resize, push-IPC, sidebar, and preview layout bottlenecks.

### Fixed

- **`omp 19.3.0` MCP compatibility**: feature-detect removed foreign-user helpers so MCP servers, toggling, adding, and reloading work cleanly on `omp 19.3.0+` without spurious compatibility warnings.
- **Windows frameless titlebar window controls**: track Win32 caption-button press capture and dispatch `WM_SYSCOMMAND` so Minimize, Maximize/Restore, and Close mouse clicks work reliably on Windows while preserving Windows 11 Snap Layouts and titlebar drag/resize.
- **Windows resize freeze**: eliminated Win32 frame synchronization and WebView paint contention during live window resizing so dragging window edges stays responsive.
- **Deleted / closed / dormant chat "already open elsewhere" occupancy**: evicted deleted sessions cleanly and blocked them from lingering as ghost occupied entries, with atomic `rejectIfBusy` checks and sidecar exit settling so fresh bot chats and closed or dormant chats open cleanly without false "already open elsewhere" errors.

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
