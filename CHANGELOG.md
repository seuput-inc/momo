# Changelog

## [0.18.80] - 2027-01-02

봇이 그룹 이전을 요청해도 데스크톱에 승인 카드가 나타나지 않던 문제를 고쳤어요.

이제 봇 관리 창을 열지 않아도 원래 컴퓨터에서 이전 요청을 검토할 수 있어요. Momo를 시작하거나 연결이 복구되면 대기 중인 요청을 확인하고, 요청을 불러오지 못하면 자동으로 다시 시도해요.

<!-- en -->

Fixed a bug that could hide the approval card on the desktop when a bot requested a group move.

You can now review the move on the original computer without opening the bot manager. Momo checks for pending requests at startup and after reconnecting, and retries automatically if a request fails to load.

## [0.18.79] - 2027-01-02

그룹에서 맡긴 작업의 결과가 봇의 개인 Home에만 남던 문제를 고쳤어요.

- **그룹 후속 대화** — 작업자가 질문하거나 결과를 보고할 때, 예약 작업이 끝날 때, 중단된 작업을 복구할 때 봇이 원래 그룹에서 대화를 이어 가요. 개인 Home이 닫혀 있어도 작동하고, Home에서 따로 맡긴 일은 비공개로 유지해요.
- **일시정지와 재개** — 봇을 일시정지하면 그룹에 전달할 후속 메시지를 보관해요. Momo를 다시 시작해도 봇을 재개할 때까지 기다리고, 이미 게시한 답변과 카드는 중복으로 올리지 않아요.
- **반복 점검** — 정기 점검이나 배포 후 확인 작업을 추가할 때 같은 보드에 비슷한 작업이 열려 있으면 재사용 후보를 알려 줘요. 새 작업은 그대로 만들고, 두 작업을 자동으로 합치지 않아요.
- **봇 작업 지침** — 모든 봇의 작업 보드 관리, 작업자 배정, 결과 보고 지침을 도구 설명과 일치시켰어요. 그룹에서 요청한 결과와 `momo_ui` 카드는 해당 그룹에 공유하고, Home에서 직접 받은 질문에는 비공개로 답하도록 안내해요.

<!-- en -->

Results from work assigned in a group now return to that group even when the bot’s private Home is closed.

- **Group follow-ups** — Bots continue the conversation in the original group when a worker asks a question or reports back, a scheduled task finishes, or interrupted work resumes. Work assigned separately in Home stays private.
- **Pause and resume** — Momo holds group follow-ups until you resume the bot, even across restarts. It skips replies and cards the bot has already posted.
- **Recurring checks** — When you add a recurring or post-release check, Momo suggests a similar open item on the same board for reuse if it finds one. It still creates the new item and leaves the two items separate.
- **Bot instructions** — Guidance for all bots now matches the tool descriptions for managing the board, assigning workers and reporting results. Bots are instructed to share results and `momo_ui` cards in the group that requested them and answer direct questions in Home privately.

## [0.18.78] - 2027-01-02

이미 종료된 작업자 때문에 그룹을 다른 기기로 옮길 수 없던 문제를 고쳤어요.

- **에이전트에게 그룹 이전 맡기기** — 그룹 소유자가 요청하면 에이전트가 `momo_room preview`로 이전 계획을 확인하고 `momo_room apply`로 승인을 요청해요. 소유자가 원래 데스크톱에서 한 번 클릭해 승인해야 이전이 시작돼요. 안전하게 멈출 수 있는 작업은 세션과 편집 내용을 보존한 채 일시 중단하고 이전 후 자동으로 재개해요.
- **작업자 종료 확인** — 작업자 탭을 닫을 때 같은 작업자의 종료를 중복으로 확인하지 않아요. 그룹을 옮기기 전에 남아 있는 배정을 다시 확인하고, 연결된 기기에서 작업자 시작 요청을 철회한 경우 해당 기기의 확인을 받은 뒤에만 예약을 해제해요.
- **그룹 보드** — 멤버별로 실행 중인 작업자 수를 멤버 필터 메뉴에서 확인할 수 있어요. 봇이 새 작업을 등록할 때 제목 앞에 `[버그]`, `[개선]`처럼 작업 종류를 표시하도록 안내해요.
- **그룹 채팅** — 봇이 보낸 `momo_ui` 카드를 메시지와 함께 접고 펼칠 수 있어요. 질문에 첨부한 사진은 질문 옆에 표시하고, 연결된 기기에서 보낸 사진은 그룹에 저장해요. 그룹 밖의 봇과 주고받은 메시지와 보고에는 발신과 수신을 표시해요. 최종 답변이 게시되지 않으면 작성한 봇에게 이유를 알려 줘요.
- **기기 간 메시지** — 연결된 기기에서 실제로 실행 중인 봇의 Home으로 메시지를 보내요. 업데이트 후 다시 시작하면 수신 기록에 없는 메시지와 첨부 파일만 다시 보내요.
- **검증** — 그룹 이전과 메시지 재전송 테스트를 추가했어요. 여러 테스트를 함께 실행해도 한 테스트에서 답장을 기다리는 동안 다른 테스트의 보고가 막히지 않도록 분리했어요.

<!-- en -->

Workers that have already stopped no longer prevent you from moving a group to another device.

- **Agent-assisted group transfers** — At the group owner’s request, an agent checks the plan with `momo_room preview` and requests approval with `momo_room apply`. The move starts only after the owner approves it with one click on the original desktop. Momo pauses work that can safely stop, preserves sessions and edits, and automatically resumes that work after the move.
- **Worker exit checks** — Momo avoids duplicate exit checks when a worker tab closes and checks for stale assignments before a move. If a worker launch on a paired device is rolled back, Momo waits for that device to confirm the rollback before releasing the reservation.
- **Group board** — Open the member filter to see how many workers each member is running. Momo also asks bots to start new task titles with a tag for the type of work.
- **Group chat** — Expand or collapse a bot’s `momo_ui` cards with its message. Pictures stay visible alongside questions, and the group keeps a copy of pictures sent from paired devices. Messages and reports exchanged with bots outside the group show whether they were sent or received. If a final reply doesn’t appear in the group, Momo tells the bot why.
- **Messages across devices** — Momo routes messages to the bot’s active Home on the paired device. After restarting for an update, Momo checks delivery receipts and retries only unconfirmed messages and attachments.
- **Checks** — New tests cover group transfers and message redelivery. Tests now use separate message queues so waiting for a reply in one test can’t block reports in another.

## [0.18.77] - 2027-01-02

그룹 보드에서 멤버별로 실행 중인 작업자 수를 확인하고, Telegram과 Discord에서 봇에게 개인 메시지로 일을 맡길 수 있어요.

- **그룹 보드** — 다른 기기의 멤버까지 한곳에서 보고 원하는 멤버의 작업만 골라 볼 수 있어요. 실행 중인 작업자가 0명이어도 경고를 띄우지 않아요. 기기가 오프라인일 때와 최신 작업자 수를 확인할 수 없을 때를 구분해서 표시해요.
- **작업 기록과 복구** — 그룹에서 맡긴 일은 담당 봇의 보드에 기록해요. 보드가 연결되기 전의 채팅 활동도 반영해요. 중단된 작업을 복구할 때 같은 작업자를 연달아 깨우지 않아요. 결과가 도착하면 검토로 넘기고, 복구에 실패하면 이유와 함께 대기 상태로 남겨요.
- **개인 메시지와 답장** — 허용한 사용자가 Telegram이나 지정한 Discord DM 채널로 메시지를 보내면 봇이 루틴을 시작할 수 있어요. 외부로 답장을 보낼 때마다 받는 사람과 내용을 보여 주고 승인을 요청해요. 승인한 답장은 원래 대화로 한 번만 보내요.
- **채팅에서 설치하기** — 스킬과 MCP 서버를 설치하기 전에 출처와 적용 범위, 보안 검사 결과를 확인할 수 있어요. 서버에 검사 결과가 없을 때도 알려 줘요. `momo_ui` 카드에서 MCP 로그인과 연결 상태를 바로 확인할 수 있어요.
- **스킬 학습** — 도구를 사용하지 않는 모델이 끝난 작업을 검토해 재사용할 절차를 찾아요. 같은 범위의 검토 사이에 간격을 두고 학습한 스킬을 범위별로 최대 16개까지 관리해요. 채팅에서 변경 내역을 확인하고 되돌릴 수 있어요.
- **미리보기 로그인** — 여러 에이전트에서 직접 로그인, 내장 프레임, 통합 로그인(SSO)에 쓸 주소를 지정할 수 있어요. 매번 주소를 확인하고 승인하면 별도의 비공개 창에서 비밀번호를 채워요. 에이전트에게 비밀번호를 보여 주지 않고 사용자가 직접 제출해요.
- **대화 요약과 도구 로딩** — 설정에서 Direct API 프로필의 컨텍스트 요약 모델을 따로 고를 수 있어요. MCP 도구는 필요할 때 찾고 확장 요청 화면도 요청이 들어올 때 불러와요.
- **코드 작업** — Rust의 문자열, 주석, 수명 표기 때문에 괄호가 맞지 않는다고 잘못 알리던 문제를 고쳤어요. 에이전트가 여러 단계로 도구를 실행할 때 같은 세션 안에서만 중간 결과를 이어 쓰고 보관 시간과 메모리 사용량을 제한해요.
- **봇과 작업자 안내** — 봇과 작업자가 문제의 원인을 찾아 고치고 재발 여부를 확인하도록 안내해요. 봇 도구 설명에 답장 승인 절차도 명시했어요.
- **검증** — 지정한 창으로만 알림이 가는지, 요청 화면이 늦게 열려도 조작할 수 있는지, 복구에 실패한 작업자마다 대기 사유가 기록되는지 확인하는 테스트를 보강했어요. macOS에서 임시 파일 만료 테스트가 다른 테스트의 영향을 받지 않도록 분리했어요.

<!-- en -->

You can now see each member’s running worker count on the group board and give bots tasks in private Telegram and Discord messages.

- **Group board** — View members across devices and filter tasks by member. A count of zero no longer triggers a warning. Separate labels tell you when a device is offline or its current count is unavailable.
- **Task history and recovery** — Delegated work stays on the assigned bot’s board. Momo preserves local chat activity while the board connects and avoids repeatedly waking the same worker during recovery. Results go to review. If recovery fails, the task waits with the reason attached.
- **Private messages and replies** — Messages from allowed users on Telegram or in a designated Discord DM channel can start a bot routine. Review the recipient and text before approving each outgoing reply. Momo sends it to the original conversation and prevents duplicate sends.
- **Installing from chat** — Review the source, scope and available security findings before installing a skill or MCP server. Momo tells you when a server has no scan results. Follow MCP sign-in and connection status on a `momo_ui` card.
- **Skill learning** — A model with no tools reviews completed work for reusable steps. Momo spaces out reviews and manages up to 16 learned skills per scope. You can inspect and undo changes in chat.
- **Preview sign-in** — Across agent backends, you can specify addresses for direct sign-in, embedded forms and single sign-on (SSO). Review the addresses and approve each fill in a separate private window. The password stays hidden from the agent, and you submit the form yourself.
- **Conversation summaries and tool loading** — Choose a separate context summary model for your Direct API profile in Settings. Momo discovers MCP tools on demand and loads extension dialogs when a request arrives.
- **Coding** — Rust strings, comments and lifetimes no longer trigger false bracket warnings. Agents can reuse intermediate tool results within the same session, with limits on retention time and memory use.
- **Bot and worker guidance** — Momo asks bots and workers to address the cause of a recurring problem and verify the fix. Bot tool descriptions also explain how to approve replies.
- **Checks** — Tests now cover notifications reaching only the intended window, controls becoming available in deferred dialogs and recorded reasons for each failed worker recovery. Temporary file expiry tests on macOS run in isolation to avoid interference from other tests.

## [0.18.76] - 2027-01-02

미리보기에서 화면 요소를 선택해 주석을 달고, 에이전트에게 맡긴 페이지 제어권을 즉시 되찾을 수 있습니다.

- **미리보기와 입력 양식** — 제어 승인은 선택한 페이지에서 한 번만 유효합니다. `momo_ui` 양식은 입력란에 들어가거나 나올 때 검사 결과를 보여 주고 제출 상태를 알려 줍니다.
- **그룹 보드** — 그룹장이 멤버 자격을 확인한 뒤 다른 기기에 있는 멤버 봇의 작업 보드도 읽기 전용으로 조회할 수 있습니다(`roomBoard`).
- **그룹 이전** — 봇에 허용된 MCP 서버만 이전 대상에 포함하고 민감한 정보 없이 오류 원인을 보여 줍니다. 원격 작업이 끝났음을 확인한 뒤에만 점유를 해제하고 대기 중인 작업은 유지합니다.
- **일회성 작업자** — 결과를 수거하면 탭을 닫고 대화를 사이드바에 자동 보관합니다. 등록하지 않은 빈 임시 폴더는 숨깁니다.
- **OMP 복구** — 최소 버전보다 오래된 OMP를 복구할 수 있습니다. OMP 상태 때문에 다른 백엔드의 작업자를 열지 못하던 문제도 수정했습니다.
- **Windows 로그인** — 로컬 OMP 계정을 추가할 때 별도 프로필로 로그인을 시작하고 런타임이 준비되기 전에 15초 만에 시간 초과되던 문제를 수정했습니다.
- **계정 풀** — 인증이 만료되거나 취소된 계정(`revoked`, `401`, `invalid_grant`)은 건너뛰고 다음 계정으로 작업을 이어갑니다.
- **임시 작업 공간** — 사용이 끝난 임시 폴더의 잠금을 해제하고 폴더 승인과 취소를 한 번에 하나씩 처리합니다.
- **디스크 정리** — 병합 직후 사용이 끝난 `target/`을 회수합니다. 입력 이력과 캐시를 구분하고 링크와 검토 중인 작업을 보호합니다. macOS에서는 여유 공간이 15 GiB 미만이면 유휴 빌드를 조기에 정리하고 완료된 검사 기록은 24시간 후 만료합니다.
- **외장 드라이브** — `MOMO_WORKSPACES_HOME`, `MOMO_CHECKS_DIR`, `CARGO_TARGET_DIR`로 작업 공간, 검사 기록, 빌드 위치를 따로 지정할 수 있습니다. macOS에서 드라이브가 분리되면 쓰기를 차단하고 소켓 경로가 104바이트 한도에 걸리면 짧은 경로를 사용합니다.
- **개발 도구** — Rust의 `momo-package-probe`를 `momo package-layout`에 연결해 앱 패키지를 오프라인으로 검사합니다. Blood로 릴리즈 파일과 저장된 화면을 검사하는 실험 도구를 추가했습니다.
- **빌드 검증** — `dev`에 푸시하면 GitHub Actions의 무료 러너에서 Ubuntu, Windows, macOS 검사를 실행합니다. Clippy 검사도 이곳으로 옮겨 로컬 푸시 전에 `clippy-target` 폴더를 만들지 않습니다.

<!-- en -->

You can now annotate individual elements in Preview and take back control of the page from an agent immediately.

- **Preview and forms** — Each approval grants control of the selected page once. Forms in `momo_ui` show validation results when you enter or leave a field and report submission status.
- **Group boards** — Once the group owner verifies membership, members can read other bots’ work boards across devices through `roomBoard`.
- **Group transfers** — Transfers respect MCP permissions and explain errors without exposing sensitive details. Momo clears remote assignments only after confirming the work has ended and preserves waiting tasks.
- **One-time workers** — Momo closes the tab and archives the chat in the sidebar once it collects the result. Empty, unregistered temporary folders stay hidden.
- **OMP recovery** — Momo can repair OMP installations below the minimum version. OMP issues no longer prevent you from opening workers that use other backends.
- **Windows sign-in** — Adding a local OMP account now starts sign-in in an isolated profile and avoids the 15-second timeout while the runtime starts.
- **Account pools** — When authentication expires or is revoked (`revoked`, `401`, `invalid_grant`), Momo skips that account and continues with the next one.
- **Temporary workspaces** — Momo releases scratch folder locks after use and processes folder approvals and cancellations one at a time.
- **Disk cleanup** — Momo reclaims unused `target/` folders right after a merge, keeps input history separate from caches and protects links and work under review. On macOS, cleanup starts early for idle builds below 15 GiB of free space, and completed check records expire after 24 hours.
- **External drives** — Set workspace, check and build locations separately with `MOMO_WORKSPACES_HOME`, `MOMO_CHECKS_DIR` and `CARGO_TARGET_DIR`. On macOS, Momo blocks writes to unmounted drives and switches to a shorter socket path at the 104-byte limit.
- **Developer tools** — The `momo package-layout` command uses Rust’s `momo-package-probe` to inspect app packages offline. New experimental Blood tools check release files and saved screen captures.
- **Build checks** — Pushes to `dev` now run checks on free Ubuntu, Windows and macOS runners in GitHub Actions. Clippy runs there too, so the local pre-push hook no longer creates a `clippy-target` folder.

## [0.18.75] - 2027-01-01

이제 홈 대화가 없는 봇도 그룹과 함께 다른 기기로 옮길 수 있습니다.

- **그룹 이전** — 봇의 월별 메모리 일지를 함께 옮깁니다. 이전 대상 목록에는 오프라인 멤버를 표시하고 탈퇴한 멤버는 제외합니다. 봇을 삭제하면 진행 중인 그룹 응답을 중단하고 멤버 목록에서 제거합니다.
- **미리보기** — 프로필에 사이트별 비밀번호를 저장할 수 있습니다. 매번 사용자가 승인한 뒤에만 Momo가 별도의 비공개 창에 비밀번호를 입력합니다. 로그인 버튼은 직접 눌러 주세요.
- **작업 보드** — 병합대기, 미공개, 병합 확인 불가를 구분하고 자동 검사 결과를 기다리는 작업은 진행 중으로 표시합니다. 작업자가 사라지면 홈에 한 번만 알립니다.
- **작업자와 대화** — 이 기기를 직접 지정해도 같은 메모리 기준으로 작업을 시작하고 실행 중인 작업자 수를 모두 표시합니다. 추가 지시를 보내거나 계정을 바꿔도 작업 요청의 수신 기록을 유지합니다. 대화 기록을 확인할 수 없으면 작업자 탭을 자동으로 닫지 않습니다.
- **답변 처리** — 대화 ID가 바뀌어도 전달된 답변을 추적하고, 더 이상 유효하지 않은 답변으로 작업자를 다시 깨우지 않습니다.
- **Windows 디스크 정리** — 병합을 마친 작업자의 Rust 빌드 폴더가 더 이상 쓰이지 않는지 확인한 뒤 자동으로 정리합니다.
- **빌드** — 미리보기 관련 파일이 빌드 목록에서 빠져 앱 빌드가 중단되던 문제를 수정했습니다.

<!-- en -->

You can now move bots without a Home chat to another device along with their group.

- **Group transfers** — Monthly memory journals move with each bot. The transfer list includes offline members and excludes former members. Deleting a bot stops its current group reply and removes it from the member list.
- **Preview** — You can save site passwords in a profile. Each time you approve a request, Momo fills in the password in a separate private window. Click the sign-in button yourself.
- **Work board** — The board distinguishes work awaiting a merge from unpublished work and cases where it cannot verify a merge. Work waiting for automated checks stays in progress. Home gets one notification when a worker goes missing.
- **Workers and chats** — Choosing this device explicitly applies the same memory limits as opening a worker locally by default. The worker count includes all running workers. Momo keeps a record of received assignments across follow-up instructions and account switches. Worker tabs stay open if Momo cannot verify the chat history.
- **Replies** — Momo tracks delivered replies even when a chat ID changes. Obsolete replies no longer wake a worker.
- **Windows disk cleanup** — After a worker’s changes are merged, Momo automatically cleans up its Rust build folder once it verifies the folder is no longer in use.
- **Builds** — Fixed a build failure caused by a missing entry for a Preview file.

## [0.18.74] - 2027-01-01

대화를 시작하거나 MCP 도구를 검색할 때 서버에 도구 목록을 요청하는 횟수를 줄였습니다.

- **MCP 도구** — 모든 백엔드가 같은 기준으로 서버를 검색하고 도구 요약을 재사용합니다. Direct API에서 `momo_find`를 사용할 때는 도구를 선택한 뒤에 해당 서버에서 상세 정보를 불러옵니다.
- **OMP** — OMP 19.9.1과의 호환성을 확인하고 최소 요구 버전을 19.9.0으로 올렸습니다. 이미지와 음성 생성 설정이 통합됐습니다. 기존에 `generate_image.enabled`, `speechgen.enabled` 또는 도구별 승인 설정을 변경했다면 생성 전에 `media.enabled`와 `tools.approval.media`를 확인하세요.

<!-- en -->

Momo now makes fewer requests for tool lists when you start a chat or search for MCP tools.

- **MCP tools** — All backends now use the same server discovery rules and reuse tool summaries. When you use `momo_find` with Direct API, Momo fetches tool details from the relevant server after you select a tool.
- **OMP** — We verified compatibility with OMP 19.9.1 and raised the minimum version to 19.9.0. Image and speech generation now share settings. If you customized `generate_image.enabled`, `speechgen.enabled` or per-tool approvals, review `media.enabled` and `tools.approval.media` before generating media.

## [0.18.73] - 2027-01-01

이제 페어링한 모든 기기와 그 기기의 봇이 별도 승인 없이 서로 메시지를 주고받을 수 있습니다.

- **봇과 그룹 대화** — 다른 기기에 있는 봇에게 직접 메시지를 보내거나 그룹 대화에 글을 올릴 수 있습니다. 이전 버전의 설정을 그대로 읽고, 봇 일시 정지와 파일 접근, 그룹 초대 및 이전 권한은 유지합니다.
- **의존성과 라이선스** — Three.js, Mermaid, 메모리 검색에 쓰는 토크나이저와 Rust 라이브러리를 업데이트했습니다. Mermaid 13에 포함된 제3자 라이선스 고지를 보완했습니다.
- **배포 준비** — Rust 도구 설치 작업을 업데이트하고, 배포 전에 열린 풀 리퀘스트와 보안 알림을 확인해 반영하거나 보류한 이유를 기록하도록 했습니다.

<!-- en -->

All paired devices and their bots can now exchange messages without separate approval.

- **Bots and group chats** — You can message bots directly and post to groups on another paired device. Momo reads settings from earlier versions and preserves bot pauses and permissions for files, group invitations and transfers.
- **Dependencies and licenses** — We updated Three.js, Mermaid, the tokenizer used for memory search and several Rust libraries. The third-party notices now cover the libraries bundled with Mermaid 13.
- **Release preparation** — We updated the action that installs the Rust toolchain. Before each release, we now review open pull requests and security alerts and record what we included or deferred and why.

## [0.18.72] - 2026-12-31

저장된 대화 본문을 검색하고 이전에 비슷한 문제를 어떻게 해결했는지 찾을 수 있습니다.

- **대화** — 데스크톱에서는 첫 번째 추천 문구를 빈 입력란에, 나머지 두 개를 한 줄에 표시합니다. 터치 화면에서는 세 문구를 모두 입력란 위에 표시합니다. 첨부 파일은 연결된 세션을 모두 삭제할 때까지 보관합니다.
- **에이전트** — 반복되는 도구 출력을 줄이고 항목별 토큰 사용 비중을 보여 줍니다. Direct API는 파일을 수정하기 전에 변경 여부를 확인하고 문서의 일부를 미리 읽을 수 있습니다. 완료한 작업을 검토해 스킬을 개선하고 이전 버전으로 되돌릴 수 있습니다.
- **봇과 작업 보드** — 관련 작업과 후속 조치를 한 항목으로 묶고 진행 상황과 비교 결과를 시각적으로 보여 줍니다. 복구 후 이미 결과를 전달한 작업을 완료 처리합니다.
- **로그인과 업데이트** — 선택한 기기에서 Google AI Ultra 동의를 다시 시도할 수 있습니다. Windows에서는 시작 파일 손상을 진단하고 검증된 설치 프로그램으로 복구를 한 번 더 시도합니다.
- **저장 공간과 메모리** — 바뀐 화면만 모아서 저장합니다. 삭제가 확인된 세션의 사용하지 않는 임시 파일을 정리하고 재개할 수 있는 작업 파일은 보존합니다. 디스크 공간을 기다리는 동안 실행 가능한 검사와 메모리 부족 시 승인된 정리 작업이 진행될 수 있습니다.
- **배포 검사** — Mac 테스트를 나눠 실행하고 배포 준비 중 같은 커밋의 검사가 끝났는지 다시 확인합니다.

<!-- en -->

You can now search saved conversations for solutions to similar problems.

- **Chat** — On desktop, the first suggestion appears in the empty input and the other two share one row. Touch screens show all three above the input. Momo keeps attachments until you delete every session that uses them.
- **Agents** — Momo trims repeated tool output and shows how token use breaks down. Direct API checks for changes before editing files and can preview part of a document. Agents can review completed work to improve skills and roll back revisions.
- **Bots and work board** — Bots group related work and follow-ups in one item and use visuals for progress reports and comparisons. After recovery, Momo marks work complete if the worker already delivered its result.
- **Sign-in and updates** — You can retry Google AI Ultra consent on the selected device. On Windows, Momo diagnoses damaged startup files and retries recovery once with a verified installer.
- **Storage and memory** — Momo batches screen saves and skips unchanged snapshots. It clears unused temporary files after confirming session deletion and preserves files for work you can resume. Smaller checks can run while others wait for disk space, and approved cleanup can proceed under memory pressure.
- **Release checks** — Mac tests run in parallel groups, and release preparation checks again for newly finished checks on the same commit.

## [0.18.71] - 2026-12-31

Windows에서 업데이트 후 Momo를 다시 열기 전에 실행에 필요한 파일이 모두 설치됐는지 확인합니다.

- **Windows 업데이트** — 기존 파일이 사용 중이면 설치를 중단해 기존 앱을 보호합니다. 필수 파일이 빠진 상태에서는 앱을 다시 실행하지 않습니다.
- **할 일** — 할 일마다 현재 담당 세션과 진행 중인 검토를 표시하고, 세션을 연결한 시점부터 사용한 토큰과 실제 작업 시간을 집계합니다. 한 세션은 한 번에 한 가지 할 일만 맡습니다. 이전에 여러 할 일에 연결한 세션은 다른 할 일이 남아 있으면 계속 유지합니다.
- **그룹 대화** — 봇이 다른 봇에게 연달아 보낸 메시지도 받는 봇의 이름이 보이고 본문은 접힌 상태로 유지됩니다.
- **자동 정리** — 원격 저장소의 기본 브랜치를 확인할 수 없거나 세션 기록이 손상된 경우 해당 작업 폴더를 보존합니다.

<!-- en -->

On Windows, Momo now checks that all required files are installed before restarting after an update.

- **Windows updates** — If files are still in use, the installer stops to protect your existing installation. It won’t restart Momo if required files are missing.
- **Tasks** — Each task shows its current session and active reviews, along with tokens used and time spent working since the session was assigned. A session can take on one task at a time. If a session was already shared across tasks, it stays open while another task still needs it.
- **Group chats** — Consecutive messages from one bot to another stay collapsed and show the recipient’s name in the header.
- **Automatic cleanup** — Momo keeps the working folder if it can’t confirm the remote repository’s default branch or if session records are damaged.

## [0.18.70] - 2026-12-31

봇 그룹에서 내 답변이 필요한 작업이 목록 맨 위에 오고, 어떤 봇이 작업 중인지 다시 확인할 수 있습니다.

- **그룹 질문** — 질문을 바로 전달할 수 없으면 전달이 가능해지는 즉시 다시 시도합니다. 대화 이름이나 저장 경로가 바뀌어도 내 답변을 기다리는 질문이 사라지거나 중복으로 오지 않습니다.
- **작업 순서** — 그룹 보드와 봇 홈, 할 일 목록에서 답변이 필요한 작업을 먼저 보여 줍니다. 그 아래에는 진행중, 검토중, 병합대기, 대기, 예정, 완료 순으로 정렬합니다. 모바일에서도 순서가 같습니다.
- **작업 중인 봇** — 그룹 목록과 사이드바, 탭에서 작업 중인 구성원을 다시 표시합니다. 모바일에서도 그룹을 열어 구성원별로 백그라운드에서 실행 중인 작업을 확인할 수 있습니다.
- **코드 검토** — 위험이 낮은 변경은 관련 검사를 통과하면 조율 봇이 바로 병합합니다. 위험이 높은 변경만 별도의 검토 봇에 맡깁니다.

<!-- en -->

Bot groups now list tasks that need your answer first and once again show which bots are working.

- **Group questions** — If Momo can’t deliver a question right away, it retries as soon as it can. Renaming a chat or changing its file path no longer causes questions awaiting your answer to disappear or arrive twice.
- **Task order** — Group boards, bot Home and to-do lists put tasks that need your answer first, followed by In progress, In review, Ready to merge, Waiting, Planned and Done. Mobile uses the same order.
- **Bot activity** — The group list, sidebar and tabs once again show which members are working. On mobile, open a group to see each member’s background tasks.
- **Code review** — Coordinating bots merge low-risk changes as soon as the relevant checks pass. They send only high-risk changes to a separate reviewer.

## [0.18.69] - 2026-12-31

설정에서 Momo가 최근에 삭제한 작업 폴더와 브랜치, 삭제 이유를 확인할 수 있습니다.

- **최근 삭제 기록** — ‘자동 정리’에서 최근 50건의 정리 시각과 이유를 확인할 수 있습니다. 각 기록에는 폴더와 브랜치 중 무엇을 삭제하고 무엇을 남겼는지 표시합니다.
- **작업자 중지** — 봇 홈에서 작업자를 직접 중지하면 해당 작업이 일시정지 상태로 남습니다. Momo를 다시 열어도 작업자가 자동으로 재개되지 않습니다.
- **임시 파일** — 작업자 탭을 닫거나 디스크를 정리해도 작업이 끝나지 않았거나 완료 여부를 알 수 없으면 임시 파일을 보관합니다. 보관 표시가 있는 임시 폴더도 그대로 남깁니다.
- **작업 보드** — 봇이 작업을 ‘검토중’이나 ‘병합대기’로 직접 표시할 수 있습니다. 작업자 탭을 닫아도 이 표시가 유지됩니다.
- **Windows 폴더 첨부** — 다른 프로그램이 사용 중인 파일 때문에 폴더를 첨부할 수 없을 때 파일을 닫고 다시 시도하도록 안내합니다.
- **홈 레포** — 프로젝트를 찾을 때 Git 저장소 밖의 폴더에서는 불필요하게 Git을 실행하지 않습니다. Windows에서는 Git이 늦게 시작해도 조회를 마칠 수 있도록 대기 시간을 늘렸습니다.

<!-- en -->

In Settings, you can now see which work folders and branches Momo recently deleted and why.

- **Recent deletions** — Automatic cleanup shows when and why Momo made each of the last 50 deletions. Each entry lists separate results for the folder and the branch.
- **Stopping workers** — Stopping a worker from bot Home pauses its task. The worker stays paused when you reopen Momo.
- **Temporary files** — Closing a worker tab or freeing up disk space now preserves temporary files for unfinished tasks and tasks whose completion Momo can’t confirm. Momo also keeps temporary folders marked for retention.
- **Work board** — Bots can mark tasks as In review or Ready to merge. These labels stay in place when you close the worker tab.
- **Folder attachments on Windows** — If another program is using a file and blocking a folder attachment, Momo prompts you to close the file and try again.
- **Home repo** — When looking up a project, Momo skips unnecessary Git commands for folders outside Git repositories. On Windows, Momo allows more time for the lookup when Git starts slowly.

## [0.18.68] - 2026-12-31

Momo 데스크톱 앱에서 일반 채팅, 봇 대화, 그룹 채팅에 폴더를 첨부할 수 있습니다.

- **폴더 검토** — 보내기 전에 받는 대상과 파일 목록, 용량을 확인할 수 있습니다. 비밀번호나 접근 키가 들어 있을 수 있어 기본으로 제외한 파일은 이번 전송에만 선택해 넣을 수 있습니다.
- **기기 간 전송** — 폴더와 10 MiB가 넘는 파일은 나눠 보냅니다. 연결이 끊겨도 같은 내용을 다시 보내면 이어서 전송할 수 있습니다. 전송 한도는 압축 전 10 GiB, 10만 항목입니다. 두 기기 모두 폴더 전송을 지원하는 버전이 필요합니다.
- **받은 파일** — 같은 컴퓨터의 세션끼리는 경로만 전달합니다. 다른 기기에서 받은 사본은 ‘폴더 및 받은 파일’에서 위치를 확인하거나 삭제할 수 있습니다.
- **그룹 첨부** — 메시지나 받는 대상이 바뀌면 폴더를 다시 확인합니다. 봇끼리 주고받는 비공개 첨부는 원래 질문과 수신자를 확인한 뒤 전달합니다.
- **그룹 채팅** — 다른 기기의 멤버가 최근 질문 없이도 글을 올릴 수 있도록 게시 확인 절차를 조정했습니다. 그룹 이전 화면에서는 리더 후보를 봇마다 한 번씩 표시합니다.
- **메시지 입력** — 답변이 이어지는 동안 입력 지연을 줄이기 위해 화면 밖의 애니메이션과 작업 목록 갱신을 줄였습니다.
- **작업 보드** — 할 일 목록, 봇 홈, 그룹에서 상태를 예정, 진행중, 대기, 검토중, 병합대기, 완료로 통일했습니다. 답변이 필요한 질문은 대기 맨 위에 표시하고, 봇이 검토나 병합만 남은 일을 대기로 바꾸지 않도록 안내했습니다.
- **작업자 탭** — 진행 중인 작업자 탭을 직접 닫으면 그 탭을 연 세션에 한 번만 알리도록 했습니다. 연결된 컴퓨터를 조회할 수 없을 때도 확인된 작업자는 목록에 표시하고 일부 결과임을 알립니다.
- **탭 복원** — 이전 버전에서 연 작업자 탭도 대화 기록과 대조해 끝난 작업의 탭을 자동으로 닫도록 했습니다. 직접 글을 썼거나 초안이 남은 탭은 열어 둡니다.
- **작업자 대기열** — 여러 작업자가 동시에 시작할 때 각 작업자에게 한 자리만 배정합니다. 복원된 작업자는 완료 보고가 원래 요청한 대화에 전달됐는지 확인한 뒤 자리를 비웁니다.
- **Codex 전체 허용** — 봇 홈을 제외한 전체 허용 작업에서 Codex가 승인 사유를 적지 않고 추가 권한도 요청하지 않으면 Momo가 강제 삭제를 포함한 로컬 명령을 건별로 자동 승인합니다. 직접 정한 확인 규칙이나 관리 설정이 있거나, Codex가 사유를 제시하거나, 버전이 0.180.0 미만이면 계속 확인을 요청합니다.
- **홈 레포 진단** — 다른 기기에서 연 봇이 홈 레포에 접근하지 못한 원인을 조사할 수 있도록 프로젝트 조회가 실패한 단계와 오류 유형, 소요 시간을 기록합니다.
- **작업 폴더** — 자동 정리 전에 계획 단계까지 포함해 아직 끝나지 않은 작업과 연결된 폴더와 브랜치를 확인해 남겨 둡니다. 정리로 삭제한 폴더와 브랜치는 기록합니다.
- **디스크 정리** — 공간이 부족해 자동 정리를 했지만 비울 것이 없으면 5분마다 하던 재시도를 한 시간 미룹니다. 여유 공간이 급격히 줄면 다음 확인 때 정리를 재개합니다.
- **임시 파일** — 앱을 재시작하거나 업데이트한 뒤 저장된 작업을 이어갈 때 작업자가 쓰던 임시 폴더를 다시 사용하도록 했습니다.
- **복원본** — Mac과 Windows에서 Momo를 종료한 뒤 복원본을 만드는 별도 도구와 복원 안내를 추가했습니다. Mac에서는 통신 소켓을 건너뛰고, 소유권이 꺼진 APFS 드라이브에는 별도 옵션으로 일부 인증 파일을 제외하고 저장할 수 있습니다.

<!-- en -->

You can attach folders to regular chats, bot conversations and group chats in the Momo desktop app.

- **Folder review** — Check the destination, file list and size before sending. Files flagged as possibly containing passwords or access keys are left out by default. You can include selected files for one transfer.
- **Device transfers** — Momo sends folders and files larger than 10 MiB in parts. If the connection drops, retrying with the same contents can resume the transfer. Each transfer allows up to 10 GiB before compression and 100,000 entries. Both devices need a version that supports folder transfers.
- **Received files** — Sessions on the same computer share a path. Use “Folders and received files” to locate or delete copies received from another device.
- **Group attachments** — Momo asks you to review folders again if the message or recipients change. It checks the original question and recipients before delivering private attachments between bots.
- **Group chats** — Adjusted post confirmation so members on paired computers can post without a recent question. Each eligible bot appears once in the list of potential leaders when moving a group.
- **Typing** — To reduce typing delays while replies stream in, Momo skips more offscreen animations and updates task lists less often.
- **Work board** — The task list, bot Home and groups now use six labels across all views (Planned, In progress, Waiting, In review, Ready to merge and Done). Questions appear first under Waiting. Bots are instructed to keep items out of Waiting when only review or merging remains.
- **Worker tabs** — Manually closing an active worker tab now sends a single notice to the session that opened it. If a paired computer can’t be queried, Momo lists the workers it could confirm and marks the results as partial.
- **Restoring tabs** — Momo checks conversation history to identify and close tabs for finished workers, including those opened in earlier versions. Tabs where you wrote a message or left a draft stay open.
- **Worker queue** — Each worker counts once when several start together. A restored worker frees its slot after Momo confirms that the original chat received the completion report.
- **Codex Full Access** — In Full Access sessions outside bot Home, Momo automatically approves individual local commands, including forced deletions, when Codex asks without giving a reason or requesting extra permissions. You still get a prompt if you set confirmation rules, managed settings apply, Codex gives a reason, or you use a version older than 0.180.0.
- **Home repo diagnostics** — To help investigate why a bot opened from another device can’t access its Home repo, Momo logs the failed step, error type and elapsed time when a project lookup fails.
- **Work folders** — Automatic cleanup checks for unfinished work, including planned items, and keeps the associated folders and branches. Momo records which folders and branches it removes.
- **Disk cleanup** — If low-space cleanup finds nothing to remove, Momo pauses its five-minute retries for an hour. A sharp drop in free space triggers a retry at the next check.
- **Temporary files** — Workers can reuse their temporary folders when you resume saved work after restarting or updating Momo.
- **Backups** — Added standalone tools and restore instructions for backing up Momo on Mac and Windows while the app is closed. The Mac tool skips communication sockets. A separate option lets you back up to an APFS drive with ownership disabled while excluding certain credential files.

## [0.18.67] - 2026-12-30

그룹과 봇을 대화 기록, 첨부 파일, 작업 보드와 함께 다른 기기로 옮길 수 있습니다.

- **그룹 이전** — 옮길 내용을 미리 확인할 수 있습니다. 이전을 막는 문제와 해결 방법을 한국어로도 안내합니다.
- **그룹 리더** — 여러 글이 대기 중이면 오너의 글을 먼저 처리하고 완료 보고는 묶어서 읽습니다. 각 봇이 누구의 글을 처리 중인지도 표시합니다.
- **답변 알림** — 봇이 오너에게 쓴 답변이 그룹 채팅에 게시되지 않으면 알려 줍니다.
- **이미지 번호** — 그룹 채팅에 이미지를 첨부하면 커서 위치에 번호 태그가 붙습니다. 이미지를 빼면 나머지 번호도 맞춰집니다.
- **채팅 화면** — 새 메시지가 올 때 화면이 위로 밀리던 문제를 추가로 수정했습니다.
- **메시지 입력** — 입력 지연을 줄이기 위해 그룹 채팅과 작업 보드가 바뀐 부분 위주로 화면을 갱신하도록 했습니다.
- **홈 레포** — 다른 기기에서 봇을 열어도 봇이 있는 컴퓨터의 홈 레포를 사용합니다.
- **작업 탭** — 탭을 복원할 때 이미 끝난 봇 작업의 탭을 자동으로 닫도록 했습니다. 직접 글을 쓴 탭은 열어 둡니다. 이전 버전에서 연 탭은 자동으로 닫히지 않을 수 있습니다.
- **디스크 정리** — 병합을 마친 작업은 탭을 닫지 않아도 탭이 쉬는 동안 빌드 파일을 정리합니다.

<!-- en -->

You can move a group and its bots to another device along with their conversations, attachments and work boards.

- **Group transfers** — Preview what will move. Instructions for resolving transfer issues are now also available in Korean.
- **Group leaders** — Leaders handle the owner’s queued messages first and read completion reports together. You can see whose message each bot is working on.
- **Reply notices** — Momo lets you know if a bot writes a reply to the owner but it doesn’t appear in the group chat.
- **Image numbers** — Attaching images in a group chat adds numbered tags at the cursor. Removing an image renumbers the remaining tags.
- **Chat scrolling** — Addressed another case where a new message could make the chat jump up.
- **Typing** — To reduce typing delays, Momo redraws unchanged parts of group chats and work boards less often.
- **Home repo** — When you open a bot from another device, it uses the Home repo on the computer where it runs.
- **Work tabs** — When restoring tabs, Momo automatically closes tabs for completed bot tasks. Tabs where you wrote a message stay open. Tabs opened in earlier versions may not close automatically.
- **Disk cleanup** — Momo can clean up build files after a merge even if the task’s tab is still open and idle.

## [0.18.66] - 2026-12-30

새 메시지가 올 때 그룹 채팅 화면이 위로 밀리던 문제를 고쳤습니다.

- **그룹 채팅 스크롤** — 그룹 채팅 맨 아래를 보고 있으면 새 메시지가 오거나 답변이 끝나도 최신 메시지가 계속 보입니다. 위로 스크롤해 이전 메시지를 읽고 있었다면 보던 위치에 그대로 머뭅니다.
- **봇 작업 세션** — 봇 작업이 끝나면 세션을 자동으로 닫고 저장된 대화는 그대로 둡니다. 정상적으로 끝나 더 이상 확인할 일이 없는 세션은 프로젝트 목록에서 빠지지만 검색이나 세션 선택기에서 다시 열 수 있습니다.
- **그룹 채팅 추천** — ‘다음 메시지 제안’을 켜면 그룹 채팅에서 봇들이 모두 답변을 마친 뒤 다음에 보낼 메시지를 추천합니다. 그룹에 속한 봇의 개별 세션과 작업 세션에서는 추천을 만들지 않습니다.

<!-- en -->

Fixed an issue that made group chats jump up when a new message arrived.

- **Group chat scrolling** — If you’re at the bottom of a group chat, the latest message stays in view when a new message arrives or a reply finishes. If you’ve scrolled up to read earlier messages, you keep your place.
- **Bot work sessions** — Momo automatically closes sessions when a bot finishes its work and keeps saved conversations. Sessions that finish successfully and need no further attention leave the project list. You can reopen them through search or the session picker.
- **Group chat suggestions** — With “Suggest my next message” on, Momo suggests what to send next once all the bots in a group chat finish replying. Momo skips suggestions in those bots’ individual chats and work sessions.

## [0.18.65] - 2026-12-30

메시지 입력 지연을 줄이고, 휴대폰에서 다시 연결할 때 놓친 답변을 불러오며, 메시지를 보낸 뒤 위로 스크롤하면 읽던 위치를 유지합니다.

- **메시지 입력** — 세션이 많을 때나 답변이 출력되는 동안 입력한 글자가 화면에 나타나기까지 걸리는 시간을 줄였습니다.
- **Codex 승인** — ‘전체 허용’에서도 Codex가 승인을 요청하면 승인 창에 그 이유를 표시합니다. Codex가 구체적인 이유를 보내지 않은 경우에도 이를 알려 줍니다.
- **휴대폰 채팅** — 연결은 살아 있는데 대화 기록을 불러오다 멈추면 Momo가 기록을 다시 요청합니다. 다시 연결하는 도중에 한 번 더 끊겨도 다음 연결에서 놓친 답변을 확인해 채웁니다.
- **자동 스크롤** — 일반 채팅과 그룹 채팅에서 메시지 전송이 확인되면 보낸 화면만 최신 메시지로 이동합니다. 그사이 위로 스크롤했다면 읽던 위치에 그대로 머뭅니다. 그룹 채팅의 ‘최신으로 이동’ 버튼은 답변을 가리지 않도록 본문 옆으로 옮겼습니다.
- **작업자 역할** — 이 컴퓨터에서 작업자 역할을 확인할 때 계정의 사용 한도를 다 쓴 경우와 계정 정보를 읽지 못한 경우를 구분합니다.
- **원격 요청과 앱 기록** — 원격 요청을 취소하면 해당 요청만 대기 목록에서 지웁니다. Windows에서 창을 닫으면 그 창을 표시하던 프로세스 정보도 정리합니다. 서비스 로그가 한꺼번에 몰려도 들어온 순서대로 기록합니다.
- **테스트** — Rust 테스트 결과 중간에 다른 출력이 끼어도 실패를 집계하고, 잘리거나 서로 모순되는 결과는 집계에서 제외합니다. Windows의 Home 스킬 테스트와 macOS의 빌드 파일 정리 테스트가 각각 다른 테스트의 영향을 덜 받도록 분리했습니다.

<!-- en -->

Momo reduces typing lag, catches up on missed replies when your phone reconnects and keeps your place if you scroll up after sending a message.

- **Typing** — Text appears sooner as you type, even when you have many sessions or a reply is streaming.
- **Codex approvals** — When Codex asks for approval in Full Access mode, the dialog shows why. It also tells you when Codex hasn’t provided a specific reason.
- **Phone chat** — If loading chat history stalls while your phone is still connected, Momo requests it again. If the connection drops again during recovery, Momo checks for missed replies the next time it connects.
- **Auto-scroll** — In regular and group chats, only the view you sent from jumps to the latest message when the send is confirmed. If you’ve scrolled up in the meantime, you keep your place. The “Jump to latest” button now sits beside group replies so it doesn’t cover the text.
- **Worker roles** — When checking a worker role on this computer, Momo distinguishes an account that has reached its usage limit from a failed account lookup.
- **Remote requests and logging** — Canceling a remote request removes only that request from the pending list. On Windows, Momo clears the saved process information for each window when it closes. Service logs are written in the order they arrive, even during bursts.
- **Tests** — Momo counts Rust test failures even when other output interrupts a result line and skips incomplete or conflicting results. The Home skill tests on Windows and the build cleanup test on macOS now run separately from tests that could interfere with them.

## [0.18.64] - 2026-12-29

요청마다 선택한 모델에 맞춰 속도를 적용하고 좁은 창에서도 봇 태그 목록과 인라인 카드, 작업상자를 읽기 쉽게 했습니다.

- **요청별 속도** — 한 요청에만 선택한 모델이나 제공업체가 빠른 모드를 지원하지 않으면 그 요청만 표준 속도로 처리합니다. 대화의 속도 설정은 그대로 유지됩니다.
- **그룹 채팅** — `@` 목록에서 봇 이름이 잘리지 않도록 긴 설명을 먼저 줄이고, 공간이 부족하면 이름을 여러 줄로 표시합니다. 창 크기를 바꿔도 선택한 항목이 보이도록 목록 높이와 스크롤 위치를 조정합니다.
- **인라인 카드** — 넓은 표는 카드 안에서 가로로 스크롤할 수 있고, 대화상자를 여는 버튼의 긴 문구는 여러 줄로 표시됩니다. 이미지가 갱신되면서 커져도 옆에 있는 진행률 표시가 너무 좁아지지 않습니다.
- **작업상자** — 긴 제목과 복사 버튼이 겹쳐 제목을 눌러도 요약이 복사되던 문제를 고쳤습니다. 긴 할 일은 줄을 바꿔 접기 버튼이 계속 보입니다. 화면을 확대하면 도구 이름에 공간을 우선 배정하고, 경로가 조금밖에 보이지 않을 때는 경로를 숨깁니다.
- **테스트** — 화면 크기별 프로젝트 아이콘과 이름 표시를 확인하고, 임시 폴더 정리 테스트가 도중에 실패해도 폴더 권한을 복원합니다. 이미지 경로 노출 검사에서 허용된 업로드 경로를 잘못 감지하던 문제도 고쳤습니다.

<!-- en -->

Momo now adjusts speed per request and makes bot mentions, inline cards and Work Cards easier to read in narrow windows.

- **Request speed** — If the model or provider you choose for a single request doesn’t support Fast mode, Momo uses Standard speed for that request only. The chat’s speed setting stays the same.
- **Group chat** — The `@` list shortens long descriptions first and wraps bot names onto multiple lines when needed. When you resize the window, the list adjusts its height and scroll position to keep the highlighted entry in view.
- **Inline cards** — Wide tables scroll horizontally inside the card, and long labels on buttons that open dialogs wrap onto multiple lines. When an image grows during an update, the progress indicator beside it stays readable.
- **Work Cards** — The copy button no longer overlaps long titles, so clicking a title won’t accidentally copy the summary. Long tasks wrap to keep the collapse button visible. When you zoom in, Momo prioritizes the tool name and hides the path if only a sliver would fit.
- **Tests** — Group chat tests check project icons and names at different screen sizes. The temporary folder cleanup test now restores folder permissions even if the test fails midway. The image path check no longer flags the allowed upload path.

## [0.18.63] - 2026-12-29

작업 메일 처리와 원격 작업 목록 조회가 겹칠 때 두 작업이 서로를 기다리며 멈출 수 있던 문제를 고쳤습니다.

- **추론 강도와 빠른 모드** — 설정을 바꾸고 바로 메시지를 보내도 새 설정이 적용됐는지 먼저 확인합니다. 같은 대화를 열어 둔 호스트와 페어링한 컴퓨터 양쪽에 새 설정이 표시됩니다.
- **계정 전환과 봇 Home** — 같은 대화에서 계정이 바뀌어도 선택한 추론 강도는 그대로 유지됩니다. 자동으로 설정한 경우도 마찬가지입니다. 원격 봇 Home에서 직접 바꾼 추론 강도가 적용되면 대기 중이던 그룹 설정이 이를 덮어쓰지 않습니다.
- **Codex** — 한 요청에만 다른 모델이나 속도를 지정하면 다음 요청부터는 다시 대화에 설정한 모델과 속도를 사용합니다.
- **원격 첨부 파일** — 열려 있는 원격 탭을 닫힌 것으로 잘못 판단해 파일 전송에 실패하던 문제를 고쳤습니다. 전송 중 봇 Home 탭이 다시 열리면 원래 컴퓨터의 같은 대화인지, 전송 권한이 여전히 있는지 확인한 뒤 전송을 이어갑니다.
- **원격 작업상자** — 작업 도중 지시를 추가해 대화 기록이 여러 페이지에 걸쳐도 앞선 도구 실행 결과를 다시 불러옵니다. 이미 끝난 도구가 계속 대기 중으로 표시되는 문제를 고쳤습니다.
- **완료된 답변** — 대화를 새로 고치거나 새 메일로 다음 작업이 시작돼도 이전 답변에 모델명과 추론 강도가 그대로 표시됩니다.
- **첫 화면** — 처음에 불러오는 코드의 양을 줄였습니다. 모델 설정을 적용하거나 누락된 도구 결과를 복구하는 코드는 필요할 때만 불러옵니다.

<!-- en -->

Fixed a deadlock that could occur when Momo processed worker mail and a remote task list request at the same time.

- **Thinking level and Fast mode** — Even if you send a message right after changing these settings, Momo first confirms that the changes took effect. The host and paired computers viewing the same chat show the updated settings.
- **Account changes and bot Home** — Momo keeps your chosen thinking level, including Auto, when accounts change in the same chat. In a remote bot’s Home, a pending group setting no longer overrides a thinking level you’ve just applied.
- **Codex** — If you change the model or speed for a single request, the next request uses the chat’s model and speed again.
- **Remote attachments** — Fixed an issue where file transfers failed because Momo treated an open remote tab as closed. If a bot’s Home tab reopens during a transfer, Momo continues only after confirming the same chat on the original computer and checking that you still have permission to send files.
- **Remote Work Card** — If you add instructions mid-task and the chat history spans several pages, Momo retrieves earlier tool results so completed tools no longer appear to be waiting.
- **Completed replies** — Each reply keeps its model name and thinking level when the chat refreshes or new mail starts another task.
- **Startup** — Momo loads less code on the first screen. It now loads the code for applying model settings and recovering missing tool results on demand.

## [0.18.62] - 2026-12-29

업데이트 후 역할별 AI 모델이나 추론 강도를 바꾸면 본인 기기로 페어링한 컴퓨터 중 이 기능을 지원하는 기기에 변경 사항이 동기화됩니다.

- **대화별 추론 강도** — 추론 강도를 바꾸고 바로 메시지를 보내도 새 설정을 먼저 적용합니다. 다른 기기에서 같은 대화를 보거나 다시 연결해도 최신 모델과 추론 강도가 표시됩니다. 대화를 복원할 때도 추론 강도와 속도 설정을 유지합니다.
- **그룹과 봇 Home** — 그룹에서 모델을 바꾸면 온라인 상태인 각 멤버의 기기에서 설정을 새로 고칩니다. 선택한 추론 강도가 적용돼야 모델 변경이 완료됩니다. 봇 Home에서도 추론 강도 적용을 확인할 수 없으면 메시지를 보내지 않습니다.
- **봇에게 보낸 요청** — 원격 봇 이름과 기기 이름이 한 줄에 표시됩니다.
- **탭 복원** — 업데이트 후 Momo를 다시 시작할 때 열어 두었던 탭이 사라지는 문제를 고쳤습니다.
- **홈 레포 사서** — 통과한 Rust 테스트 이름에 오류나 취소를 뜻하는 단어가 있어도 사서가 검사 결과를 실패로 잘못 판단하지 않습니다.
- **원격 작업상자** — 원격 대화에서 놓친 도구 결과와 내가 보낸 메시지를 자동으로 다시 불러옵니다. 이미 끝난 작업이 작업상자에 계속 대기 중으로 표시되는 문제를 고쳤습니다.

<!-- en -->

After you update, changes you make to the AI model or thinking level for each role sync to your other paired computers that support this feature.

- **Thinking level in chats** — Momo applies your new thinking level before sending a message, even if you send it right away. You’ll see the latest model and thinking level when you view the same chat on another device or reconnect. Restoring a chat also preserves its thinking level and speed settings.
- **Groups and bot Home** — Changing a group’s model refreshes the settings on each online member’s device. The change stays pending until the selected thinking level takes effect. In bot Home, Momo won’t send your message if it can’t confirm the thinking level.
- **Requests to bots** — Remote bot and device names now appear on one line.
- **Tab restoration** — Fixed an issue that could cause open tabs to disappear when Momo restarted after an update.
- **Home repo librarian** — The librarian no longer mistakes a successful check for a failure when a passing Rust test has a name containing words like “error” or “cancelled”.
- **Remote Work Card** — Momo automatically retrieves missing tool results and messages you sent in remote chats. Completed tasks no longer appear to be waiting in the Work Card.

## [0.18.61] - 2026-12-29

원격 컴퓨터에 다시 연결한 직후 대화 기록을 불러오지 못하면 Momo가 자동으로 다시 시도해 놓친 답변을 가져옵니다.

- **작업상자** — 작업 보드의 변경 내역과 작업자의 진행 보고를 작업상자에 모아 표시합니다. 대화를 다시 열어도 작업상자를 펼치면 각 내역을 순서대로 한 번씩 볼 수 있습니다. 답변이 필요한 질문은 작업상자를 접어도 대화에 그대로 보입니다.
- **Mac 테스트** — 임시 폴더 정리 테스트에서 다른 프로세스가 테스트 파일을 읽어도 검사 결과에 영향을 주지 않도록 했습니다.

<!-- en -->

If Momo can’t load your chat history just after reconnecting to a remote computer, it automatically tries again to retrieve missed replies.

- **Work Card** — Momo groups Work Board changes and worker updates in the Work Card. Expand it to see each entry once, in order, even after reopening the chat. Questions that need your answer stay visible in the chat when the card is collapsed.
- **Mac tests** — Other processes reading test files no longer affect the results of temporary folder cleanup tests.

## [0.18.60] - 2026-12-29

이제 Codex 작업을 열거나 이어가는 도중에 취소하면 Momo가 해당 작업의 서버 점유를 해제합니다.

- **도구 대기** — Momo CLI가 연결이나 목록 조회 요청에 응답을 받지 못하면 일정 시간 뒤에 대기를 끝내고 알려 줍니다.
- **원격 연결** — 다른 컴퓨터에 연결하자마자 연결이 끊겨도 Momo가 이를 감지하고 다시 연결을 시도합니다.
- **비교 이미지** — 원격 컴퓨터에 다시 연결하면 대화 기록에서 누락됐던 비교 이미지가 다시 표시됩니다.
- **Mac 임시 폴더** — 임시 작업 폴더를 정리하기 전에 쓰기 권한을 확인해 일부 파일만 삭제되는 일을 방지합니다.

<!-- en -->

When you cancel a Codex task while it’s opening or resuming, Momo now releases the server reserved for that task.

- **Tool requests** — If Momo doesn’t respond to a connection or list request, the Momo CLI stops waiting after a timeout and lets you know.
- **Remote connections** — If the connection to another computer drops as soon as it opens, Momo detects the disconnect and tries again.
- **Image comparisons** — When you reconnect to a remote computer, missing comparison images reappear in your conversation history.
- **Mac temporary folders** — Momo checks write permissions before cleaning up temporary work folders to avoid deleting only some of the files.

## [0.18.59] - 2026-12-29

Windows에서 여러 요청이 겹쳤을 때 도구 응답이 멈출 수 있던 문제를 개선했습니다. 연결 파이프를 만드는 데 실패하면 다시 시도합니다.

- **비교 이미지** — 계정을 전환한 뒤에도 이전 대화의 비교 이미지가 다시 표시됩니다.
- **Mac 미리보기** — 브라우저가 종료 요청에 응답하면 정상적으로 종료할 시간을 더 줍니다.

<!-- en -->

On Windows, Momo handles overlapping requests more reliably so tools are less likely to stop responding. If Momo can’t create a connection pipe, it tries again.

- **Image comparisons** — Image comparisons in earlier conversations are visible again after you switch accounts.
- **Mac Preview** — Momo gives the browser more time to exit cleanly after it acknowledges a request to close.

## [0.18.58] - 2026-12-29

자동 안내 메시지를 새 요청으로 잘못 인식해 끝난 작업의 탭이 닫히지 않던 문제를 고쳤습니다.

- **디스크 정리** — 자동 정리에 실패하면 어떤 항목을 왜 정리하지 못했는지 표시합니다. 프로젝트를 옮긴 뒤 이전 경로에서 정리가 반복해서 실패하던 문제도 고쳤습니다.
- **봇 대화** — 비공개 저장소를 쓰거나 로그를 남기지 말라는 지시를 대화 학습 중단 요청으로 잘못 해석해 학습 기록이 저장되지 않던 문제를 고쳤습니다.

<!-- en -->

Tabs for completed tasks can now close even when Momo sends an automatic reminder.

- **Disk cleanup** — When automatic cleanup fails, Momo shows which items it couldn’t clean up and why. Moving a project no longer causes repeated cleanup failures at its old location.
- **Bot chats** — Fixed a bug that prevented Momo from saving lessons from a chat when it mistook instructions to use a private repository or avoid logging for a request to stop learning.

## [0.18.57] - 2026-12-29

사이드바에서 한 줄에 두 명씩 봇을 보고, 그룹 채팅에서 지금 누가 답하고 있는지 확인할 수 있습니다.

- **그룹 채팅** — 멤버가 실제로 답하는 동안만 대화 중으로 표시합니다. 봇이 질문에 첨부한 사진은 미리보기를 눌러 크게 볼 수 있습니다. 이전 버전의 연결 기기에도 사진과 질문이 함께 전달됩니다.
- **홈 저장소** — 받은 문서를 한 목록에 한 줄씩 표시하고, 작업에서 배운 내용을 기록으로 남깁니다. 100건이 넘는 기록도 페이지를 넘겨 볼 수 있습니다. 비공개 설정은 대화를 이어 갈 때도 유지됩니다.
- **작업 대기열** — 급한 검토와 후속 작업을 먼저 시작하고, 같은 입력으로 통과한 검사 결과를 재사용합니다. 끝난 작업이 닫히지 않고 남아 있으면 담당 봇에 알립니다.
- **디스크 정리** — 새 Cargo 폴더 구조에서도 병합한 워커의 빌드 파일을 자동으로 정리하고, 정리하지 못하면 이유를 기록합니다. 다시 설치할 방법이 확인되지 않은 의존성과 dist·out에 넣어 둔 문서는 병합 직후 정리에서 제외합니다.
- **워커 보고와 Git** — 보고를 받은 세션과 열린 작업에서 긴 보고서 전문을 다시 볼 수 있습니다. 워커의 변경 내역은 브랜치가 갈라진 시점부터 비교하고, 병합과 정리는 원래 작업 폴더에서 진행하도록 안내합니다. 앱을 다시 시작한 뒤에도 기존 워커에 메시지를 보낼 수 있고, 같은 완료 보고가 두 번 오지 않습니다.
- **봇과 진단** — 연결된 기기의 봇 목록을 조회하고, 진행 중인 대화의 진단 자료를 익명화해 저장할 수 있습니다.
- **유지보수** — Mac 릴리스 검사에서 컴파일에 필요한 메모리를 줄이도록 빌드 설정과 캐시를 조정했습니다.

<!-- en -->

The sidebar now shows two bots per row, and group chats show who’s replying right now.

- **Group chats** — Members appear active only while responding. Open a photo thumbnail in a bot’s question to see it full size. Photos and questions also reach paired devices running older versions.
- **Home repository** — The inbox lists each document once, and history shows what Momo learned from your work. You can page through more than 100 changes. Privacy settings carry over when you resume a chat.
- **Work queue** — Urgent reviews and follow-up tasks start sooner. Momo reuses passing checks for unchanged inputs and nudges the assigned bot when finished work stays open.
- **Disk cleanup** — Automatic cleanup after a merge now recognizes the new Cargo folder layout and logs why any worker build files were kept. Cleanup after a merge preserves documents in `dist` and `out` and removes dependencies only when Momo can verify how to reinstall them.
- **Worker reports and Git** — Reopen long reports in the receiving session or an open work item. Worker comparisons start where the branch split off, and merge and cleanup instructions point to the original working folder. After restarting Momo, you can still message existing workers, and you won’t receive the same completion report twice.
- **Bots and diagnostics** — List bots on a paired device and save anonymized diagnostics from an active chat.
- **Maintenance** — Adjusted build settings and caches to reduce compiler memory use during Mac release checks.

## [0.18.56] - 2026-12-29

모델을 바꾸거나 Momo를 다시 시작한 뒤 그룹 채팅 메시지와 작업 보고가 누락되던 문제를 고쳤습니다.

- **그룹 채팅** — 봇의 대화 기록을 유지하고, 이전 계정으로 로그인할 수 없어도 새로 선택한 모델과 계정으로 대기 중인 메시지를 전달합니다.
- **작업 재개** — 모델이 요청을 거부해도 아직 답하지 않은 워커 보고를 보관합니다. 이미 도구를 실행한 작업은 자동으로 재시도하지 않습니다. 재개 중인 Codex 워커가 완료로 표시되던 문제를 고치고, 워커가 중단되면 작업을 맡긴 봇에 알립니다.
- **저장한 세션** — 원래 계정으로 대화를 다시 열고, 세션을 찾지 못했을 때 취할 수 있는 조치를 안내합니다.
- **봇 탭과 폴더** — 백그라운드에서 봇이 깨어나도 닫아 둔 탭이 다시 나타나지 않습니다. 폴더 목록과 터미널에 봇의 등록 이름을 표시합니다.
- **채팅** — 동시에 실행한 도구를 한 행에 모으고, 답변보다 먼저 끝난 도구의 결과도 남깁니다. 텍스트를 선택하면 인용·복사 팝업 없이 선택 영역이 유지됩니다.
- **디스크 정리** — 앱을 시작할 때 자동 정리를 다시 실행합니다. 사용 중인 파일과 소유 세션을 확인할 수 없는 터미널 기록을 보존하고, 병합을 확인한 워커의 빌드 파일을 정리합니다. 확보한 공간은 드라이브별로 실제 늘어난 여유 공간을 기준으로 표시합니다.
- **유지보수** — 재시작과 디스크 정리 테스트를 보강하고 내장 matt 스킬 1.3.2의 출처 정보를 갱신했습니다.

<!-- en -->

Fixed missing group messages and worker reports after switching models or restarting Momo.

- **Group chats** — Bots keep their conversation history and deliver pending messages with the newly selected model and account even when the previous login is unavailable.
- **Resuming work** — Momo keeps unanswered worker reports when a model rejects a request. It skips automatic retries if a tool has already run. Codex workers no longer appear finished while resuming, and the assigning bot gets notified when a worker stops unexpectedly.
- **Saved sessions** — Conversations reopen with their original account. If Momo can’t find a session, it explains what you can do next.
- **Bot tabs and folders** — Background activity no longer reopens dismissed bot tabs. Folder lists and terminal labels show the bot’s registered name.
- **Chat** — Parallel tool calls stay in one row, including results that arrive before the reply ends. Selected text stays highlighted without a floating quote and copy menu.
- **Disk cleanup** — Automatic cleanup runs at startup again. Momo keeps open files and terminal history when it can’t verify the owning session, and removes worker builds after confirming the merge. Reclaimed space reflects the actual increase in free space on each drive.
- **Maintenance** — Strengthened restart and cleanup tests and updated the source reference for the bundled matt 1.3.2 skills.

## [0.18.55] - 2026-12-28

Windows와 macOS에서 Momo 업데이트를 더 빨리 배포할 수 있도록 릴리스 검사 순서를 바꿨습니다.

- **Windows** — `agentctl` 테스트를 빌드할 때 증분 컴파일 결과가 생성되지 않던 문제를 고쳤습니다. 서비스 테스트는 다른 패키지의 빌드가 끝나기 전이라도 실행 파일이 준비되는 즉시 시작합니다.
- **macOS** — 나머지 단위 테스트가 끝나면 Clippy가 검사 대상 코드를 분석하고, 메모리 업그레이드 검사가 끝나면 서명된 앱의 자동 업데이트를 확인합니다.
- **빌드 캐시** — 두 플랫폼 모두 새로 만든 증분 컴파일 결과를 빌드 도구가 정리하기 전에 저장합니다.

<!-- en -->

We reordered release checks to deliver Momo updates sooner on Windows and macOS.

- **Windows** — Fixed an issue that prevented the `agentctl` test build from generating incremental compilation data. Service tests now start as soon as their executable is ready, even while other packages are still building.
- **macOS** — Clippy checks build targets as soon as the remaining unit tests finish. The signed app’s automatic update check starts after the memory upgrade check.
- **Build cache** — Both platforms now save new incremental compilation data before the build tools clean it up.

## [0.18.54] - 2026-12-28

그룹 대화방에서 멤버 봇의 질문에 바로 답하고, 상단 탭에서 어떤 봇이 작업 중인지 확인할 수 있습니다.

- **그룹 질문** — 입력창 위에서 이 컴퓨터와 페어링한 컴퓨터의 멤버 봇이 보낸 질문을 열어 답하세요. 작업 번호가 같아도 답변은 질문한 봇에게 전달됩니다. 같은 질문이 중복되거나 답한 뒤 다시 나타나지 않으며, 모바일 상단의 질문 수도 함께 바뀝니다.
- **봇 탭** — 데스크톱의 봇 홈 탭과 봇 페이지 탭에 프로필 사진을 표시합니다. 봇이 작업 중이면 두 탭 모두 같은 회전 아이콘을 보여 줍니다. 작업을 시작하거나 마쳐도 탭 너비와 순서는 그대로이고, 닫은 탭은 다시 열리지 않습니다.
- **릴리스 검사** — Windows에서 `agentctl` 테스트 실행 파일을 한 번만 빌드하고, 10개 그룹이 각각 SHA-256을 확인한 뒤 병렬로 테스트합니다. 다음 빌드를 위해 이 패키지의 증분 컴파일 결과를 별도로 저장합니다.

<!-- en -->

Answer questions from member bots directly in a group chat and see which bots are working in the top tab bar.

- **Group questions** — Questions from bots on this computer or a paired computer appear above the message box. Replies reach the right bot even when two tasks share a number. Each question appears once. When you answer, it disappears and the count in the mobile header updates.
- **Bot tabs** — Bot home and page tabs on the desktop now show the bot’s avatar and the same spinner while it works. Starting or finishing work keeps tab widths and order stable and leaves closed tabs closed.
- **Release checks** — Windows builds the `agentctl` test executable once. Ten groups each verify its SHA-256 digest before running tests in parallel. A separate cache stores incremental compilation results for this package.

## [0.18.53] - 2026-12-28

홈 레포가 일반 채팅에서도 검증된 해결책을 다시 수집하고, 정리함에서 제안이 어디까지 진행됐는지 보여 줍니다.

- **자동 학습** — 데스크톱에서 셸 검사 결과를 해당 세션과 연결합니다. 첫 검사 성공부터 한국어와 영어 답변에서 해결책을 추리고, 워커 검토와 정리가 끝나도 검증 근거를 보존합니다. 새 근거가 있으면 만료된 제안을 다시 평가합니다.
- **정리함** — 수집부터 게시까지 단계별 건수와 누락 사유를 펼쳐 보세요. 대기 중인 제안이 있으면 사서의 다음 실행 시각과 투표 수, 필요한 정족수를 함께 표시합니다.
- **봇 답변** — `NO_REPLY`가 문장 부호나 백틱과 붙거나 반복돼도 채팅, 미리 보기, 음성에서 숨깁니다. 표시 앞의 답변과 코드 예시는 그대로 남깁니다.
- **릴리스 검사** — macOS에서 메모리 검사 직후 Clippy 대상 검사를 시작하고 세 Rust 테스트 그룹에 별도 증분 캐시를 적용했습니다. 페어링한 웹 페이지에서 저장하지 않은 편집 내용을 보호하는 모델도 다시 검증했습니다.

<!-- en -->

Momo once again collects verified fixes from regular chats and shows their progress in the home repo Inbox.

- **Automatic learning** — Momo matches desktop sessions to their shell checks and extracts fixes from Korean and English answers starting with the first successful check. It retains evidence after worker review and cleanup and reassesses expired proposals when fresh evidence arrives.
- **Inbox** — Expand the summary to see how many proposals reached each stage and why some dropped out. For pending proposals, the Inbox shows the curator’s next run, the vote count and the required quorum.
- **Bot replies** — Chat, previews and speech now suppress repeated `NO_REPLY` markers and those wrapped in punctuation or backticks. Momo keeps the reply before a marker and preserves code examples.
- **Release checks** — macOS Clippy target checks start as soon as the memory check finishes. Three Rust test groups now have separate incremental caches. We also reverified the model that protects unsaved edits on paired web pages.

## [0.18.52] - 2026-12-28

홈 레포에서 문서를 편집하며 미리 보고, 관련 지식을 그래프로 탐색하고, 사서에게 정리를 맡길 수 있습니다.

- **비공개 저장소 연결** — 방화벽이 연결을 막으면 원본을 그대로 두고 안전하게 정리한 Markdown만 별도 비공개 저장소에 복사해 연결할 수 있습니다. 차단된 제안은 민감한 정보를 로컬에서 지우고 다시 검사합니다.
- **지식 그래프** — 유기적·동심원·군집 배치에서 문서를 선택하면 두 단계 안의 연결이 강조됩니다. 미니맵으로 위치를 찾고 옆 패널에서 링크와 역링크를 확인하세요.
- **검색과 자동 참조** — 바뀐 구간만 다시 색인하고 본문 일치도와 문서 사이의 연결을 함께 반영합니다. 에이전트는 현재 파일, 언어, 오류에 맞는 자료를 먼저 참고합니다.
- **문서 편집** — ⌘E(Windows에서는 Ctrl+E)로 읽기, 편집, 실시간 분할 미리 보기를 전환하세요. 제목과 태그를 자동 완성하고, 다른 문서에서 링크 없이 언급한 곳을 찾아 연결할 수 있습니다. 작은 그래프에는 바로 연결된 문서가 보이고 ⌘K로 검색 결과를 좁혀 미리 볼 수 있습니다.
- **건강도와 자가 정리** — 정리함에서 고립 문서, 끊긴 링크, 오래된 문서, 중복 후보, 격리·대기 중인 제안을 확인하세요. 컴퓨터가 한가할 때나 사용자가 ‘자가 정리’를 누르면 사서가 문서를 연결하고 중복을 정리합니다. AI 모델을 지정하면 내용이 비슷한 문서도 비교합니다.
- **작업에서 배우기** — CLI 첫 턴의 검사 기록을 보존하고 여러 백엔드의 검사 결과를 같은 기준으로 판별합니다. 검사를 통과한 작업에서 해결책을 추립니다. 제안이 3건 모이거나 첫 제안이 들어온 지 10분이 지나면 사서가 정리합니다.
- **릴리즈 검증** — macOS Tauri 검사 부하를 나누고 Windows `agentctl` 테스트를 병렬로 실행합니다. Windows 앱 테스트 여섯 그룹은 빌드 중에 준비를 시작합니다. 탭을 다시 열 때 대화가 유지되는지도 정형 모델로 재검증했습니다.

<!-- en -->

Edit home repo documents beside a live preview, explore related notes in the graph and let the curator tidy up your knowledge base.

- **Private repositories** — If the firewall blocks a connection, create and connect a separate private copy containing only sanitized Markdown. The original stays intact. Momo removes sensitive information from blocked proposals locally and checks them again.
- **Knowledge graph** — Choose Organic, Rings or Clusters and select a document to highlight connections up to two links away. Find your position on the minimap and inspect links and backlinks in the side panel.
- **Search and recall** — Momo reindexes changed sections and ranks results by both text matches and document links. Agents prioritize references that match the current file, language and error.
- **Document editing** — Press ⌘E (Ctrl+E on Windows) to cycle through reading, editing and a split live preview. Complete headings and tags as you type, turn unlinked mentions into links and see direct neighbors in a small graph. Press ⌘K to filter and preview search results.
- **Health and cleanup** — The Inbox flags unlinked documents, broken links, stale pages, possible duplicates and quarantined or pending proposals. The curator links documents and consolidates duplicates when idle or when you choose **Clean up**. A configured AI model can also compare similar pages.
- **Learning from work** — Momo keeps check results from the first CLI turn and evaluates them consistently across backends. It extracts solutions from verified work. The curator processes proposals when three accumulate or the oldest has waited ten minutes.
- **Release checks** — We redistributed macOS Tauri checks and parallelized Windows `agentctl` tests. All six Windows app test groups start preparing during the build. We also rechecked the formal model for reopening a tab with its conversation intact.

## [0.18.51] - 2026-12-28

홈 레포를 한 번 연결하면 페어링한 컴퓨터에서 검증된 해결책과 스킬을 함께 쓸 수 있습니다.

- **기기 간 연결** — 한 컴퓨터에서 홈 레포를 연결하거나 해제하면 페어링한 다른 컴퓨터에도 반영됩니다. 각 컴퓨터에서 같은 비공개 GitHub 저장소에 쓰기 권한이 있는지 확인합니다. 로그인이 필요하면 로그인 후 연결을 다시 시도합니다.
- **홈 레포 사서** — 설정 › 오케스트레이션에서 사서에 모델을 지정하면 비슷한 제안을 묶고 요약하거나 관련 문서를 연결합니다. 사용량 한도에 도달하면 다른 지정 모델을 시도합니다. 모델을 비워 두면 토큰을 쓰지 않고 로컬 규칙으로 정리하며, AI 답변이 검증을 통과하지 못해도 같은 규칙을 적용합니다.
- **해결책과 스킬** — 같은 해결책을 별도 작업에서 두 번 검증하면 재사용할 수 있는 스킬로 저장합니다. 스킬 허브에서 홈 레포 스킬을 확인하고, 에이전트는 작업과 관련된 플레이북도 참고합니다. 같은 검사 결과를 중복으로 세지 않으며, 정리함에서 충돌을 해결하는 동안 입력한 내용도 보존합니다.
- **동기화 상태** — 정리함에서 마지막 동기화와 현재 사서, 자동 생성된 스킬 수를 확인하고 사서 설정을 바로 열 수 있습니다. 방화벽이 파일을 차단하면 최대 5개의 경로와 사유를 보여 주고 비밀값은 숨깁니다.
- **외부 에이전트** — 홈 레포 메뉴의 ‘외부 MCP 복사’로 `momo home mcp` 설정을 복사하세요. Claude Code, Cursor, Codex에서 문서를 검색하고 읽거나 링크를 따라갈 수 있습니다. 이 연결은 읽기 전용입니다.
- **인터페이스 디자인** — 내장 스킬에 Impeccable 4.13.21 가이드를 추가했습니다. 제품의 용도에 맞는 화면을 설계하고, 상투적인 디자인을 점검하고, 수정 방향을 구체적으로 정할 때 필요한 가이드만 불러옵니다.
- **릴리즈 검증** — Windows 빌드에 증분 컴파일 캐시를 추가하고, 업데이트 피드 테스트에서 자동 재시작 대기 시간을 60초에서 5초로 줄였습니다. macOS 테스트를 여러 실행기에 나누고 앱 실행 검사 도구를 미리 컴파일합니다. 세션을 다른 컴퓨터로 넘길 때 연결이 복구되는 동작도 다시 검증했습니다.

<!-- en -->

Connect your home repo once to share verified fixes and skills across paired computers.

- **Connecting devices** — Connecting or disconnecting a home repo on one computer updates your other paired computers. Each computer checks that its GitHub account can write to the same private repository. If you need to sign in, Momo retries the connection after you do.
- **Home repo curator** — Choose models in Settings › Orchestration to group similar proposals, summarize them and link related documents. When a model reaches its usage limit, Momo tries another model you selected. Leave the list empty to use local rules without spending tokens. The same rules apply if an AI response fails validation.
- **Fixes and skills** — When the same fix passes verification in two separate runs, Momo saves it as a reusable skill. You can review home repo skills in Skills Hub, and agents can consult relevant playbooks as they work. Momo counts each check result only once and preserves text you type while resolving an Inbox conflict.
- **Sync status** — See the last sync, active curator and number of automatically created skills in the Inbox, and open curator settings from there. When the firewall blocks files, it shows up to five paths and the reasons while keeping secret values hidden.
- **External agents** — Choose “Copy external MCP config” in the home repo menu to copy the settings for `momo home mcp`. Claude Code, Cursor and Codex can search documents, read them and follow links through this read-only connection.
- **Interface design** — Built-in skills load guides from Impeccable 4.13.21 on demand to understand product context, spot generic design patterns and give precise directions for edits.
- **Release checks** — Windows builds now cache incremental compilation work. The Windows update feed test waits 5 seconds for an automatic restart instead of 60. We split macOS tests across runners, precompiled the launch checker and reverified how session transfers resume when a connection returns.

## [0.18.50] - 2026-12-27

홈 레포에 프로젝트 결정과 검증한 해결책을 기록하고 여러 기기에서 이어서 편집할 수 있습니다.

- **홈 레포** — 컴퓨터의 사이드바에서 쓰기 권한이 있는 비공개 GitHub 저장소를 연결하거나 새로 만드세요. 문서는 일반 Markdown 파일로 저장돼 다른 편집기에서도 열 수 있습니다. 동기화할 때 위험한 파일 경로와 감지된 비밀 키를 차단합니다.
- **문서 탐색** — 파일 목록과 본문, 개요를 나란히 보고 위키 링크와 백링크를 따라가세요. ⌘K(Windows에서는 Ctrl+K)로 문서 이름과 본문을 검색하고 관련 문서와 변경 이력을 확인할 수 있습니다. 그래프에서는 프로젝트를 펼쳐 문서 사이의 연결을 볼 수 있습니다.
- **여러 기기에서 편집** — 오프라인에서 저장한 내용은 다시 연결되면 동기화합니다. 서로 다른 줄을 고친 경우 자동으로 합치고, 같은 줄을 고친 경우 초안을 보존한 채 어느 내용을 남길지 묻습니다. 다른 기기의 변경을 불러오는 동안 입력한 내용도 유지합니다.
- **에이전트의 문서 활용** — 에이전트가 현재 프로젝트와 관련된 문서를 참고하고 검사를 통과한 해결책을 제안합니다. 여러 기기가 연결돼도 한 기기만 제안을 자동으로 반영합니다. 정리함에서 누락된 문서와 변경 내역을 확인하세요. 되돌리기를 누르면 기존 이력을 보존하면서 변경을 취소합니다.
- **작업 보드** — 봇이 후속 작업과 선행 조건을 미리 기록합니다. 재시작하면 담당 워커가 멈춘 작업과 대기 기한이 지난 항목을 확인하고, 승인된 작업을 이어갑니다. 이미 확인한 목록은 바뀐 부분만 다시 보냅니다.
- **릴리즈 검증** — 로컬에서 기기 간 요청 형식을 확인한 후 세 운영체제의 검사를 한 번의 릴리즈 워크플로에서 실행합니다. Windows 앱 테스트를 여섯 그룹으로 나누고, 업로드 한도와 시간 처리, 보드 이력 조회를 검증하는 테스트가 서로 영향을 주지 않게 했습니다. 정형 검증 결과는 순서대로 기록하고, Dependabot은 매주 Bun·Cargo·GitHub Actions의 마이너·패치 업데이트를 묶어 제안합니다.

<!-- en -->

Home repo lets you record project decisions and proven fixes, then keep editing them across devices.

- **Home repo** — From the desktop sidebar, connect a private GitHub repository you can write to or create a new one. Your documents are plain Markdown files that open in other editors. Momo blocks unsafe paths and detected secrets during sync.
- **Finding documents** — View the file tree, document and outline side by side. Follow wiki links and backlinks, check related documents and revision history, or press ⌘K (Ctrl+K on Windows) to search titles and text. Expand a project in the graph to see how its documents connect.
- **Editing across devices** — Offline changes sync when you reconnect. Momo merges edits to different lines. When edits overlap, it keeps your draft and asks which text to keep. It also preserves words you type while another device’s changes are loading.
- **How agents use your notes** — Agents look up relevant project documents and propose fixes backed by passing checks. Only one device applies proposals automatically, even when several are connected. Open the Inbox to find missing documents, review changes or undo a change while keeping the full history.
- **Work Board** — Bots record follow-ups and dependencies before handing off work. After a restart, they check for stalled workers and overdue waits, then resume authorized work. Once a bot has seen the list, it receives only changes.
- **Release checks** — Local checks validate requests between devices before a single release workflow runs checks on all three operating systems. We split Windows app tests into six groups and isolated tests for upload limits, timing and board history. Formal verification results now queue for publication. Dependabot groups weekly minor and patch updates for Bun, Cargo and GitHub Actions.

## [0.18.49] - 2026-12-27

봇마다 홈 채팅이 하나로 정리됐고, 긴 그룹 채팅에서도 메시지가 빨리 뜨고 입력이 더 부드러워졌습니다.

- **봇 홈** — 사이드바에서 봇을 누르면 바로 홈 채팅이 열립니다. 봇 아래의 채팅 목록과 새 채팅 메뉴를 없앴습니다. 기존 대화와 작업 기록은 그대로 남고, 새 창은 봇 폴더 밖에서 열립니다.
- **그룹 채팅** — 긴 대화도 화면에 보이는 메시지부터 표시합니다. 맨 아래에서는 ↓ 버튼이 사라지고, 새 메시지나 ‘생각하는 중...’ 표시가 뜨거나 답변이 이어지면 화면이 자동으로 내려갑니다. 위로 스크롤하면 읽던 위치를 지킵니다. 코드 블록 안의 `@all`은 다른 봇을 부르지 않습니다.
- **대화에 남는 이미지** — `momo_ui`로 보여 준 로컬 이미지를 대화가 저장된 기기에 보관합니다. 원래 작업 폴더를 정리한 뒤에도 대화를 다시 열거나 연결된 컴퓨터와 휴대폰에서 볼 수 있습니다.
- **첫 화면과 애니메이션** — 첫 화면에 필요한 JavaScript를 1.87 MB에서 1.43 MB로 줄였습니다. 진행 표시를 한꺼번에 갱신하고 화면 밖에서는 애니메이션을 멈춰 CPU 사용량을 줄였습니다.
- **파일과 대화 목록** — 큰 파일을 주고받을 때 메모리를 덜 쓰고, 연결된 기기에서 긴 대화 목록을 더 빨리 갱신합니다. 같은 Git 변경 목록을 여러 곳에서 요청해도 한 번만 읽습니다.
- **작업 보드와 속도 표시** — 연결된 기기에서 여러 화면이 동시에 요청한 보드 변경 내역을 한 번만 가져옵니다. 화면에 보이는 워커의 속도만 조회하고, 작업이 많을 때도 프로젝트 이름을 더 빨리 찾습니다.
- **토큰 사용량** — Direct API가 요청 앞부분을 캐시에서 재사용하기 쉬워졌습니다. 파일을 읽거나 명령과 MCP 도구를 실행할 때, 표에서 행을 고르거나 대화 목록을 조회할 때 반복해서 보내는 정보도 줄였습니다. 봇이 이미 확인한 업무 목록은 변경분만 보내 테스트에서 전송량이 81% 줄었습니다.
- **작업 폴더 정리** — Momo가 작업용으로 만든 Git 작업 트리와 로컬 브랜치는 변경 내용이 모두 병합되고 사용이 끝난 것을 확인한 뒤 자동으로 정리합니다. 저장된 대화와 원격 브랜치는 유지합니다.
- **검색과 검증** — 이전 대화에서 관련 내용을 찾을 때 중복을 먼저 걸러 더 다양한 결과를 보여 줍니다. 워커가 현재 맡은 작업에서 실행한 검사만 증빙으로 인정합니다. 중첩된 Rust 테스트도 인식하고 버전 태그 조회에 실패하면 배포를 중단합니다. KaTeX를 0.19.3, Biome을 2.6.12로 업데이트했습니다.

<!-- en -->

Each bot now has one home chat, and long group conversations are faster to read and type in.

- **Bot home** — Select a bot in the sidebar to open its home chat directly. We removed the nested chat list and new chat menu. Existing conversations and work history are preserved, and new windows open outside bot folders.
- **Group chats** — Long conversations display the messages in view first. At the bottom, the chat follows new messages, thinking indicators and replies as they stream in, and hides the ↓ button. Scroll up and your place stays put. Writing `@all` inside a code block no longer calls other bots.
- **Images in chat** — Momo saves local images shown with `momo_ui` on the device that holds the conversation. You can reopen them on that device, a paired computer or your phone even after the original work folder is gone.
- **Startup and animations** — The first screen loads 1.43 MB of JavaScript, down from 1.87 MB. Momo updates progress indicators together and pauses offscreen animations to reduce CPU use.
- **Files and conversation lists** — Large file transfers use less memory, and long conversation lists refresh faster on paired devices. Views that request the same Git change list share one read.
- **Work board and speed indicators** — When several views on a paired device request the same board changes, Momo fetches them once. Momo checks speeds only for visible workers and finds project names faster on large boards.
- **Token use** — Direct API requests now share a more consistent prefix for caching. File reads, command output, MCP results, selected rows and session listings contain less repeated information. Bots receive only changes to a work list they’ve already acknowledged, reducing the data sent by 81% in tests.
- **Workspace cleanup** — Momo automatically removes worktrees and local branches it created after checking that all changes are merged and the workspace is clean and idle. Saved conversations and remote branches stay intact.
- **Search and checks** — When recalling earlier conversations, Momo filters out duplicates before counting results. Only checks run for a worker’s current assignment count as evidence. Momo now recognizes nested Rust tests and stops a release if the version tag lookup fails. We updated KaTeX to 0.19.3 and Biome to 2.6.12.

## [0.18.48] - 2026-12-27

Momo가 더 빨리 열리고, 봇 그룹 채팅에서 다른 탭에 다녀와도 읽던 곳부터 이어 볼 수 있습니다.

- **그룹 채팅에서 읽던 위치** — 이전 메시지를 읽는 동안 봇이 답변을 이어 써도 화면이 아래로 끌려가지 않습니다. 다른 탭을 열었다 돌아오면 읽던 위치를 복원합니다.
- **대화 기록과 첨부파일** — 그룹 대화 기록의 일부를 읽을 수 없어도 원문과 첨부파일을 보존합니다. 같은 메시지를 동시에 여러 번 다시 보내도 작업은 한 번만 실행합니다. 대규모 그룹 테스트에서는 대화 상태를 불러오고 연결된 기기와 동기화하는 속도가 99.5% 빨라졌습니다.
- **첫 화면과 파일 뷰어** — 첫 화면에 필요한 JavaScript가 2.11 MB에서 1.87 MB로 약 238 KB 줄어 앱과 모바일 웹이 더 빨리 열립니다. 파일 뷰어에서 문서가 늦게 열려도 목차가 본문 제목과 일치합니다.
- **여러 대화가 열려 있을 때** — 그룹 답변이 한 줄씩 들어올 때마다 사이드바, 대화 목록, 할일 패널까지 다시 그리던 문제를 고쳤습니다. 세션이 많아도 각 영역에서 바뀐 내용만 갱신합니다.
- **봇과 워커의 토큰 사용량** — 역할별 도구 설명은 해당 도구가 필요할 때만 불러옵니다. 봇과 워커가 함께 쓰는 지침도 짧게 다듬어 매번 답변을 시작할 때 쓰는 토큰을 크게 줄였습니다.
- **그룹 명단과 메모리** — 봇이 이미 받은 멤버 명단을 재사용하고 메모리는 최신 내용을 중심으로 전달합니다. 테스트에서 명단을 반복해서 보내는 양은 99.4%, 메모리를 중복 전송하는 양은 70.4% 줄었습니다.

<!-- en -->

Momo opens faster and saves your place when you switch away from a bot group chat and come back.

- **Reading group chats** — You can scroll up to read earlier messages without getting pulled back down as a bot writes its reply. When you return to the tab, Momo restores your reading position.
- **Chat history and attachments** — Momo preserves the original messages and files even if part of a group’s history is unreadable. Retrying the same message several times at once starts the work only once. In large-group tests, loading a snapshot of the conversation and syncing it with paired devices was 99.5% faster.
- **Startup and file viewer** — The app and mobile web load faster with about 238 KB less JavaScript on the first screen (2.11 MB → 1.87 MB). The file viewer’s outline updates as headings appear in the document.
- **Busy chats** — As group replies stream in, Momo updates only the parts of the chat, sidebar, conversation list and task panel that changed. This keeps the interface responsive even with many sessions open.
- **Token use** — Bots and workers load tool descriptions as needed for their roles and share shorter instructions. This substantially reduces the number of tokens used at the start of each turn.
- **Group members and memory** — Bots reuse member lists they’ve already received and work from the latest memory entries. In tests, Momo sent 99.4% less repeated member list data and 70.4% less duplicate memory data.

## [0.18.47] - 2026-12-26

채팅에서 봇에게 그룹을 만들거나 다른 봇을 초대해 달라고 할 수 있습니다.

- **봇 그룹** — 그룹을 만든 봇이 기본 리더가 됩니다. 봇은 연결된 컴퓨터의 봇도 자신이 속한 그룹에 초대할 수 있습니다. 새 멤버는 그룹의 이전 대화를 읽을 수 있습니다.
- **그룹 채팅의 답변** — 한 답변에 담긴 글과 여러 카드가 봇이 작성한 순서대로 표시됩니다. 대화를 다시 열어도 각 카드는 글 사이의 제자리에 남습니다.
- **워커 시작** — 다른 작업에서 Rust 코드를 빌드하는 동안에도 새 워크트리에 패키지를 설치할 수 있어 워커가 더 빨리 시작됩니다.
- **업데이트 배포** — 배포 시간을 10분 이내로 줄이기 위해 검증을 마친 macOS 빌드 결과를 재사용하고 배포용 앱과 테스트용 앱을 동시에 빌드합니다.

<!-- en -->

You can now ask a bot in chat to create a group or invite another bot.

- **Bot groups** — The bot that creates a group leads it by default. Bots can invite others to their own group, including bots on connected computers. New members can read earlier messages in the group.
- **Group chat replies** — When a bot includes several cards in one reply, each card appears where the bot placed it in the text. The order stays the same when you reopen the chat.
- **Worker startup** — Workers can start sooner because Momo can install packages in a new worktree while a Rust build is running.
- **Publishing updates** — To meet our 10-minute release target, we reuse verified macOS binaries and build the release and test versions of the app in parallel.

## [0.18.46] - 2026-12-26

채팅에서 소리를 만들어 바로 듣고, 봇 그룹에서는 나에게 온 답과 봇끼리 주고받은 요청을 따로 볼 수 있습니다.

- **소리 만들기** — OpenAI Sound를 쓸 수 있는 ChatGPT 구독 계정을 연결하면 어느 채팅에서나 효과음, 주변 소리, 배경 음악, 대사를 읽는 음성을 만들 수 있습니다. 결과는 WAV 파일로 저장하고 채팅에서 바로 재생합니다. 생성에 쓰는 계정이 바뀌어도 사용 기록이 남습니다.
- **한눈에 보는 통계** — `통계`에서 모든 세션의 활동과 사용량을 모아 봅니다. 요청 수, 토큰, 비용을 전환하며 추이를 보고 자주 쓴 모델과 도구, 프로젝트별 비용을 확인하세요. 지금 연 대화의 통계와 컨텍스트는 `/context`나 `/session info`로 여는 `세션 정보`에 있습니다.
- **이전 메시지** — 새 메시지를 보내거나 대화를 이어갈 때 보고 있던 이전 메시지가 사라지거나 스크롤 위치가 바뀌던 문제를 고쳤습니다.
- **봇 그룹의 답변** — 봇이 다른 멤버에게 일을 맡겨도 나에게 쓴 답이 온전히 남습니다. Momo를 다시 열거나 연결이 돌아오면 중간에 끊긴 요청을 찾아 이어가고, 복구할 수 없으면 그룹에 알려 줍니다.
- **답변 속 자료** — 봇 그룹에서도 표, 차트, 사진과 파일이 해당 답변에 붙어 있습니다. 연결된 컴퓨터에서 보낸 자료도 다시 열어 볼 수 있습니다. 채팅에 자료를 표시하는 도구의 이름은 `momo_ui`로 통일했고, 이전 대화의 카드도 그대로 열립니다.
- **그룹에서 일하는 봇** — 메시지를 보낸 봇과 받는 봇의 얼굴이 한 줄에 함께 보입니다. 휴대폰에서는 입력창 위에서 그룹 전체의 할일을 열 수 있고, 버튼 하나로 메시지를 보내거나 답변을 멈출 수 있습니다.
- **봇 폴더** — 봇 이름을 바꾸면 Momo가 만든 전용 폴더 이름도 바뀌고 대화, 루틴, 실행 설정이 함께 옮겨집니다. 봇을 삭제하기 전에 지워질 대화 수와 전용 폴더의 내용까지 영구 삭제되는지 확인할 수 있습니다. 연결된 컴퓨터에서도 직접 지정한 프로젝트와 공유 폴더는 남겨 둡니다.
- **봇의 기억** — 결정을 바꾸면 봇이 관련된 예전 메모를 찾아 최신 내용을 우선합니다. 봇이 직접 고칠 수 없는 규칙과 충돌하면 어느 부분을 확인해야 하는지 알려 줍니다.
- **작업과 계정 상태** — 워커의 모델 옆에 빠른 모드 표시가 붙고, 할일에서 준비 중, 검토 대기, 검토 중, 병합 대기를 구분할 수 있습니다. 설정의 계정 목록에서는 정상 상태 표시와 모델 수를 덜어내 다시 로그인해야 하는 계정이 더 잘 보입니다.
- **디스크 정리** — 워크트리와 작업 기록을 남겨 두고 오래 쓰지 않은 빌드 결과만 정리할 수 있습니다. 봇은 시스템 임시 폴더에서 오래된 파일의 출처와 사용 여부를 확인한 뒤 더 이상 쓰지 않는 파일을 별도 질문 없이 정리할 수 있습니다.
- **설치와 도구** — Windows 설치용 Git, Bun과 Rust 빌드 도구, 앱 라이브러리와 라이선스 고지를 갱신했습니다. 차트와 ZIP 파일을 다루는 중복 코드를 줄이고 메모리 명령줄 도움말을 보완했습니다.

<!-- en -->

You can now create and play sounds in chat, and bot groups show replies to you separately from requests between bots.

- **Making sounds** — Connect a ChatGPT subscription with access to OpenAI Sound to create sound effects, ambience, background music and spoken lines in any chat. Momo saves each result as a WAV file you can play in the conversation. Usage history stays intact when Momo switches accounts.
- **Stats at a glance** — `Stats` brings together activity and usage across all sessions. Switch between requests, tokens and cost to see trends, your most-used models and tools, and costs by project. For the current chat’s figures and context, open `Session info` with `/context` or `/session info`.
- **Earlier messages** — Fixed earlier messages disappearing or the view jumping when you sent a new message or continued a chat.
- **Bot group replies** — You get the full reply even when the bot also asks another member to do something. After a restart or a lost connection, Momo checks for interrupted requests and resumes them or lets the group know if it can’t.
- **Cards in replies** — Tables, charts, pictures and files stay with the group reply they belong to. You can reopen material from connected computers too. The tool for showing cards in chat now goes by `momo_ui`. Cards in older conversations still work.
- **Working in a group** — The sender and the bots they addressed appear together on one line with their pictures. On a phone, open the whole group’s items above the message box and use one button to send or stop.
- **Bot folders** — Renaming a bot also renames its dedicated Momo folder and moves its chats, routines and launch settings with it. Before you delete a bot, Momo shows how many chats will be deleted and whether the folder and its contents will be permanently removed. Shared folders and projects you chose yourself stay in place, including on connected computers.
- **Bot memory** — When you change a decision, the bot checks related notes and gives the latest decision priority. If a rule the bot can’t edit conflicts with it, the bot points out what needs your attention.
- **Work and account status** — Workers show a speed icon next to their model when fast mode is on. You can tell when an item is being prepared, waiting for review, under review or waiting to merge. Account settings hide routine status badges and model counts so it’s easier to spot accounts that need a new sign-in.
- **Disk cleanup** — Momo can reclaim unused build files while keeping the worktree and its history. Bots can clean up old system temporary files without asking once they’ve verified where the files came from and that they’re no longer in use.
- **Setup and tools** — Updated the copy of Git installed on Windows, the Bun and Rust build tools, app libraries and license notices. We also reduced duplicate code for charts and ZIP files and improved the memory command-line help.

## [0.18.45] - 2026-12-26

바꾸기 전과 후의 이미지를 채팅에서 겹쳐 비교할 수 있고, 휴대폰에서 Momo가 더 빨리 열립니다.

- **이미지 비교** — 에이전트가 바꾸기 전과 후의 이미지를 한자리에 겹쳐 보여 줍니다. 가운데 선을 마우스, 손가락, 방향키로 움직여 비교하고, `크게 비교하기`로 넓게 볼 수 있습니다. 연결된 컴퓨터와 봇 그룹의 이미지도 같은 방식으로 비교합니다.
- **채팅 속 보고서** — 에이전트가 이미지 모음, 접었다 펴는 항목, 이름과 값 목록, 단계별 진행 상황, 바뀐 파일 목록, 숫자 옆의 작은 추세선을 채팅에 그릴 수 있습니다.
- **첫 화면** — 휴대폰과 브라우저에서 Momo를 열 때 처음 불러오는 스크립트 파일을 46개에서 15개로, 용량을 약 8% 줄였습니다. 느린 연결에서 더 빨리 열립니다.
- **봇끼리 나눈 메시지** — 봇이 다른 봇에게 쓴 메시지는 이제 세 줄이 아니라 두 줄로 접히고, `더 보기`가 둘째 줄 끝에 붙습니다. 코드와 표도 접힌 높이에 맞춰 보여 줍니다. 덧붙일 말이 없는 봇은 더 이상 상태 줄을 남기지 않습니다.
- **비밀값 보호** — 비밀번호나 키를 묻는 질문에 입력한 값이 작업을 맡긴 봇이나 세션에 전달되거나 질문 기록에 남을 수 있던 문제를 고쳤습니다. 입력창과 양식, 선택지 옆에 직접 쓴 답, 제공사 로그인에 모두 적용됩니다.
- **Antigravity와 Codex** — Antigravity가 답변을 시작하지 못하고 `operation timed out: agy acp initialize` 오류로 끝나던 문제를 고쳤습니다. 그래도 응답이 없으면 프로세스를 정리하고 한 번 더 시작합니다. UTF-8이 아닌 출력이 섞이면 Antigravity나 Codex와의 연결이 끊기던 문제도 고쳤습니다.
- **다시 작동하는 기능** — 에이전트가 미리보기 브라우저에 연결하지 못하던 문제, 한도에 걸려 다른 키로 넘어갈 때 보낸 메시지와 오류 카드가 사라지던 문제, 목표 작업의 질문과 양식의 답이 일을 맡긴 봇에게 전달되지 않던 문제를 고쳤습니다. 첫 실행 설정의 로그인 단계, 대체 모델 추가 버튼, 도구 자동 업데이트 스위치, 저장하지 않은 파일을 닫을 때 묻는 창도 제대로 작동합니다.
- **연결된 기기의 탭** — Momo를 다시 켜면 연결된 휴대폰과 브라우저에서 열어 둔 탭도 함께 돌아옵니다. 연결이 만료된 기기의 탭은 열지 않습니다. Momo를 종료하는 동안 다시 연결한 휴대폰이 페어링 화면으로 넘어가던 문제도 고쳤습니다.
- **시작 화면** — 넓은 창에서는 오른쪽 패널이 처음부터 제자리에 나타납니다. 사이드바도 열려 있던 대화를 바로 표시하고, 목록이 뒤늦게 밀리지 않습니다.
- **별도 프로필** — `MOMO_DATA_DIR`이나 `--user-data-dir`로 따로 연 Momo는 평소 쓰는 프로필의 로그인, API 키, 사용량, 대화, 메모리를 가져다 쓰지 않습니다. 평소 쓰는 프로필은 그대로입니다.
- **새 워크트리** — macOS에서 새 워크트리로 Rust 빌드 결과를 가져온 직후, 원래 폴더의 빌드가 잠깐 기다릴 수 있던 문제를 고쳤습니다.

<!-- en -->

You can now compare before and after pictures in one slider right in the chat, and Momo opens faster on phones.

- **Comparing pictures** — Agents can lay a before and an after picture over each other. Move the divider with a mouse, a finger or the arrow keys, or select `Compare full size` for a larger view. Pictures from connected computers and bot groups work the same way.
- **Reports in chat** — Agents can now draw picture galleries, folding sections, lists of names and values, step-by-step progress, lists of changed files, and small trend lines beside numbers.
- **First screen** — When you open Momo on a phone or in a browser, it now loads 15 script files instead of 46 before the first screen, about 8% less data. It opens faster on slow connections.
- **Messages between bots** — What a bot writes to another bot now folds to two lines instead of three, with `Show more` at the end of the second. Code and tables fit the folded height too. A bot with nothing to add no longer leaves a status line.
- **Protecting secrets** — Fixed cases where what you typed at a question asking for a password or key could be passed to the bot or session that asked for the work, or stay in the question history. This covers text boxes, forms, answers typed beside a choice and provider sign-ins.
- **Antigravity and Codex** — Fixed Antigravity failing to start an answer with `operation timed out: agy acp initialize`. If it still doesn’t respond, Momo ends the process and starts it once more. Output that isn’t UTF-8 no longer drops the connection to Antigravity or Codex.
- **Working again** — Agents can connect to the Preview browser again. Your message and the error card stay when a chat reaches a limit and moves to another key, and questions from goals and answers to forms reach the bot that asked for the work. The sign-in step in first-run setup, the button that adds a fallback model, the automatic tool update switch and the prompt about unsaved files also work properly.
- **Tabs on connected devices** — When you restart Momo, the tabs you left open on connected phones and browsers come back too. Tabs of devices whose connection has expired stay closed. We also fixed phones that reconnected while Momo was quitting being sent to the pairing screen.
- **Startup** — In a wide window, the panel on the right is in place from the first frame. The sidebar marks the open chat right away, and its list no longer shifts afterward.
- **Separate profiles** — A Momo opened with `MOMO_DATA_DIR` or `--user-data-dir` no longer uses the sign-ins, API keys, usage, chats or memory of your regular profile. Your regular profile is unchanged.
- **New worktrees** — On macOS, fixed a brief wait that builds in the original folder could hit right after a new worktree copied its Rust build output.

## [0.18.44] - 2026-12-25

봇 그룹에서 먼저 답하는 봇이 멤버의 질문과 보고를 챙기고, 질문함에서 연결된 컴퓨터의 지난 질문과 답까지 볼 수 있습니다.

- **그룹 질문 1차 검토** — 그룹의 `답할 봇`에서 먼저 답할 봇을 정해 두면, 다른 멤버가 `확인 필요`로 올린 새 질문을 그 봇이 먼저 봅니다. 작업에 관한 선택은 그 봇이 정해 주어 멤버가 이어서 일하고, 결제·배포·영구 삭제·보안처럼 직접 결정해야 할 일은 그대로 남겨 둡니다. 오간 내용은 그룹 대화에 보이고, 그동안에도 직접 답할 수 있습니다. 연결된 컴퓨터의 봇도 마찬가지입니다. 이미 기다리던 질문은 넘기지 않습니다.
- **멤버의 보고 전달** — 멤버가 아무도 부르지 않고 쓴 보고도 먼저 답하는 봇에게 전달됩니다. 작업이 끝난 뒤 올린 보고와 연결된 컴퓨터의 봇이 보낸 보고도 빠지지 않습니다. 답변을 멈춘 뒤 그 멤버가 다음 질문을 받지 못하던 문제도 고쳤습니다.
- **질문함 기록** — 끝난 질문이 질문함의 `기록`에 남습니다. 연결된 컴퓨터의 질문까지 최신순으로 모아 보여 주고, 직접 답했는지 봇이 정했는지, 철회·취소·만료됐는지 배지로 알려 줍니다. 한 줄로 접혀 있고, 누르면 질문과 선택지, 답이 펼쳐집니다. 비밀번호나 키를 묻는 질문의 답은 저장하지 않고, 숨긴 봇과 세션의 질문은 다른 컴퓨터에 보내지 않습니다. 연결된 컴퓨터의 Momo도 이 버전이어야 합니다.
- **봇이 관리하는 보드** — 할일 상태는 이제 봇만 바꿉니다. 체크박스와 여러 개 선택, 상태 메뉴, 다시 알림, 취소, 댓글 입력을 없앴습니다. 할일을 읽고, 봇의 질문에 답하고, 작업 세션과 링크를 여는 것은 그대로입니다.
- **할일의 프로젝트 그림** — 봇과 그룹의 할일 목록에서 프로젝트 이름 앞에 사이드바와 같은 그림이 나타납니다. 연결된 컴퓨터의 프로젝트도 같습니다.
- **봇끼리 나눈 메시지 접기** — 봇이 다른 봇에게 쓰는 메시지는 쓰는 동안 한 줄, 다 쓰면 세 줄로 접힙니다. 펼친 메시지는 다 쓴 뒤에도 펼쳐져 있고, 봇이 나에게 하는 답은 항상 전체를 보여 줍니다.
- **연결된 컴퓨터 봇의 사진과 파일** — 그룹 대화에서 연결된 컴퓨터의 봇이 보낸 사진·동영상·파일이 열리지 않던 문제를 고쳤습니다. 사진을 크게 볼 때와 `C:\Users\…` 같은 Windows 경로도 제대로 열립니다. 연결된 컴퓨터의 Momo도 이 버전이어야 합니다.
- **그룹 행과 탭** — 사이드바의 그룹 행은 할일 수를 한 줄로만 보여 줍니다. 그룹 탭과 휴대폰의 위쪽 막대는 봇 탭처럼 작업 중 표시, 그룹 프로필, 이름만 보여 줍니다.

<!-- en -->

In a bot group, the bot that answers first now looks after the other members’ questions and reports, and the question inbox keeps past questions and answers, including those from connected computers.

- **First look at group questions** — Under `Who answers`, choose a bot to answer first. When another member has a new question for you (`Needs you`), that bot sees it first. It settles choices about the work so the member can carry on, and leaves decisions that are yours, such as payments, deployments, permanent deletion and security, to you. You can follow it in the group chat and still answer the question yourself in the meantime. Bots on connected computers work the same way. Questions that were already waiting aren’t passed on.
- **Reports reach the first bot** — A member’s report now goes to the bot that answers first even when it names nobody. That includes reports posted after the work ended and those from bots on connected computers. We also fixed a member not getting its next question after you stopped its answer.
- **Question history** — Questions that have ended now stay under `History` in the question inbox. It lists those from connected computers too, newest first, and a badge shows whether you answered, a bot decided, or the question was withdrawn, canceled or expired. Each one is folded to a single line; select it to see the question, its choices and the answer. Answers to questions that ask for a password or key aren’t saved, and questions from hidden bots and sessions aren’t sent to other computers. Momo on connected computers needs this version too.
- **Boards run by bots** — Only bots change the status of their items now. The checkboxes, multiple selection, status menu, snooze, cancel and comment box are gone. You can still read items, answer a bot’s questions, and open work sessions and links.
- **Project pictures on items** — In the item lists of bots and groups, each project’s name now has the same picture as in the sidebar, including projects on connected computers.
- **Folded messages between bots** — What a bot writes to another bot is folded to one line while it’s being written and three lines once it’s done. A message you opened stays open, and a bot’s answers to you are always shown in full.
- **Pictures and files from bots on other computers** — Fixed pictures, videos and files that wouldn’t open in a group chat when the bot was on a connected computer. Full-size pictures and Windows paths such as `C:\Users\…` now open correctly too. Momo on connected computers needs this version too.
- **Group rows and tabs** — A group’s row in the sidebar now shows only its item counts, on one line. The group’s tab, and the top bar on phones, shows a working indicator, the group picture and the name, like a bot’s tab.

## [0.18.43] - 2026-12-25

연결된 컴퓨터의 봇 그룹을 어느 기기에서나 함께 쓰고, 연결된 컴퓨터의 봇과 세션도 이 컴퓨터에서처럼 관리할 수 있습니다.

- **봇 그룹 공유** — 연결된 컴퓨터에 있는 봇 그룹이 사이드바에 함께 나타납니다. 대화를 읽고 메시지와 파일을 보내거나, 답변을 멈추고 그룹을 편집·삭제할 수 있습니다. 읽은 위치도 기기끼리 맞춰집니다. 그 컴퓨터가 오프라인이어도 지난 대화는 볼 수 있습니다. 연결된 컴퓨터의 Momo도 이 버전이어야 합니다.
- **연결된 컴퓨터의 봇만으로 그룹 만들기** — 이 컴퓨터의 봇이 없어도 그룹을 만들 수 있습니다. 봇이 모두 한 컴퓨터에 있으면 그룹도 그 컴퓨터에 만들어집니다. 연결된 컴퓨터의 봇도 그룹 전용 채팅에서 답하므로 홈 채팅에 그룹 대화가 섞이지 않습니다.
- **봇 그룹 대화** — 봇이 다른 봇을 부르면 누가 누구에게 말하는지 이름 옆에 보여 줍니다. `@이름`은 강조해 표시하고, 누르면 입력창에 들어갑니다. 봇끼리 주고받은 메시지가 다섯 줄을 넘으면 접어 두고 `더 보기`로 펼칩니다.
- **그룹 모델 선택** — 그룹 입력창에서 모델과 생각 수준을 고르면 모든 멤버에게 한 번에 적용됩니다. 적용하지 못한 봇은 이유와 함께 알려 주며, 봇의 홈 채팅은 쓰던 모델을 그대로 씁니다.
- **그룹 할일과 멤버** — 모든 멤버의 할일을 한 목록으로 모아 보고, 멤버 탭에서 각 봇의 상태를 실시간으로 확인합니다. 사이드바와 탭에는 멤버 얼굴을 모은 그룹 프로필과 작업 상태가 나타나고, 그룹 순서도 바꿀 수 있습니다.
- **연결된 컴퓨터 관리** — 다른 컴퓨터에 가야 했던 작업을 이제 여기서 합니다. 봇의 접근 권한·루틴·예약 작업·커넥터 설정, 워크트리 만들기와 병합, 파일 포맷, `localhost` 미리보기, 프로젝트 이름 변경, 리소스 정리를 지원합니다. 커넥터 인증 파일은 이 컴퓨터에서 골라 봇이 있는 컴퓨터로 바로 보냅니다.
- **휴대폰 사이드바** — 왼쪽 아이콘 줄에서 기기, 봇 그룹, 봇을 빼고 데스크톱처럼 페이지 이동, 설정, 도움말만 남겼습니다. 기기와 봇은 옆 목록에서 그대로 고를 수 있습니다.
- **Windows 성능** — 봇 페이지를 탭으로 열어 두면 움직이는 봇 얼굴 때문에 제목 표시줄을 화면이 바뀔 때마다 다시 계산하던 문제를 고쳤습니다.

<!-- en -->

You can now use a connected computer’s bot groups from any of your devices, and manage its bots and sessions the way you do on this computer.

- **Shared bot groups** — Bot groups on connected computers now appear in your sidebar. You can read them, send messages and files, stop answers, and edit or delete the group. What you’ve read stays in sync across devices, and you can still read a group while its computer is offline. Momo on those computers needs this version too.
- **Groups of bots on other computers** — A group no longer needs a bot from this computer. If every bot is on the same connected computer, the group is created there. Bots on connected computers also answer in a separate chat for the group, so group messages stay out of their home chats.
- **Bot group chats** — When a bot calls another bot, you see who is talking to whom next to its name. `@name` mentions are highlighted, and selecting one adds it to the message box. Messages between bots that run longer than five lines are folded, with `Show more` to open them.
- **One model for the group** — Pick a model and thinking level in the group’s message box to set them for every member at once. Momo names any bot it couldn’t change and why. Bots’ home chats keep the model they were using.
- **Group items and members** — See every member’s items in one list and each bot’s live status in the members tab. The sidebar and tabs show a group picture made of its members’ faces along with its work status, and you can reorder your groups.
- **Managing connected computers** — You can now do more without going to the other computer: set a bot’s access, routines, schedules and connectors, create and merge worktrees, format files, preview `localhost`, rename projects and free up resources. Choose a connector’s credential file on this computer, and it goes straight to the computer running the bot.
- **Sidebar on phones** — The icon strip on the left no longer lists devices, bot groups and bots. Like on the desktop, it now has only pages, Settings and Help. You can still pick devices and bots from the list beside it.
- **Performance on Windows** — With a bot’s page open in a tab, Momo no longer measures the title bar again every time the bot’s face moves.

## [0.18.42] - 2026-12-25

봇 그룹에 사진·동영상·3D 모델과 파일을 첨부할 수 있고, 봇 그룹과 봇 설정이 대화처럼 탭으로 열립니다.

- **봇 그룹 첨부** — 그룹 채팅에 파일을 메시지당 20개까지 첨부할 수 있습니다. 첨부 버튼을 누르거나 파일을 끌어다 놓거나 붙여 넣으면 됩니다. 사진과 동영상은 채팅에서 바로 보고, 3D 모델은 돌려 볼 수 있습니다. 답하는 봇이 모두 파일을 받으며, 연결된 컴퓨터의 봇에게도 전달됩니다. 연결된 컴퓨터의 Momo도 이 버전이어야 합니다.
- **봇 탭** — 별도의 봇 페이지를 없앴습니다. 봇 그룹의 채팅과 봇의 할일목록·설정은 이제 위쪽 탭으로 열리고, 다른 탭처럼 순서를 바꾸거나 닫을 수 있습니다. 앱을 다시 켜도 열어 둔 탭이 그대로 돌아옵니다. 저장하지 않은 `SOUL.md`와 `MEMORY.md` 편집 내용은 다른 탭에 다녀와도 남고, 탭을 닫을 때는 버릴지 먼저 묻습니다.
- **봇 그룹 화면** — 그룹 채팅이 봇과의 일반 채팅과 같은 모양이 되었습니다. 모든 멤버의 할일목록과 멤버 목록은 오른쪽 패널에서 봅니다. 휴대폰에서는 목록 왼쪽에서 그룹을 바로 고를 수 있습니다.
- **봇끼리 부르기** — 봇끼리 몇 번까지 이어 부를지 정하던 설정을 없앴습니다. 메시지를 하나 보내면 한 봇은 다른 봇을 한 번씩만 부를 수 있어, 같은 호출이 되풀이되지 않고 저절로 끝납니다. 봇 하나는 이제 한 그룹에만 넣을 수 있습니다. 이미 두 그룹에 있는 봇은 직접 뺄 때까지 그대로 둡니다.
- **새 워크트리** — macOS에서 Rust 프로젝트의 워크트리를 새로 만들면, 같은 디스크에 있는 다른 작업 폴더의 외부 라이브러리 빌드 결과를 가져와 첫 빌드 시간을 줄입니다. 프로젝트 자체 코드는 항상 새로 빌드합니다.
- **필요한 테스트만 실행** — `momo check affected` 명령이 변경한 파일과 관련된 Rust, JavaScript·TypeScript, Python, Go 테스트를 찾아 줍니다. `--run`을 붙이면 바로 실행합니다.
- **다시 작동하는 기능** — 최근 버전에서 동작하지 않던 기능을 복구했습니다. 봇 이름을 바꾸면 폴더와 열린 채팅이 함께 옮겨지고, 계정 전환과 사용량 소진 알림이 다시 나타납니다. `미리보기 메모리 절약` 설정, 실행 중인 대화의 확장 기능·MCP 업데이트, 작업이 끝난 워크트리의 탭 정리도 다시 작동합니다.
- **비공개 채팅** — 봇의 홈 채팅에 입력한 내용이 Slack 스레드에 올라가지 않게 했습니다. 다른 에이전트가 보지 못하게 숨긴 채팅은 폴더를 옮겨도 계속 숨겨집니다.

<!-- en -->

You can now attach pictures, videos, 3D models and files in bot groups, and bot groups and bot settings open as tabs like your chats.

- **Attachments in bot groups** — Attach up to 20 files to a message in a group chat with the attach button, by dropping them or by pasting. Pictures and videos show right in the chat, and you can rotate 3D models. Every bot that answers gets the files, including bots on connected computers. Momo on those computers needs this version too.
- **Bot tabs** — The separate Bots page is gone. A bot group’s chat and a bot’s items and settings now open as tabs at the top, which you can reorder and close like any other. Tabs you leave open come back when you restart the app. Unsaved edits to `SOUL.md` and `MEMORY.md` are kept when you switch tabs, and Momo asks before discarding them when you close the tab.
- **Bot group layout** — A group chat now looks like a regular chat with a bot. Every member’s items and the member list are in the panel on the right. On a phone, you can pick a group from the left side of the list.
- **Bots calling each other** — We removed the settings for how many times bots can call each other in a row. After each message you send, a bot can call another bot only once, so the same calls don’t repeat and the exchange ends by itself. A bot can now be in only one group. Bots already in two groups stay in both until you remove them from one.
- **New worktrees** — On macOS, a new worktree of a Rust project reuses third-party libraries already built in another checkout on the same disk, so the first build takes less time. The project’s own code is always built fresh.
- **Run only the tests you need** — `momo check affected` finds the Rust, JavaScript, TypeScript, Python and Go tests related to the files you changed. Add `--run` to run them right away.
- **Working again** — We restored features that had stopped working in recent versions. Renaming a bot moves its folder and open chats along with it, and you see notices again when an account switches or its usage runs out. `Preview Memory Saver`, extension and MCP updates in running chats, and closing the tabs of finished worktrees also work again.
- **Private chats** — What you type in a bot’s home chat is no longer posted to a Slack thread. Chats you hide from other agents stay hidden when their folder moves.

## [0.18.41] - 2026-12-25

여러 봇과 한 채팅방에서 대화하고, 용량이 큰 사진·동영상·3D 모델도 바로 첨부해 볼 수 있습니다.

- **봇 그룹** — 사이드바에 `봇 그룹`이 따로 생겼습니다. 메시지를 보내면 그룹의 봇들이 동시에 답하고, 답을 쓰는 과정이 실시간으로 보입니다. `@이름`으로 원하는 봇만 부르거나, 누가 답할지와 봇끼리 몇 번까지 이어 부를지 정할 수 있습니다. 답변은 봇별로 또는 한꺼번에 멈출 수 있습니다. 이 컴퓨터의 봇은 그룹 전용 채팅에서 답하므로 홈 채팅에 그룹 대화가 섞이지 않습니다. 작업 항목에는 프로젝트 이름도 표시합니다.
- **큰 파일 첨부** — 첨부 파일의 크기 제한을 없앴습니다. 디스크 공간이 허용하는 만큼 보낼 수 있고, 전송률을 확인하거나 도중에 취소할 수 있습니다. 사진과 동영상은 작은 미리보기를 먼저 보여 준 뒤 원본을 필요한 만큼 불러옵니다. 3D 모델은 채팅에서 바로 돌려 볼 수 있습니다. 연결된 컴퓨터의 파일도 같은 방식으로 열립니다.
- **대화 열기** — 저장된 대화를 처음 열 때 몇 초씩 기다리던 문제를 고쳤습니다. 대화를 선택하면 바로 화면이 바뀝니다. 불러오는 동안 화면이 깜빡이거나 메시지가 사라지던 문제도 고쳤습니다.
- **봇의 질문** — 봇이 여러 가지를 물으면 한 번에 한 문항씩 보여 줍니다. 문항마다 답을 직접 쓸 수 있고, 앞뒤로 이동해도 고른 답과 쓴 내용이 남습니다. 직접 쓴 답을 보내면 다른 문항에서 고른 답이 사라지던 문제를 고쳤습니다.
- **긴 대화 압축** — Claude Code와 Codex에서도 `/compact`나 `지금 압축` 버튼으로 대화를 압축할 수 있습니다. API로 직접 연결한 모델은 실제 사용량에 맞춰 오래된 도구 출력을 먼저 줄이고, 그래도 부족하면 대화를 요약합니다. 컨텍스트 사용량에는 현재 차지하는 양과 최근 턴의 합계를 구분해 표시합니다.
- **Antigravity** — 대화가 너무 길어지면 메시지를 보낼 때마다 시간 초과 오류가 나던 문제를 고쳤습니다. 이제 최근 메시지와 이전 내용의 요약을 새 대화로 옮겨 자동으로 이어 갑니다. `/compact`도 사용할 수 있습니다.
- **봇 작업 방식** — 봇이 변경의 위험도에 맞춰 검토하고 필요한 검사만 실행하도록 기본 지침을 바꿔, 같은 검토와 검사를 반복하는 일을 줄였습니다.

<!-- en -->

You can now chat with several bots in one room, and attach and view large pictures, videos and 3D models right in the chat.

- **Bot groups** — Bot groups now have their own section in the sidebar. Send a message and the bots in the group answer at the same time, with their replies appearing live. Use `@name` to ask specific bots, or choose who answers and how many times bots can call each other in a row. You can stop one bot or all of them. Bots on this computer answer in a separate chat for the group, so group messages stay out of their home chats. Work items also show their project name.
- **Large attachments** — Attachments no longer have a size limit beyond available disk space. You can see how much of a file has been sent and cancel it partway. Pictures and videos show a small preview first, then load the original as needed. You can rotate 3D models right in the chat. Files on connected computers open the same way.
- **Opening chats** — We fixed an issue where opening a saved chat for the first time could take several seconds. The screen now changes as soon as you select a chat. We also fixed flickering and disappearing messages while a chat loads.
- **Questions from bots** — When a bot asks several questions, you now see them one at a time. You can write your own answer to each, and your choices and text are kept as you move back and forth. We fixed an issue where sending a written answer dropped the options you’d picked for other questions.
- **Compacting long chats** — `/compact` and the `Compact now` button also work with Claude Code and Codex. For models connected directly by API, Momo uses measured usage to trim old tool output first, then summarizes the chat if that isn’t enough. Context usage now shows what’s currently in use separately from the last turn’s total.
- **Antigravity** — We fixed an issue where every message in a very long chat could fail with a timeout. Momo now continues automatically in a new conversation, carrying over recent messages and a summary of earlier ones. You can also use `/compact`.
- **How bots work** — We updated the built-in instructions so bots match reviews to the risk of a change and run only the checks it needs, with less repeated work.

## [0.18.40] - 2026-12-24

저장된 대화를 열면 에이전트가 준비되는 동안 최근 메시지를 먼저 보여 줍니다.

- **대화 열기** — 대화가 많아도 저장된 대화를 더 빨리 엽니다. 연결된 컴퓨터의 대화를 열 때 기다리는 시간도 줄였습니다. 전체 기록을 불러오지 못하면 최근 메시지 위에 오류와 다시 시도 버튼이 나타납니다.
- **메모리 사용** — 닫은 대화의 데이터가 메모리에 남아 앱을 오래 켜 둘수록 사용량이 늘어나던 문제를 고쳤습니다. 대화를 삭제하면 빨리 열기 위해 저장해 둔 메시지도 함께 지웁니다.
- **작업 진행 표시** — 작업이 끝나면 생각, 도구, 스킬, 기억, 에이전트의 개수를 아이콘과 숫자로 보여 줍니다. 작업 중에는 진행 중이거나 승인을 기다리는 단계를 우선해 최대 세 줄을 온전히 보여 주고, 단계가 더 있으면 그 위에 반 줄을 표시합니다. 펼친 목록이 열 줄 이상이면 작업상자 안에서 스크롤됩니다.
- **작업 폴더 정리** — macOS에서는 봇이 맡긴 작업이 완료되거나 취소되면 작업 폴더에서 빌드 결과물과 설치된 패키지처럼 다시 만들 수 있는 파일을 자동으로 지웁니다. 브랜치를 병합하지 않았어도 정리하며, 봇이 이를 위해 승인을 기다리지 않습니다. 사흘 동안 쓰지 않은 작업 폴더도 같은 방식으로 정리하고, 디스크 공간이 부족하면 두 시간 뒤부터 정리합니다. 사용 중이거나 직접 메시지를 입력한 작업은 완료 직후 정리에서 제외합니다. 커밋, 커밋하지 않은 변경 사항, `.env` 파일, 로컬 데이터베이스는 지우지 않습니다.
- **봇 자동 실행** — 알릴 내용이 없는 자동 실행이 끝났을 때 `NO_REPLY`와 의미 없는 글자가 채팅에 나타나던 문제를 고쳤습니다.
- **업데이트 배포** — macOS와 Windows용 업데이트를 만들 때 검증을 마친 메모리 프로그램을 재사용해 중복 빌드를 줄였습니다.

<!-- en -->

When you open a saved chat, you now see its latest messages while the agent gets ready.

- **Opening chats** — Saved chats open faster, even when you have a lot of them. Chats on connected computers also take less time to open. If the full history can’t load, an error and a Retry button appear above the latest messages.
- **Memory use** — We fixed an issue where data from closed chats stayed in memory, so usage grew the longer the app was open. Deleting a chat now also removes the messages saved to help it open quickly.
- **Work in progress** — When work finishes, icons and numbers show how many thoughts, tools, skills, memory actions and agents were involved. While work is running, you see up to three full rows, with steps that are running or waiting for your approval first. If there are more steps, half a row appears above them. Expanded lists of ten or more rows now scroll inside the work card.
- **Work folder cleanup** — On macOS, when work assigned by a bot is completed or canceled, Momo automatically removes files that can be recreated, such as build output and installed packages, from its work folder. This happens even if the branch hasn’t been merged, and bots no longer wait for your approval to do it. Work folders unused for three days are cleaned up the same way, or after two hours if disk space is low. Work that’s still in use or that you’ve typed in yourself is left out of the cleanup right after completion. Commits, uncommitted changes, `.env` files and local databases are kept.
- **Bot routines** — We fixed an issue where `NO_REPLY` and stray characters could appear in chat after a routine finished with nothing to report.
- **Release updates** — We reduced duplicate builds by reusing the verified memory program when preparing updates for macOS and Windows.

## [0.18.39] - 2026-12-23

대화 이름을 바꾼 직후 이전 메시지를 불러오지 못하던 문제를 고쳤습니다.

- **대화 열기** — 이름을 직접 바꾸거나 제목이 자동으로 정해지는 사이에 대화를 열어도 이전 메시지가 정상적으로 나타납니다. 기록을 불러오는 동안 새 대화 화면이 잠깐 보이던 문제도 고쳤습니다.
- **작업 진행 표시** — 작업 중에는 요약 줄 없이 지금 하는 일만 보여 줍니다. 걸린 시간과 활동 요약은 작업이 끝나면 나타납니다. 도중에 생긴 오류는 더 이상 요약에 표시하지 않으며, 전체 내역을 펼치면 해당 단계에서 확인할 수 있습니다.
- **대화 종료** — 대화를 닫는 순간에 들어온 요청이 응답을 받지 못하고 계속 기다릴 수 있던 문제를 고쳤습니다.
- **Antigravity 봇** — 다른 컴퓨터에 있는 프로젝트 파일을 봇이 직접 읽으려다 실패하는 일을 줄였습니다. 이제 그 프로젝트가 있는 컴퓨터에 작업을 맡기도록 안내합니다.
- **보안과 코드 표시** — 앱에 포함된 라이브러리의 보안 수정을 적용했습니다. Bash, Go, Python, Rust, TypeScript, CSS 코드의 색 구분도 더 정확해졌습니다.

<!-- en -->

We fixed an issue that could keep earlier messages from loading right after a chat was renamed.

- **Opening chats** — Earlier messages now load even if you open a chat while it’s being renamed or given an automatic title. The new chat screen also no longer appears briefly while the history is loading.
- **Work in progress** — While work is running, you see only the current activity, without a summary line. The elapsed time and activity summary appear when the work finishes. Errors along the way no longer appear in the summary. Open the full list to see them on the steps where they happened.
- **Closing chats** — We fixed an issue where a request that arrived just as a chat was closing could wait indefinitely for a response.
- **Antigravity bots** — Bots are less likely to fail by trying to read project files that are on another computer. They’re now told to hand that work to the computer that has the project.
- **Security and code display** — We applied security fixes to libraries included in the app. Syntax colors are also more accurate for Bash, Go, Python, Rust, TypeScript and CSS.

## [0.18.38] - 2026-12-23

대화를 전환하는 순간에 보낸 메시지나 중지·삭제 요청이 다른 대화에 적용되던 문제를 고쳤습니다.

- **대화와 작업 폴더** — 다른 컴퓨터로 넘겼다가 돌려받은 대화가 열리지 않던 문제를 고쳤습니다. 삭제 중인 작업 폴더(임시 폴더 포함)에서 대화가 열리거나 그곳으로 옮겨지는 일도 막았습니다. 작업 폴더를 복원할 때는 복원이 끝난 뒤 대화가 열립니다.
- **작업 진행 표시** — 중복 제목을 없애고 진행 상황과 도구 사용 내역을 최대 세 줄로 보여 줍니다. 작업이 끝나면 요약을 눌러 전체 내역을 볼 수 있습니다.
- **오류 표시** — 요청이 거절되면 그 이유를 대화에 오류로 남깁니다. 그전에 완료한 작업도 그대로 보입니다.
- **omp 호환성** — `omp` 19.8.11까지 동작을 확인했습니다. 새 버전에서도 플러그인을 다시 불러올 수 있습니다. 도구 목록과 컨텍스트 들여다보기에서 서버별로 묶인 명령을 MCP 도구로 표시합니다.
- **대화 복구와 설정** — 중단된 작업을 이어갈 때 지침을 유지합니다. `/clear`로 대화를 비우면 재시작할 때 이전 메시지와 작업을 복원하지 않습니다. 앱을 종료하거나 업데이트를 위해 재시작할 때 드물게 시간이 오래 걸릴 수 있던 문제를 고쳤습니다. 대화별 모델 설정과 계정별 추가 사용료가 뒤섞이던 문제도 고쳤습니다. 설정 번역과 사용료 계산에 쓰는 단가를 업데이트했습니다.

<!-- en -->

We fixed a bug that could send a message or apply a stop or delete request to the wrong chat while you were switching chats.

- **Chats and work folders** — Chats now reopen reliably when you transfer them back from another computer. Momo prevents chats from opening in or moving to a work folder being removed, including temporary folders. When Momo restores a work folder, chats open only after the restore finishes.
- **Work in progress** — You can see progress and up to three rows of tool activity without a duplicate heading. Once the work finishes, select the summary to see the full list.
- **Errors** — If a request is rejected, the chat now shows the reason as an error and keeps earlier completed steps visible.
- **omp compatibility** — We tested Momo through `omp` 19.8.11. You can reload plugins on newer versions, and the Tools list and Context inspector now identify grouped MCP server commands as MCP tools.
- **Recovery and settings** — Resumed work keeps its instructions. After you clear a chat with `/clear`, Momo no longer restores earlier messages or jobs on restart. We fixed a rare issue that could delay quitting Momo or restarting it for an update. We fixed mix-ups in per-chat model settings and extra usage charges shown for each account. We also updated settings translations and the rates used to estimate costs.

## [0.18.37] - 2026-12-23

Codex의 전체 접근 모드에서 강제 삭제 같은 위험한 명령이 바로 차단되지 않고, 승인을 받으면 실행됩니다.

- **전체 접근 승인** — 승인 요청이 뜨면 사용자나 그 작업을 맡긴 봇이 명령을 확인하고 허용할 수 있습니다. 하위 에이전트가 보낸 승인 요청도 원래 대화에 표시됩니다. 일반 명령과 입력이 필요 없는 도구 확인은 지금까지처럼 바로 실행됩니다.
- **도구 실행 표시** — 여러 도구를 동시에 실행할 때 아직 실행 중인 도구가 중단된 것으로 표시되던 문제를 해결했습니다. 작업 중에 창을 다시 열어도 실행 중인 상태가 그대로 보입니다. 일부 도구 이름 앞에 붙던 불필요한 밑줄도 없앴습니다.
- **Antigravity 모델 새로고침** — 컴퓨터가 바쁠 때, 특히 Windows에서 모델 목록을 새로 고치거나 다시 로그인하면 설치된 도구가 구버전이라는 오류가 잘못 뜨던 일을 줄였습니다. 한 번 확인한 버전은 기억하고, 동시에 들어온 확인은 한 번으로 합칩니다. 확인에 실패하면 실제 원인을 알려 줍니다.

<!-- en -->

In Codex’s Full Access mode, risky commands such as forced deletes now ask for your approval instead of being blocked outright.

- **Full Access approvals** — You, or the bot that assigned the work, can review the command and allow it. Requests from subagents now appear in the original chat too. Ordinary commands and tool confirmations that need no input still go through right away.
- **Tool activity** — When several tools run at once, a tool that’s still running no longer shows as interrupted, even if you reopen the window partway through. We also removed a stray underscore that appeared before some tool names.
- **Antigravity model refresh** — Refreshing models or signing in again is less likely to fail with a mistaken “outdated version” error when your computer is busy, especially on Windows. Momo remembers the version it has already checked and combines checks made at the same time. If a check does fail, you’ll see the actual reason.

## [0.18.36] - 2026-12-23

봇이 맡긴 작업을 끝낸 대화를 다시 열 때 자동 정리와 겹치면 대화가 열리지 않거나 삭제되던 문제를 해결했습니다.

- **대화 다시 열기** — 이 기기나 연결된 기기에서 새 탭이나 새 창으로 열 때 자동 정리보다 여는 요청을 우선합니다. 봇이 남긴 링크로 열거나 에이전트가 메시지를 보내 다시 열 때도 마찬가지입니다.
- **작업 폴더** — 자동 정리가 이미 작업 폴더를 삭제하기 시작했다면, 반쯤 정리된 폴더에서 대화가 열리지 않도록 막습니다.
- **직접 삭제** — 대화나 작업 폴더를 직접 삭제하면 지금까지와 똑같이 바로 정리합니다.

<!-- en -->

We fixed an issue where a chat that had finished its work for a bot could fail to open again, or be deleted, if automatic cleanup was running at the same time.

- **Returning to a chat** — When you open a chat in a new tab or window, that now takes priority over automatic cleanup, on this computer and on connected devices. The same goes for chats you open from a bot’s link and chats an agent reopens by sending a message.
- **Work folders** — If automatic cleanup has already started deleting a work folder, Momo won’t open the chat in a half-removed folder.
- **Deleting it yourself** — When you delete a chat or work folder yourself, Momo still removes it right away, just as before.

## [0.18.35] - 2026-12-22

Windows에서 Claude 모델 목록이 갱신되지 않아 새 모델이 보이지 않던 문제를 해결했습니다.

- **모델 목록** — Momo가 새 목록을 불러올 때 저장이 끝나도록 잠시 기다린 뒤 목록을 갱신합니다. 저장된 목록의 유효 기간이 지나면 다시 확인하고, 사용이 중지된 모델은 목록에서 제외합니다.
- **모델 검색** — 모델 선택 창에서 Claude Opus 5.6처럼 전체 이름으로 검색하면 Opus 5.6으로 표시된 모델도 함께 나옵니다.

<!-- en -->

We fixed an issue on Windows that kept new Claude models from appearing in the model list.

- **Model list** — Momo now waits briefly for the new list to finish saving before updating what you see. It checks the saved list again when it expires and leaves out disabled models.
- **Model search** — In the model picker, searching for a full name like Claude Opus 5.6 now also finds models listed as Opus 5.6.

## [0.18.34] - 2026-12-22

Momo를 시작할 때와 그 후 15분마다 계정별 모델 목록을 자동으로 새로 고칩니다.

- **연결된 기기** — 다른 기기에서 사용할 수 있는 모델이 바뀌면 열어 둔 모델 선택 창과 설정 화면에 바로 반영됩니다.
- **도구 업데이트** — Windows에서 도구를 사용 중이라 대기하던 업데이트는 도구가 종료되면 자동으로 이어집니다.
- **모델 새로고침** — Windows에서 설치된 도구를 더 잘 찾고, 컴퓨터가 바쁠 때 최신 도구를 구버전으로 잘못 판단하는 일이 줄었습니다. 열어 둔 대화가 없어도 새로고침을 누르면 최신 모델 목록을 다시 불러옵니다.

<!-- en -->

Momo automatically refreshes each account’s model list at startup and every 15 minutes while the app is open.

- **Connected devices** — When the available models change on another device, the model picker and Settings update right away, even if they’re already open.
- **Tool updates** — On Windows, if an update has to wait because a tool is in use, Momo automatically resumes the update when the tool closes.
- **Refreshing models** — Momo finds installed tools more reliably on Windows and is less likely to mistake an up-to-date tool for an older version when your computer is busy. You can refresh the model list even when no chats are open.

## [0.18.33] - 2026-12-22

채팅에서 파일 링크를 누르면 대화 위에 미리보기가 열립니다.

- **채팅 미리보기** — 영상, 이미지, 코드 등 파일을 컴퓨터에서는 팝업으로, 휴대폰에서는 화면 아래에서 올라오는 창으로 볼 수 있습니다. 필요하면 옆 패널이나 사용 가능한 외부 앱에서 열 수 있습니다.
- **도구와 모델** — 도구와 확장 기능의 업데이트를 한 시간마다 확인합니다. 도구 업데이트가 끝나면 관련 모델 목록을 바로 갱신합니다. 모델 선택 창에서도 한 번에 여러 계정의 모델 목록을 새로 고칠 수 있습니다.
- **긴 대화** — 이미지를 지원하는 모델은 긴 대화를 이어갈 때도 최근 이미지를 참고할 수 있습니다. 이미 전달한 내용을 덜 반복해 보내므로 답변을 더 빨리 받을 수 있습니다.
- **봇 기록** — 봇 설정에서 ‘기록 시작’을 누르면 이 기기에서 봇이 내린 판단을 확인할 수 있습니다. 대화 원문이나 비밀값은 기록하지 않습니다. 봇 학습 이력에서는 같은 근거와 이유가 한 번만 표시됩니다.
- **기억 검색** — 한국어와 영어를 섞어 쓰거나 영어 동사의 시제나 명사의 단수·복수 형태가 달라져도 관련 기억을 더 잘 찾습니다.
- **임시 파일 정리** — 전송이 끝난 임시 폴더마다 보관 기간을 따로 계산해 새 전송이 있어도 오래된 폴더를 제때 정리합니다.

<!-- en -->

Click a file link in chat to preview it over the conversation.

- **File previews** — Videos, images, code and other files open in a pop-up on your computer or a panel that slides up from the bottom of your phone screen. You can also open the file in the side panel or an external app when available.
- **Tools and models** — Momo checks for tool and extension updates every hour and refreshes the relevant model lists as soon as a tool finishes updating. You can also refresh model lists across accounts with one click in the model picker.
- **Long chats** — Models that support images can refer back to recent images when you continue a long chat. Momo sends less repeated information so you spend less time waiting for replies.
- **Bot history** — Choose “Start recording” in bot settings to see decisions bots make on this device. The log excludes chat text and secrets. Bot learning history now shows each reason and its supporting evidence only once.
- **Memory search** — Momo finds related memories more reliably when you mix Korean and English or use different English verb tenses or plural forms.
- **Temporary files** — Each temporary transfer folder has its own retention period once the transfer finishes, so new transfers no longer delay cleanup of older folders.

## [0.18.32] - 2026-12-22

작업별로 어떤 완료 기준을 충족했는지 확인할 수 있고, 봇은 대화가 길어지거나 계정을 바꿔도 원래 목표를 기억합니다.

- **작업 검증** — 작업 상세에서 완료 기준별로 검증 결과와 출처를 볼 수 있습니다. 통과, 실패, 미확인, 만료를 구분해 이전 결과가 여전히 유효한지 알 수 있습니다.
- **봇 학습** — 봇이 스킬을 바꾼 근거와 버전별 검증 결과를 표시합니다. 이전 버전으로 되돌리기를 권하는 경우와 실제로 복원한 경우도 구분합니다.
- **작업 이어가기** — 봇이 완료 여부가 불분명한 작업을 다시 확인하고, 같은 문제로 막히면 방법을 바꿉니다. 다시 살펴보기로 한 시간이 오면 아직 대기 중인 작업만 확인합니다.
- **기억 정리** — 봇이 사실과 선호를 구분하고 직접 정한 규칙을 보존합니다. 중단한 정리를 이어가고, 한국어나 영어로 물어볼 때 관련 기억을 더 잘 찾습니다.
- **긴 대화** — 대화를 요약하거나 계정이나 모델을 바꿔도 작업 목표와 확인한 결과를 이어받습니다. 봇이 같은 지침을 반복해 보내는 일을 줄이고, 필요한 도구의 사용법도 더 쉽게 찾습니다.
- **이미지가 많은 대화** — 지원하는 모델에서는 한 번에 보낼 이미지가 너무 많거나 크면 최근 이미지를 우선하고, 오래된 이미지는 파일 이름 등으로 대신 보냅니다. 대화에 남은 원본은 그대로입니다.
- **자동 정리** — 봇의 작업을 병합한 뒤에도 이 기기에 작업 폴더나 작업용 사본이 남아 있으면 다시 정리합니다. 아직 반영하지 않은 변경 사항은 보존하고, 사용하지 않는 임시 파일은 72시간이 지나면 정리합니다.

<!-- en -->

You can now see which requirements each task meets, and bots keep track of the original goal even in long chats or after you switch accounts.

- **Task checks** — Open a work item to see the result and source of each check. Passed, failed, unverified and stale results are shown separately so you can tell which ones still apply.
- **Bot learning** — See why a bot changed a skill and how each version fared in checks. You can also tell whether the bot recommends restoring an earlier version or has already restored it.
- **Follow-ups** — Bots check whether work is finished before reporting and try a new approach when the same problem recurs. When a scheduled follow-up comes due, the bot checks that the item is still waiting.
- **Memory** — Bots keep facts and preferences separate, preserve your rules and pick up where they left off when organizing memories. They also find relevant memories more reliably in Korean and English.
- **Long chats** — Bots retain the goal and earlier findings when a chat is summarized or you switch accounts or models. They send fewer repeated instructions and can find guidance on using tools more easily.
- **Chats with many images** — When images exceed the size or count limit, Momo gives recent images priority and uses file names or other references for older ones on supported models. The originals stay in your chat.
- **Automatic cleanup** — Momo retries cleanup of work folders and local copies left behind after a merge. It keeps folders with pending changes and clears abandoned temporary files after 72 hours.

## [0.18.31] - 2026-12-22

작업 항목을 마감하면 봇이 연 대화가 사이드바에서 자동으로 정리되고, 채팅에서는 완료된 작업을 두 줄로 확인할 수 있습니다.

- **사이드바** — 작업 항목을 마감하면 봇이 일회성 작업이나 검토를 위해 연 대화를 함께 정리합니다. 업데이트 전에 남은 대화도 앱을 시작할 때와 이후 주기적으로 확인해 정리합니다. 직접 다시 열거나 다른 대화로 전환한 탭, 메시지를 입력한 대화, 아직 병합하지 않은 작업이 있는 대화는 그대로 둡니다. (#943)
- **채팅 작업상자** — 작업상자를 감싸던 테두리를 없애 작업 내용이 대화에 자연스럽게 이어집니다. 완료된 작업을 접으면 첫 줄에 걸린 시간과 사고·도구·스킬 사용 내역이, 둘째 줄에 총 토큰 수와 예상 비용, 작업 결과가 보입니다. 예상 비용은 `$0.12`처럼 표시하고, 일부 비용만 알 때는 `~$0.12`처럼 표시합니다. 진행 중에는 최근 세 단계와 그 앞 단계의 반 줄이 계속 보입니다. (#942)
- **도움말** — 한국어와 영어로 된 소개 문서와 모바일 웹, 원격 기기, 업데이트, 문제 해결 안내를 최신 화면과 동작에 맞췄습니다. 운영·보안·기여 가이드와 개발 문서, 작업 규칙도 갱신했습니다. (#939, #940, #941, #944)

<!-- en -->

Momo now clears bot chats from the sidebar when you close a work item and shows a two-line summary of completed work in chat.

- **Sidebar** — Closing a work item clears the one-off chats and review threads the bot opened for it, even when several reviewers took part. Momo also checks for leftover chats from earlier versions at startup and periodically afterward. It keeps tabs you reopened or switched to another conversation, chats you typed in, and chats with unmerged work. (#943)
- **Work in chat** — Work now appears directly in the conversation without an outer border. Collapse a finished task to see elapsed time, reasoning, tools and skills on the first line, then total tokens, estimated cost and results on the second. If only part of the cost is known, the amount appears as `~$0.12` instead of `$0.12`. While work continues, you still see the latest three steps and half a line of the previous step. (#942)
- **Guides** — The English and Korean introductions and guides to mobile web, remote devices, updates and troubleshooting now reflect the current app. We also updated the operations, security and contributor guides, technical documentation and development rules. (#939, #940, #941, #944)

## [0.18.30] - 2026-12-21

채팅에서 첨부 파일은 이름만 보이고, 작업상자를 접어도 최근 단계를 실시간으로 확인할 수 있습니다.

- **파일 첨부** — 파일을 선택하거나 붙여넣거나 끌어 놓으면 입력창에 파일 이름이 칩으로 표시됩니다. 칩을 지우면 첨부가 취소되고, 글 없이 파일만 보낼 수도 있습니다. 전송할 때만 `@경로`를 붙이고 말풍선에는 파일 카드를 표시합니다. 직접 입력한 경로는 그대로 보입니다. 앱에서 처리하는 슬래시 명령에는 첨부 파일을 넘기지 않고 칩을 남겨 둡니다. (#936)
- **작업 미리보기** — 작업상자를 접으면 최근 세 단계가 보입니다. 네 단계부터는 바로 앞 단계도 위쪽에 반 줄만 흐리게 표시합니다. 작업이 진행되면 미리보기가 최신 단계를 따라갑니다. (#937)
- **작업 타임라인** — 왼쪽 세로선에 단계별 상태를 표시하고 도구와 작업 내용을 한 줄로 묶었습니다. 제목을 터치해도 작업상자가 펼쳐지거나 접힙니다. (#935)
- **채팅 속 시각 자료** — 다이어그램, 미디어, 파일, 코드 변경 내용을 대화 안에서 바로 볼 수 있습니다. 전체를 감싸던 테두리를 없애고 개별 카드의 테두리는 유지했습니다. 별도 미리보기는 웹 페이지와 사용자 지정 HTML 등에 사용합니다. (#932)
- **질문과 답변** — 선택지와 입력란을 같은 형식으로 표시하고 겹친 테두리를 없앴습니다. 권한 승인 요청은 별도 카드에서 처리합니다. (#933)
- **봇 카드** — 작업 메모, 봇 만들기 제안, 다른 봇에 보낸 요청, 추가한 도구와 자동화 실행 결과를 같은 형식으로 정리했습니다. 좁은 휴대폰 화면에서도 버튼을 누르기 쉽도록 조정했습니다. 로그인이나 삭제가 진행 중일 때는 중복 조작을 막고, 도구 삭제에 실패해도 로그인 상태를 유지합니다. (#934)

<!-- en -->

Chat now shows attachments by filename and keeps the latest steps in view even when you collapse the work card.

- **File attachments** — Picking, pasting or dropping a file adds a filename chip to the composer. Remove the chip to detach the file, or send the file on its own. Momo adds the `@path` only when sending and shows a file card in the message. Paths you type stay visible. Slash commands handled by the app leave attachments in the composer. (#936)
- **Work preview** — A collapsed work card shows up to three recent steps in full. If there are more, the preceding step appears as a faded half row at the top. The preview follows the latest step as work progresses. (#937)
- **Work timeline** — Each step’s status appears on a vertical line to the left. The tool and its action share one row. Tapping the title now expands or collapses the card. (#935)
- **Visuals in chat** — View diagrams, media, files and code changes directly in the conversation. Individual cards keep their borders without an extra frame around the whole group. Separate previews remain available for web pages and custom HTML. (#932)
- **Questions and answers** — Choices and text fields use a consistent layout with no double borders. Permission requests still use a separate approval card. (#933)
- **Bot cards** — Item notes, bot creation suggestions, requests to other bots, newly added tools and automation results share a common layout. Buttons are easier to tap on narrow phones. Momo blocks repeat taps during sign-in or removal and keeps you signed in if removing a tool fails. (#934)

## [0.18.29] - 2026-12-21

구독이나 CLI로 사용한 토큰도 모델별 API 단가로 환산한 비용을 확인할 수 있습니다.

- **API 비용 환산** — 공급자가 비용을 알려 주지 않으면 `pi-catalog`에서 가져온 129개 모델의 내장 단가표로 입력·출력·캐시 읽기·쓰기 비용을 계산합니다. 단가는 토큰 100만 개당 미국 달러 기준이며, 모델에 따라 요청 시점과 캐시를 포함한 프롬프트 길이에 맞는 요금을 적용합니다. (#930)
- **중복 계산 방지** — Codex의 입력에서 캐시 읽기 토큰을 뺀 뒤 캐시 요금을 따로 계산합니다. Claude Code와 Antigravity는 입력과 캐시 사용량을 따로 보고하므로 그대로 계산합니다. 공급자가 보고한 금액은 0달러여도 우선 반영합니다. Claude Code가 나중에 누적 비용을 보내면 해당 턴의 추정액을 새로 정산된 금액으로 교체합니다.
- **누락 비용 복원** — 오늘과 어제의 봇 사용 기록에서 빠진 비용을 자동으로 채웁니다. 세션별로 해당 날짜의 전체 토큰 수, 프롬프트 토큰 수, 캐시 읽기 토큰 수가 기존 원장과 모두 일치하고 다시 계산한 금액이 기존 금액 이상일 때만 반영합니다.
- **비용 표시** — 봇 상태 팝오버와 세션 통계의 비용란에는 공급자 금액과 모델 단가가 모두 없으면 `—`를, 일부만 계산할 수 있으면 `~$2.82`처럼 금액 앞에 `~`를 표시합니다. 상태바도 같은 기준으로 비용을 표시하며, 오늘 비용을 전혀 계산할 수 없으면 두 날짜 모두 토큰 수로 비교합니다.

<!-- en -->

You can now see what the tokens you used through a subscription or CLI would cost at each model’s API rates.

- **API cost estimates** — When the provider omits the cost, Momo prices input, output, cache reads and cache writes using a built-in table of 129 models from `pi-catalog`. Rates are in US dollars per million tokens. Where applicable, Momo uses the rates in effect at the time of the request and the long-context tier for the full prompt length, including cached tokens. (#930)
- **Avoiding double counting** — Momo subtracts cache reads from Codex input before pricing them separately. Claude Code and Antigravity already report input and cache usage separately. Provider amounts take precedence, including zero. When Claude Code reports a cumulative cost later, Momo replaces the estimate for that turn with the newly reported portion of the total.
- **Recovering missing costs** — Momo automatically fills gaps in today’s and yesterday’s bot usage costs. For each session and day, the total, prompt and cache-read token counts must all match the existing ledger, and the recalculated amount must be at least as high as the recorded amount.
- **Cost display** — The bot status popover and session statistics show `—` when neither a provider amount nor a model rate is available. Partial totals start with `~`, as in `~$2.82`. The status bar follows the same pricing rules and compares token counts for both days if no cost is available for today.

## [0.18.28] - 2026-12-21

봇이 새 세션에서도 이전 대화에서 공유한 메시지와 링크를 다시 찾을 수 있습니다.

- **봇 대화 검색** — `momo_recall`이 현재 대화와 이전 세션에서 최근 128 KB 범위 밖의 메시지도 찾습니다. 봇 대화는 같은 봇에 등록된 기록만 검색하며 숨기거나 삭제한 대화는 제외합니다. 한국어는 조사가 붙은 단어도 일부만 입력해 찾을 수 있습니다. ‘유튜브 영상’으로 검색하면 사용자가 공유한 유튜브 링크를 우선 보여 줍니다. (#928)
- **이전 대화 색인** — 기존 네이티브 봇 대화 기록도 처음 검색할 때 메시지 위치를 자동으로 색인합니다. 재시작 후에도 유효한 색인을 재사용하고 새로 추가된 부분만 이어서 색인합니다. 위치 캐시에는 원문, URL, 검색어를 저장하지 않습니다. 중복 발췌문을 제거하고 발췌문은 각각 240자, 전체 응답은 8 KiB로 제한했습니다. 봇에 항상 제공하는 지침과 메모리 도구 설명도 줄였습니다. (#928)
- **상단 탭 바** — 페어링된 기기에 다시 연결할 때 임시 세션 ID가 확정 ID로 바뀌어도 이전 ID와 원격 탭 ID를 대조해 기존 탭을 제자리에서 재사용합니다. 로컬과 원격 기기별로 네이티브 세션 ID와 경로를 대조해 같은 대화가 두 번 열리지 않도록 했습니다. 봇 홈을 열 때 상태 알림이 먼저 도착해도 탭이 중복되지 않으며, 탭 바에서 닫은 탭은 재시작 후에도 숨겨집니다. 같은 폴더의 다른 대화는 별도 탭으로 유지합니다. (#927)
- **봇 역할 선택** — 파일·양식·도메인 분석, 기술 설계, 아키텍처와 구현 가능성 검토, 코드베이스 연동과 원인 조사는 기본 역할인 `worker`에 맡기도록 안내합니다. 코드 리뷰는 `review`, UI/UX는 `design`에 맡기고 `fastHelper`는 단순 상태 조회와 기계적 확인에만 사용하도록 했습니다. 공통 지침, 도구 설명, 모델 지정 안내와 내장 스킬에 같은 기준을 적용하고 계약 테스트를 추가했습니다. (#926)

<!-- en -->

Bots can now find messages and links you shared before a conversation moved to a new session.

- **Bot chat search** — `momo_recall` searches the current chat and earlier sessions, including messages beyond the most recent 128 KB. Each bot can search its own registered chats, excluding hidden or deleted chats. A partial keyword can match a Korean word even when it has a particle attached. Searching for “YouTube video” prioritizes YouTube links you shared. (#928)
- **Indexing earlier chats** — Momo automatically starts indexing message positions in existing native bot journals the first time it searches them. After a restart, it reuses a valid index and continues indexing from where it left off. The offset cache stores no message text, URLs or search terms. Momo removes duplicate excerpts and limits each excerpt to 240 characters and the whole response to 8 KiB. We also shortened the standing bot instructions and memory tool descriptions. (#928)
- **Tab bar** — When a paired device reconnects after a provisional session ID becomes permanent, Momo checks the previous ID and the remote tab ID to reuse the tab in its original position. It matches native session IDs and paths separately on each local or remote device to prevent duplicate tabs. Opening a bot’s home chat no longer creates a duplicate if a status notification arrives first. Tabs dismissed from the bar stay hidden after a restart. Other chats in the same folder keep their own tabs. (#927)
- **Bot roles** — The guidance now recommends the default `worker` role for file, form and domain analysis, technical design, architecture, feasibility checks, codebase integration and root cause investigations. It recommends `review` for code review, `design` for UI/UX and `fastHelper` only for simple status lookups and mechanical checks. We aligned the shared instructions, tool descriptions, model selection notices and built-in skills, and added contract tests for these rules. (#926)

## [0.18.27] - 2026-12-21

채팅에서 작업 과정을 한눈에 보고 필요한 단계만 펼쳐 볼 수 있습니다.

- **채팅 작업 상자** — 사고 과정, 도구와 스킬 사용, MCP 호출, 코드 편집을 하나의 타임라인에 모았습니다. 접으면 진행 중에는 현재 단계를 짧게, 완료 후에는 요약을 한 줄로 보여 줍니다. 중복 제목과 스킬 배지, 빈 결과, 앞에 붙던 `·`를 정리하고 변경 파일, 테스트 결과, 미리보기와 PR 링크는 접어도 볼 수 있게 했습니다. (#921)
- **코드 변경 내역과 터치 조작** — 텍스트 교체 전후의 차이를 접거나 펼치고 파일 경로를 복사할 수 있습니다. 긴 변경 내역은 최대 160px 또는 화면 높이의 25% 중 더 작은 영역에서 스크롤합니다. 터치 화면에서는 높이 44px 이상의 작업 상자 헤더 전체를 눌러 펼칠 수 있고, 중간 너비의 창에서도 제목과 미리보기 공간을 확보했습니다. (#921)
- **봇 상태 통계** — Claude Code의 누적 비용은 증가분만 더하고 세션을 재개할 때 이전 누적액을 복원합니다. Codex 재개 시 이미 집계한 토큰이 다시 더해지던 문제를 고쳤습니다. 세션 기록에 호출별 사용량과 시각을 보존합니다. 비용 정보가 없으면 `—`, 일부만 집계되면 `~$2.82`처럼 표시하고, 봇의 대화 항목은 ‘봇 채팅’으로 통일했습니다. (#922)
- **봇 병렬 실행** — 모든 봇의 공통 규칙과 Ready 알림, 내장 스킬에서 서로 독립적인 준비 완료 항목을 같은 턴에 모두 병렬로 시작하도록 안내합니다. 작업을 미룰 때는 `snooze_until`을 안내하고, `after`는 먼저 병합해야 하거나 파일 충돌을 피해야 할 때만 쓰도록 했습니다. (#923)
- **첨부 이미지** — 로컬과 페어링된 기기에서 채팅 카드의 `Image`가 확장자 없이 저장된 보고서 첨부 이미지를 불러오도록 고쳤습니다. 파일 시그니처로 PNG, JPEG, WebP, GIF를 확인합니다. 첨부 폴더의 심볼릭 링크와 Windows 정션, 폴더를 벗어나는 경로, 확장자 없는 SVG와 HTML은 계속 차단합니다. (#924)

<!-- en -->

You can now follow work in a single chat timeline and expand just the steps you want to see.

- **Chat work cards** — Each card brings reasoning, tool and skill use, MCP calls and code edits into one timeline. A collapsed card shows a short preview of the current step and a one-line summary when work finishes. We removed repeated titles and skill badges, empty results and stray leading `·` marks. Changed files, test results, previews and pull request links remain visible when the card is collapsed. (#921)
- **Code changes and touch controls** — You can expand or collapse a text replacement diff and copy the file path. Long diffs scroll within the smaller of 160px and 25% of the window height. On touchscreens, you can tap the entire card header, which is at least 44px tall. Medium-width windows reserve space for the title and preview. (#921)
- **Bot usage statistics** — Momo counts only increases in Claude Code’s cumulative cost and restores the previous total when a session resumes. We fixed double-counting of tokens when resuming Codex sessions. Session journals retain usage and timestamps for individual calls. The cost display shows `—` for missing prices and prefixes partial totals with a tilde, as in `~$2.82`. The breakdown now consistently uses “Bot chats”. (#922)
- **Parallel work for bots** — Shared rules, Ready reminders and built-in skills now tell all bots to start every independent ready item in parallel in the same turn. Backlog reminders suggest `snooze_until` for deferred work. The guidance reserves `after` for required merges or file conflicts. (#923)
- **Image attachments** — The `Image` component in chat cards now loads report attachments saved without file extensions on local and paired devices. Momo checks file signatures for PNG, JPEG, WebP and GIF. It continues to block symbolic links and Windows junctions in the attachment store, paths that escape the store and extensionless SVG and HTML files. (#924)

## [0.18.26] - 2026-12-20

페어링된 기기에서 새로 연 워커도 첫 셸 명령부터 전용 임시 폴더를 사용할 수 있습니다.

- **워커 임시 폴더** — Momo가 첫 어댑터를 시작하기 전에 워커 전용 임시 폴더를 만들고 셸 환경 변수 `MOMO_SCRATCH_DIR`에 경로를 설정합니다. 항목에 연결되지 않은 일회성 워커와 모델을 직접 지정한 워커도 포함됩니다. 이전 버전의 기기가 `workerRoute`만 보내도 새 워커를 인식합니다. 일반 사용자 채팅에는 워커용 폴더를 만들지 않으며, 봇 조정자를 시작할 때는 기존 워커의 임시 폴더나 해당 환경 변수를 전달하지 않습니다. (#919)

<!-- en -->

New workers on paired devices can now use their own scratch folders from the first shell command.

- **Worker scratch folders** — Before starting the first adapter, Momo creates a dedicated folder for the worker and sets the shell environment variable `MOMO_SCRATCH_DIR` to its path. This includes one-off workers without a linked item and workers launched with a specific model. Momo also recognizes new workers when an older device sends only `workerRoute`. Regular user chats receive no worker scratch folder, and bot coordinators start without inheriting a worker’s scratch folder or its environment variable. (#919)

## [0.18.25] - 2026-12-20

Momo가 워커의 임시 파일과 작업이 끝난 워크트리를 자동으로 정리하고, 지정한 모델을 사용할 수 있는 계정으로 워커를 시작합니다.

- **워크트리 정리** — 다른 세션에서 워커 브랜치를 병합했거나 같은 변경을 모두 반영한 경우에도 깨끗한 워크트리를 회수합니다. 스쿼시 병합으로 원본 커밋이 워커 브랜치에만 남으면 그 브랜치를 보존합니다. 마감된 항목에 연결된 과거 워커가 작업을 시작하지 않은 채 대기 상태로 남아 있으면 저장된 기록을 확인해 정리합니다. 진행 중인 항목의 일반 담당 워커는 병합 후에도 후속 요청을 받습니다. `.godot/`을 재생성 가능한 캐시에 추가하고, Windows에서 긴 경로도 처리하도록 `git worktree remove`에 `core.longpaths=true`를 적용했습니다. (#913)
- **워커 임시 폴더** — 세션마다 별도의 `MOMO_SCRATCH_DIR`을 만들고, 세션을 닫거나 새 대화로 전환하면 정리합니다. 새 폴더를 만들 때는 소유 프로세스가 종료된 폴더도 찾아 정리합니다. 삭제 전에 경로를 다시 확인하고 심볼릭 링크나 Windows 정션을 따라가지 않습니다. 읽기 전용이 아닌 Direct API 워커는 별도 승인 없이 임시 폴더 바로 아래의 검증된 폴더를 한 번에 하나씩 삭제할 수 있습니다. Momo는 이 제한을 우회하려는 삭제 명령을 셸에 넘기기 전에 차단합니다. `momo_item show`에서 묶음 질문의 공통 설명도 다시 볼 수 있습니다. (#914)
- **워커 모델 선택** — `momo_session_open`으로 새 로컬 워커에 `provider/id`를 지정하면 실행 전에 등록 계정을 Provider CLI, OMP, Direct API 순으로 확인합니다. 한도와 가용성을 반영해 계정을 선택하고, 격리된 홈 폴더를 사용할 수 없는 계정은 건너뜁니다. 실행 시에는 확인한 백엔드 안에서 계정을 다시 선택하고 카탈로그에 등록된 표기로 모델명을 반환합니다. (#915)
- **토큰 사용량** — Codex 워커가 `ALL_TOOLS`에서 필요한 설명만 조회하고 긴 작업은 `yield_time_ms`를 늘려 기다리도록 안내합니다. Momo 저장소의 `.ignore`는 기본 재귀 검색에서 리플레이·코퍼스 JSON 파일 59개를 제외합니다. `desktop_tools.json`은 계속 검색되며, 제외한 파일도 경로를 직접 지정하거나 `rg --no-ignore`로 검색할 수 있습니다. Codex 워커를 다시 불러올 때는 계정과 스레드가 같고 마지막 턴이 압축 없이 완료됐으며 지침이 그대로인 경우에만 중복 전송을 생략합니다. (#916)
- **봇 할 일 목록** — 로컬과 페어링된 기기의 초기 목록 및 실시간 `botHome` 업데이트에 `throwaway` 상태를 함께 전달합니다. 항목에 연결되지 않은 일회성 워커에만 **조회** 배지를 표시합니다. (#917)
- **복원 테스트** — `bridge-restore-fixture.ts`에서 EOF로 종료하는 `onTestFinished` 훅의 제한 시간을 45초로 늘렸습니다. 강제 종료까지 30초를 기다리는 동안 CI에서 10초 만에 테스트가 실패하던 문제를 고쳤습니다. (#912)

<!-- en -->

Momo now handles cleanup of worker scratch folders and worktrees automatically and matches the requested model to an eligible account.

- **Worktree cleanup** — Momo reclaims clean worktrees even when another session merged the worker branch or applied all the same changes. After a squash merge, it keeps the worker branch to preserve the original commits. Momo checks saved history to retire older workers that remain asleep on closed items without having started work. Regular workers on open items remain available for follow-ups after a merge. Momo now treats `.godot/` as a rebuildable cache and sets `core.longpaths=true` for `git worktree remove` to handle long paths on Windows. (#913)
- **Worker scratch folders** — Each worker session gets its own `MOMO_SCRATCH_DIR`. Momo cleans it up when you close the session or start a new conversation. When creating a folder, Momo also checks for and removes folders left by processes that have exited. It rechecks paths before deletion and never follows symlinks or Windows junctions. Outside read-only mode, Direct API workers can delete one verified immediate subfolder at a time without separate approval. Momo blocks deletion commands that try to bypass this check before they reach the shell. `momo_item show` again displays the shared context for grouped questions. (#914)
- **Worker model selection** — When you specify a `provider/id` for a new local worker in `momo_session_open`, Momo checks registered Provider CLI accounts first, followed by OMP and Direct API accounts. It considers quota and availability and skips accounts whose isolated home directory is unusable. At launch, Momo selects an account within the confirmed backend and returns the model name as listed in the catalog. (#915)
- **Token use** — Codex workers now get guidance to look up only the descriptions they need in `ALL_TOOLS` and use longer `yield_time_ms` intervals for long jobs. The Momo repository’s `.ignore` excludes 59 replay and corpus JSON files from default recursive searches. Searches still include `desktop_tools.json`. You can search excluded files by path or with `rg --no-ignore`. When restoring a Codex worker, Momo skips resending instructions only if the account, thread and instructions match and the last turn completed without compaction. (#916)
- **Bot task list** — The initial list and live `botHome` updates now carry the `throwaway` flag on local and paired devices. Only one-off workers without a linked item show the **Lookup** badge. (#917)
- **Restore tests** — The `onTestFinished` hook for EOF shutdown in `bridge-restore-fixture.ts` now allows 45 seconds. This prevents CI from timing out after 10 seconds while the fixture waits 30 seconds before forcing the child process to exit. (#912)

## [0.18.24] - 2026-12-20

Momo가 길거나 반복되는 도구 출력을 줄이고, 봇 워커 세션을 정리하기 전에 결과가 전달됐는지 확인합니다.

- **봇 워커** — 재시작 후에도 마지막 작업 결과나 리뷰 판정이 전달됐는지 확인하고, 사용자가 직접 열어 보거나 메시지를 보내지 않은 유휴 워커 세션을 정리합니다. 리뷰 워커는 `throwaway`를 지정하지 않아도 됩니다. 진행 중인 항목의 일반 담당 워커는 항목이 닫히거나 워커의 커밋이 병합될 때까지 후속 요청을 받습니다. 워크트리는 병합되지 않은 커밋, 커밋하지 않은 변경 사항, Git이 무시하지 않는 미추적 파일이 모두 없을 때만 정리합니다. (#902)
- **명령 출력** — `momo_output`이 Vitest 상세 로그에서 통과한 테스트를 개수로 요약하고, 같은 줄이 네 번 이상 연속으로 나오면 한 줄과 반복 횟수로 표시합니다. JSON은 데이터가 그대로 유지될 때만 문자열 밖의 공백을 줄이고, 경고나 오류가 감지되면 원문을 유지합니다. 처음 보는 diff는 전체를 보여 주고 해시만 기록해 같은 내용이 다시 나올 때만 링크로 줄입니다. (#904)
- **Direct API** — 공통 도구를 먼저 배치하고 도구 목록을 일정한 순서로 정렬합니다. Anthropic 요청에는 공통 도구와 고정 시스템 지침이 끝나는 지점마다 `cache_control`을 설정합니다. 봇과 워커의 공통 지침도 세션별 정보 앞에 배치해 프롬프트 캐시를 재사용하기 쉽게 했습니다. (#905)
- **Antigravity** — Full Access 모드에서 유효한 로컬 세션 리스가 있으면 로컬 MCP를 통해 `momo_output`을 사용할 수 있습니다. 큰 파일은 `read_file`의 `StartLine`과 `EndLine`으로 필요한 줄만 읽도록 안내합니다. (#906)
- **Claude Code** — `PostToolUse` 훅이 16 KiB를 넘는 `Read` 텍스트와 `Grep` 검색 결과나 파일 목록을 발췌하고, `additionalContext`에 이어 읽는 방법을 안내합니다. `Read`에 `limit`을, `Grep`에 `head_limit`을 지정한 경우와 오류, 비텍스트 결과, 16 KiB 이하의 출력은 그대로 둡니다. (#907)
- **OMP 파일 읽기와 검색** — 범위를 지정하지 않은 일반 `read`·`grep` 결과가 16 KiB를 넘으면 앞부분을 온전한 줄 단위로 발췌하고 다시 조회하는 방법을 안내합니다. 발췌한 줄의 hashline 표시는 유지하고, 범위나 `:raw`를 지정한 요청, 이미 잘린 결과와 오류는 그대로 둡니다. (#908)
- **OMP Bash** — 아직 줄이지 않은 출력이 4 KiB를 넘고 50 KiB 이하이면 `find`·`ls`·`git status` 목록과 일부 `git log` 이력의 앞뒤를 발췌합니다. 표준 입력만 읽는 지원 필터를 거쳐도 적용됩니다. `cat`·`grep` 같은 읽기 명령의 첫 결과는 그대로 보여 줍니다. 같은 종류의 명령에서 동일한 출력이 반복되면 이전 결과와 같다는 안내와 줄 수를 표시합니다. 대화 내용을 압축하거나 지우면 반복 기록을 초기화합니다. (#910)

<!-- en -->

Momo now shortens long or repetitive tool output and checks that bot workers delivered their results before cleaning up their sessions.

- **Bot workers** — Even after a restart, Momo checks that the latest result or review decision reached the bot before retiring idle worker sessions you haven’t viewed or messaged. Reviewers no longer need the `throwaway` flag. Regular workers stay available for follow-ups until their item closes or their commits are merged. Momo keeps worktrees with unmerged commits, uncommitted changes or untracked files that Git doesn’t ignore. (#902)
- **Command output** — `momo_output` counts passing tests in verbose Vitest logs and folds four or more consecutive identical lines into one line with a count. It removes whitespace outside JSON strings only when the data stays intact and leaves detected warnings and errors in full. It shows each new diff in full and records its hash to replace exact repeats with links. (#904)
- **Direct API** — Momo sorts tools consistently, putting shared tools first. Anthropic requests set `cache_control` at the end of the shared tools and again after the fixed system instructions. Shared bot and worker instructions also come before session details to help reuse cached prompts. (#905)
- **Antigravity** — Sessions in Full Access mode with a valid local session lease can use `momo_output` through local MCP. For large files, Momo explains how to read just the lines needed with `StartLine` and `EndLine` in `read_file`. (#906)
- **Claude Code** — The `PostToolUse` hook previews `Read` text and `Grep` matches or file lists over 16 KiB and explains how to continue in `additionalContext`. It leaves results intact when you specify `limit` for `Read` or `head_limit` for `Grep`, and preserves errors, non-text results and output of 16 KiB or less. (#907)
- **OMP file reads and searches** — For ordinary, unbounded `read` and `grep` results over 16 KiB, Momo previews whole lines from the start and explains how to request more. It preserves hashline markers on those lines and leaves explicit ranges, `:raw` requests, previously truncated results and errors untouched. (#908)
- **OMP Bash** — For output over 4 KiB and up to 50 KiB that hasn’t already been shortened, Momo previews the start and end of `find`, `ls` and `git status` listings and selected `git log` histories. This also works through supported filters that read only from standard input. Read commands such as `cat` and `grep` keep their first result in full. When the same kind of command returns identical output, Momo shows a repeat notice with the line count. Compacting or clearing the conversation resets repeat detection. (#910)

## [0.18.23] - 2026-12-20

한도가 일찍 초기화된 계정은 바로 순환 목록에 복귀하고, 태블릿에서 키보드를 열어도 사이드바는 그대로 보입니다.

- **한도 순환** — 공급사가 예정보다 일찍 한도를 초기화해 사용량에 여유가 생기면 차단 기록을 갱신하고 계정을 순환 목록에 바로 복귀시킵니다. 5시간 한도처럼 다른 한도의 사용률이 여전히 100%라면 계정은 계속 제외하고, 최신 정보를 기준으로 초기화까지 남은 시간을 표시합니다. 차단 전에 받은 응답으로는 차단을 해제하지 않습니다. (#898)
- **태블릿 사이드바** — 화면 키보드가 올라와 화면 높이가 500px 아래로 줄어도 휴대폰 레이아웃으로 바뀌거나 사이드바가 저절로 닫히지 않습니다. 태블릿을 돌리면 이전처럼 화면 방향에 맞춰 레이아웃이 바뀌고, 사이드바는 직접 닫을 수 있습니다. (#900)
- **봇 할일목록** — ‘진행 중’ 항목을 ‘확인 필요’ 바로 다음에 보여 줍니다. 완료·취소 항목은 닫힌 시각과 관계없이 번호가 큰 순서로 정렬합니다. (#899)
- **명령 출력** — `find`·`ls`·`git status`·`git log`의 목록을 파이프로 걸러도 긴 결과는 자동으로 발췌하고 저장본을 검색해 다시 읽을 수 있습니다. `rg`·`grep`·`cat`의 파이프 결과는 `query`로 검색하면 일치하는 부분을 보여 주고, 동일한 출력이 반복되면 링크로 줄여 보여 줍니다. 파이프 뒤에는 표준 입력만 읽는 `head`·`tail`·`sort`·`uniq`·`nl`·`cut`·`wc`·`tr`·`grep`·`rg`·`sed -n`을 지원합니다. 오래 걸리는 명령은 에이전트가 완료 여부를 너무 자주 확인하지 않도록 대기 안내를 보강했습니다. (#895)
- **Direct API** — 끝 줄(`end_line`)을 지정하지 않은 `read_file` 결과나 `grep` 결과가 16 KiB를 넘으면 UTF-8 문자가 잘리지 않도록 일부만 발췌해 전달합니다. 파일은 `start_line`·`end_line`으로 원하는 줄을 다시 읽고, 검색은 `path`·`glob`으로 범위를 좁히거나 `start_match`로 이어 보는 방법을 안내합니다. (#896)
- **세션 시작** — 프로젝트 공통 지침(`AGENTS.md`)과 호스트 MCP 도구의 긴 설명을 다듬어 세션마다 모델에 보내는 고정 입력 크기를 줄였습니다. (#897)

<!-- en -->

Momo now puts accounts back in rotation after an early quota reset and keeps the sidebar open when you bring up the keyboard on a tablet.

- **Quota rotation** — When a provider resets a quota early and usage is back below the limit, Momo updates the block record and immediately returns the account to rotation. If another window, such as the five-hour window, is still at 100%, Momo keeps the account out of rotation and updates the countdown to the next reset. Usage reports from before the block cannot clear it. (#898)
- **Tablet sidebar** — Even if the on-screen keyboard leaves less than 500px of screen height, Momo keeps the tablet layout and leaves the sidebar open. The layout still adjusts when you rotate the tablet, and you can still close the sidebar yourself. (#900)
- **Bot to-do list** — “Working” now appears just below “Needs you.” Completed and canceled items appear in descending order by item number, regardless of when they closed. (#899)
- **Command output** — Momo automatically previews long listings from `find`, `ls`, `git status` and `git log` even after filtering them through a pipe. You can search and reopen the saved output. For piped `rg`, `grep` and `cat` results, `query` shows matching passages and Momo replaces exact repeats with a link. Supported filters are `head`, `tail`, `sort`, `uniq`, `nl`, `cut`, `wc`, `tr`, `grep`, `rg` and `sed -n` when they read only from standard input. Updated guidance helps agents check long-running commands less often. (#895)
- **Direct API** — For `read_file` without `end_line` and for `grep`, results over 16 KiB now come as previews that preserve complete UTF-8 characters. Each preview explains how to read specific lines with `start_line` and `end_line`, narrow a search with `path` or `glob`, or continue with `start_match`. (#896)
- **Session startup** — Shorter project instructions (`AGENTS.md`) and more concise descriptions of host MCP tools reduce the amount of text sent to the model at the start of each session. (#897)

## [0.18.22] - 2026-12-20

Momo가 파일 이름과 오류 메시지를 더 정확히 구분하고, 긴 명령 결과를 다시 읽을 때 필요한 부분만 보여 줍니다.

- **파일 목록** — 파일 이름에 `error`나 `warn`이 들어 있어도 `find`·`ls`·`git status`의 긴 목록을 줄여 전달합니다. `Permission denied`나 `No such file` 같은 실제 오류, Git 충돌, 시크릿이 포함된 출력은 그대로 두고, 처음 보거나 내용이 바뀐 패치도 원문으로 보여 줍니다. (#892)
- **출력 검색과 다시 보기** — `cat`·`rg`·`sed -n`·`head`·`tail` 같은 읽기 명령과 목록 조회를 `&&`로 연결해도 동일한 결과가 반복되면 링크로 대체합니다. 첫 조회부터 `query`를 지정하면 일치하는 줄과 주변 내용만 보여 줍니다. 검색어나 줄 범위 없이 저장된 출력을 다시 열면 최대 8,192바이트까지 미리 보여 주고 나머지를 읽는 방법을 안내합니다. (#893)
- **명령 대기와 테스트** — 오래 걸리는 명령의 완료 여부를 워커가 짧은 간격으로 반복 확인하지 않도록 대기 안내와 도구 설명을 간결하게 다듬었습니다. 테스트에서 이미 종료된 프로세스를 확인할 때 `kill` 오류 메시지가 출력에 섞이던 문제도 고쳤습니다. (#893)

<!-- en -->

Momo now distinguishes file names from error messages more reliably and shows just the parts you need when revisiting long command output.

- **File listings** — Momo shortens long `find`, `ls` and `git status` listings even when file names contain `error` or `warn`. It keeps output with actual errors such as `Permission denied` or `No such file`, Git conflicts or secrets intact. New and changed patches also appear in full. (#892)
- **Searching and revisiting output** — When you combine read commands such as `cat`, `rg`, `sed -n`, `head` and `tail` with listings using `&&`, Momo replaces exact repeats with a link. Specify `query` on the first read to see just the matching lines and their context. Reopening saved output without a search term or line range shows a preview of up to 8,192 bytes and explains how to read the rest. (#893)
- **Waiting for commands and running tests** — Shorter worker instructions and tool descriptions guide workers to check long-running commands less often. Fixed stray `kill` errors in test output when checking processes that had already exited. (#893)

## [0.18.21] - 2026-12-20

Momo가 에이전트의 역할과 작업에 맞춰 모델과 추론 강도를 고르고, 긴 명령 출력에서 필요한 부분만 찾아 읽습니다.

- **모델 자동 선택** — 다섯 백엔드에서 같은 기준으로 작업을 분류하고, 봇이 덧붙인 안내문은 난이도 판단에서 제외합니다. 간단한 일회성 확인에는 경량 모델을 우선합니다. Gemini Pro를 경량 모델로 잘못 분류하던 문제를 고치고 `task` 역할에 지정한 추론 강도를 유지합니다. (#888)
- **명령 출력** — `git status`·`git log` 목록 조회나 `ls`, `find`, Cargo, Vitest, Biome 명령이 성공하면 긴 출력을 줄여 모델에 전달합니다. `bunx`·`npx`로 실행한 검사와 지원하는 명령끼리 `&&`로 연결한 경우도 포함합니다. 여러 줄에 걸친 진단은 그대로 보존합니다. (#889, #885)
- **출력 다시 보기** — `rg`·`grep`·`cat` 결과는 같은 내용이 반복될 때만 링크로 대체하고, 새 출력을 임시 보관할 때 기존 링크를 보호합니다. `query`로 원문에서 검색어 앞뒤 줄을 함께 읽고 `stats`로 절약한 바이트 수를 확인할 수 있습니다. (#885, #889)
- **도구 안내** — 모델에 보내는 내장 도구의 입력 형식과 공통 안내, 카드 표시 도구 설명을 줄였습니다. 한국어 일반 단어나 워커의 보고 내용을 MCP 서버 이름으로 오인해 설치를 요청하던 문제도 고쳤습니다. (#890, #882)
- **봇 대화** — 자동 제목이 뒤늦게 도착해도 편집 중인 이름을 유지하고, 재시작 후에도 닫은 대화의 제목을 복원합니다. 검색 결과에서 이전 대화를 구분해 표시하고, 기록이 비어 있으면 안내와 재시도 버튼을 보여 줍니다. 대화 상자의 키보드 포커스도 바로잡았습니다. (#882)
- **대화 삭제** — 우클릭과 `⋯` 메뉴 모두 실행 직전에 대상 대화가 바뀌었는지 확인합니다. 대화를 삭제해도 다른 봇이 아직 메시지를 쓰지 않은 대화나 다른 백엔드의 기록은 보존합니다. (#882)
- **로그와 릴리즈 검사** — 로그를 구독한 창에만 새 로그를 보냅니다. 릴리즈 전에 도구 관련 테스트 파일 229개를 모두 검사하도록 하고 Linux에서 Git 테스트가 간헐적으로 실패하던 문제를 고쳤습니다. (#887)

<!-- en -->

Momo now chooses a model and reasoning effort based on the role and task, and can search long command output for just the lines it needs.

- **Automatic model selection** — All five backends classify tasks the same way and exclude instructions added by the bot when judging difficulty. Simple one-off checks favor lightweight models. Momo now classifies Gemini Pro correctly and keeps the reasoning effort you set for the `task` role. (#888)
- **Command output** — Momo shortens long, successful listings from `git status`, `git log`, `ls` and `find`, as well as successful Cargo, Vitest and Biome output. This includes checks run with `bunx` or `npx` and `&&` chains where every step is supported. Multiline diagnostics stay intact. (#889, #885)
- **Revisiting output** — Momo links `rg`, `grep` and `cat` results only on exact repeats and protects existing links when saving temporary copies. Use `query` to find matching lines with context in the original output and `stats` to see how many bytes were saved. (#885, #889)
- **Tool instructions** — Shortened the built-in tool schemas, shared instructions and chat card descriptions sent to the model. Ordinary Korean words and text in worker reports no longer trigger false prompts to install MCP servers. (#890, #882)
- **Bot chats** — A late automatic title no longer overwrites a name you’re editing. Closed chats keep their titles after a restart. Search results label previous chats, empty histories offer an explanation and a retry button, and dialogs handle keyboard focus correctly. (#882)
- **Chat deletion** — Both the right-click and `⋯` menus check that the target chat hasn’t changed before acting. Deleting a chat preserves other bots’ chats with no messages yet and records from other backends. (#882)
- **Logs and release checks** — Only windows following a log receive new lines. Releases now require all 229 tooling test files to pass. Fixed an intermittent Git test failure on Linux. (#887)

## [0.18.20] - 2026-12-20

이번 버전에서 Autopilot이 제거되므로 업데이트하기 전에 실행 중인 Autopilot을 모두 멈춰 주세요.

- **봇 대화** — 모델, 계정 또는 백엔드를 바꾸면 이전 대화가 새 대화처럼 따로 표시되던 문제를 고쳤습니다. ‘이전 대화 보기’ 메뉴나 검색에서 전환 전 기록을 읽기 전용으로 열 수 있습니다. (#880, #881)
- **명령 출력** — 지원하는 테스트·빌드·린트 명령이 성공했을 때만 긴 출력을 줄여 모델에 전달합니다. 원문은 같은 세션에서 다시 읽을 수 있도록 최대 1시간 보관합니다. (#883)
- **메모와 기능 목록** — Codex와 Claude Code에서 봇 대화를 이어 갈 때 이미 전달한 메모와 기능 목록은 내용이 바뀔 때만 다시 보냅니다. (#884)
- **페어링한 기기** — 인식할 수 없는 워크트리 유형이 있어도 연결된 컴퓨터의 프로젝트 목록이 표시됩니다. (#879)
- **내장 스킬** — Matt Pocock의 스킬 모음을 1.3.2로 업데이트했습니다.

<!-- en -->

This release removes Autopilot, so please stop all running Autopilot tasks before updating.

- **Bot chats** — Switching models, accounts, or backends no longer makes an earlier chat appear as a separate new chat. Open the earlier history in read-only mode from “View previous chats” or search. (#880, #881)
- **Command output** — Momo shortens long output only when a supported test, build, or lint command succeeds. The model can reread the full output in the same session for up to an hour. (#883)
- **Notes and capabilities** — When you continue a bot chat in Codex or Claude Code, Momo resends previously delivered notes and lists of available tools and skills only when they change. (#884)
- **Paired devices** — A connected computer’s projects stay visible even when Momo encounters an unfamiliar worktree type. (#879)
- **Built-in skills** — Updated Matt Pocock’s skill pack to 1.3.2.

## [0.18.19] - 2026-12-19

이미지가 많은 대화에서 다른 프로바이더의 모델로 바꿀 때 8초 뒤에 시간 초과 오류가 나던 문제를 고쳤습니다.

- **세션 재시작** — 세션을 다시 시작한 뒤 ‘에이전트가 응답하지 않아요’ 배너가 잘못 뜨던 문제도 고쳤습니다. (#877)

<!-- en -->

Switching to another provider’s model in a conversation with many images no longer times out after eight seconds.

- **Session restarts** — Momo no longer shows a false “The agent isn't responding” warning after you restart a session. (#877)

## [0.18.18] - 2026-12-19

원격 기기의 연결이 끊기거나 호스트를 다시 시작해도 맡긴 작업이 이어지고, 휴대폰에서 모델을 바꿀 때 연결된 컴퓨터가 ‘오프라인’으로 잘못 표시되던 문제를 고쳤습니다.

- **휴대폰과 원격 대화** — 탭이 준비 중이거나 종료된 상태를 컴퓨터와 연결이 끊긴 상태와 구분합니다. 공유 탭에서 다시 시도하면 호스트의 현재 상태를 불러옵니다. 대화 이름을 바꾸면 새 제목이 데스크톱과 페어링한 기기에 반영되고, 실행 중이라 삭제할 수 없는 대화는 그 이유를 표시합니다. 원격 탭의 모델 설정과 역할 선택도 다시 작동합니다. (#830)
- **연결 끊김과 재시작** — 기기에서 맡긴 작업은 호스트를 다시 시작해도 그 기기의 탭에서 이어집니다. 기기를 다시 켜면 호스트에서 계속 실행되던 탭에 연결하고, 오프라인일 때 닫은 탭은 되살리지 않습니다. 이미 기기에 전달한 요청은 재연결을 기다리고 전달하지 못한 작업만 호스트가 맡습니다. 공유를 끄거나 페어링을 해제한 기기의 탭은 다시 열지 않습니다. (#836)
- **원격 기기와 작업 보드** — 세션 목록과 작업 보드에 원격 기기의 이름과 연결 상태를 바로 표시합니다. 연결이 끊기면 대화 제목과 답변을 가리고, 다시 연결되면 숨김 설정을 확인한 뒤 결과를 가져옵니다. 보고 있지 않은 탭의 서브에이전트 목록도 갱신합니다. (#827, #829)
- **로컬 대화와 복원** — 앱의 내부 프로세스가 예기치 않게 종료돼도 진행 중이던 작업을 원래 탭에서 이어갑니다. 새 대화의 워크트리 생성, 쉬는 탭의 메모리 회수, 닫은 탭이 남긴 프로세스 정리가 제대로 작동합니다. 같은 폴더에서 작업하는 세션끼리 편집 중인 파일을 확인하고, 작업 폴더가 사라진 대화는 복원할 수 있는지 알려 줍니다. (#832)
- **계정과 로그인** — 로그인 중에 페이지를 새로 고쳐도 로그인이 이어지고, 새 로그인 정보는 열려 있는 omp 세션에도 적용됩니다. 한 OMP 계정에서 프로바이더 하나가 한도에 걸리면 같은 계정의 다른 프로바이더로 작업을 이어갑니다. omp의 모델 목록을 계정별로 저장해 세션을 시작하기 전에도 표시합니다. (#831, #856, #857)
- **설정과 사이드바** — 프로필, 대화 언어, 제안, 기본 브라우저를 바꾸면 열린 세션에 바로 적용합니다. 데스크톱 사이드바의 검색 줄에 명령 팔레트 버튼을 추가했습니다. OMP 계정이 없으면 통계를 시작 중이 아니라 꺼짐으로 표시하고, 에이전트 정의를 열 때 오류가 있으면 함께 보여 줍니다. (#858, #860–#862)
- **빌드와 워커 시작** — Momo 소스를 빌드할 때 남은 메모리에 맞춰 사용 한도를 정해 메모리 부족으로 중단되는 일을 줄였습니다. 워커가 빌드 순서를 기다리는 시간은 준비 제한 시간에서 제외하고, 준비에 실패하면 이유와 로그 위치를 작업을 맡긴 세션에 알립니다. (#834, #873)
- **검색과 화면** — 긴 대화에서 검색어를 입력할 때 화면이 멈추지 않도록 했습니다. 미리보기는 페이지 이동 중에도 화면 크기를 맞춥니다. 휴대폰을 가로로 돌려 여러 줄을 입력해도 보내기 버튼이 보이고, 터치 버튼을 누르기 쉽게 넓혔습니다. (#871)
- **진단 로그** — 아주 긴 문자열에서 비밀 정보를 가릴 때 처리 시간이 급격히 늘던 문제를 고쳤습니다. 원격 연결 상태, 대화 삭제와 이동, 메모리 동기화 결과를 기록하고 실패 로그의 대화 경로를 가립니다. (#830, #834, #859)

<!-- en -->

Work you start from a paired device now continues after a dropped connection or a host restart, and switching models on your phone no longer shows a connected computer as offline.

- **Phone and remote conversations** — Momo now tells a tab that is still starting or has stopped apart from a lost connection. Retrying in a shared tab loads its current status from the host. Renaming a conversation updates its title on the desktop and paired devices, and Momo explains when a running conversation can’t be deleted. Model settings and role selection work again in remote tabs. (#830)
- **Disconnects and restarts** — Work started from a device continues in that device’s tab after the host restarts. When the device comes back, it reconnects to tabs the host kept running, and tabs you closed while offline stay closed. Requests already handed to the device wait for it to reconnect, and the host takes over only those it never delivered. Tabs don’t reopen for a device after you turn off sharing or unpair it. (#836)
- **Remote devices and the work board** — The session list and work board show each remote device’s name and connection status right away. While a device is disconnected, its conversation titles and replies stay hidden. After it reconnects, Momo checks its visibility settings before collecting results. Subagent lists also update in tabs you aren’t viewing. (#827, #829)
- **Local conversations and recovery** — If an internal Momo process stops unexpectedly, work in progress continues in its original tab. Creating a worktree for a new conversation, freeing memory from idle tabs and cleaning up processes left by closed tabs now work properly. Sessions sharing a folder can see which files the others are editing, and Momo tells you whether a conversation’s missing folder can be restored. (#832)
- **Accounts and sign-in** — Signing in continues if you reload the page, and new credentials reach omp sessions that are already open. When one provider in an OMP account reaches its limit, work continues with another provider in the same account. Momo saves omp’s model list for each account, so you can see it before starting a session. (#831, #856, #857)
- **Settings and the sidebar** — Changes to your profile, conversation language, suggestions and default browser apply to open sessions right away. The desktop sidebar’s search row has a command palette button. Without an OMP account, statistics show as off instead of starting, and opening an agent definition shows any errors in it. (#858, #860–#862)
- **Builds and worker startup** — Building Momo from source now sets its memory limit from what’s available, so fewer builds stop for lack of memory. Time a worker spends waiting for its turn to build no longer counts toward its setup limit. If setup fails, the session that assigned the work gets the reason and the log location. (#834, #873)
- **Search and layout** — Typing a search in a long conversation no longer freezes the screen. Preview keeps its layout in sync while a page navigates. On a phone in landscape, Send stays visible with a multiline draft, and touch targets are larger. (#871)
- **Diagnostic logs** — Masking secrets in very long strings no longer slows down sharply. Logs now record remote connection changes, conversation deletions and moves, and memory sync results, and hide conversation paths in failure entries. (#830, #834, #859)

## [0.18.17] - 2026-12-19

모델을 바꿔도 대화와 초안이 유지되고, 대기 중인 메시지는 선택한 모델이 확인된 뒤에만 전송됩니다.

- **모델 전환과 입력창** — 모델을 바로 바꾸거나 다음 메시지부터 바꾸도록 예약하면 전환이 끝날 때까지 입력창과 작업 보드의 메시지 전송을 보류합니다. 재연결 후 모델을 다시 골라야 하면 입력창에 전송이 보류된 이유가 표시됩니다. 계정을 바꿀 때 같은 대화가 두 번 표시되던 문제도 고쳤습니다. (#817, #869)
- **시간 초과와 사용 한도** — 모델을 바꿀 때 대화 기록을 불러오는 데 5초가 넘으면 같은 대화를 한 번 더 조회합니다. 사용 한도에 걸려 계정이 자동으로 바뀔 때 긴 대화에서도 마지막 요청을 유지합니다. 마지막 요청이 요약에만 남아 있으면 그 요약을 전달합니다. 이미지만 보낸 경우에는 이미지 요청이었다는 표시를 남깁니다. (#872)
- **원격 대화 목록과 숨김 설정** — 페어링한 컴퓨터에서 대화가 계속 바뀌어도 재연결 후 목록이 표시됩니다. 목록을 읽지 못하면 기다리던 요청이 최신 목록을 다시 조회합니다. 페어링한 기기의 에이전트가 대화를 요청하면 조회 전후에 숨김 여부를 확인해 숨긴 대화는 보내지 않습니다. (#852, #841)
- **원격 대화 열기** — 대화가 삭제됐는지, 탭을 시작하거나 등록하지 못했는지 구분합니다. 이 컴퓨터에서 이미 연 대화는 기존 탭으로 이동하고, 다른 컴퓨터에서 열려 있으면 해당 기기를 안내합니다. 대화 경로를 확인할 수 있으면 안내에서 같은 컴퓨터로 다시 시도할 수 있습니다. 휴대폰에서는 같은 탭에 뷰어로 참여할 수 있습니다. (#830)
- **원격 워커** — 관리형 워커를 만들기 전에 원격 컴퓨터의 설정이나 작업 상태를 바꾸지 않고 실행 환경을 확인합니다. 사용할 계정이 없을 때와 조회에 실패했을 때를 구분합니다. 작업을 맡긴 세션과 현재 담당 워커를 확인해 이전 워커의 명령과 보고를 차단합니다. 재연결하면 보고 전송을 재개합니다. 워커 시작에 실패해 변경 사항을 되돌리던 중에 연결이 끊겼다면 남은 정리 작업도 마칩니다. (#816, #821)
- **완료 보고와 작업 기록** — 탭을 닫았거나 워커가 쉬고 있어도 작업을 실행한 기기에서 기록을 조회합니다. 재시작 후 탭을 복원하거나 만료된 첨부를 다시 올려도 같은 완료 보고를 알아봅니다. 재전송할 때 보고 ID가 충돌하거나 자동 완료된 작업의 보고가 발신함에 남던 문제를 고쳤습니다. (#809)
- **미리보기와 입력창** — 첫 페이지를 열 때 화면 배치와 페이지 이동이 서로 기다리며 멈추던 문제를 고쳤습니다. 로컬 서버가 늦게 시작되면 자동으로 다시 연결합니다. 페이지를 열자마자 다른 주소로 이동할 때도 멈추지 않습니다. 제목 없는 페이지의 방문 기록에 이전 제목이 붙지 않고 다운로드 후에도 뒤로 가기와 앞으로 가기가 작동합니다. 입력창의 작업 중 표시가 일정한 속도로 움직이는지 확인하는 테스트도 보강했습니다. (#810, #870, #812, #819)
- **내장 스킬** — ECC 2.2.3 스킬 팩의 문서 관리, E2E 테스트, 보안 검토, Spring Boot 검증 지침을 갱신했습니다.

<!-- en -->

Switching models keeps your conversation and draft, and queued messages wait until Momo confirms the model you chose.

- **Model changes and the composer** — Whether you switch immediately or choose a model for your next message, the composer and work board both wait for confirmation before sending. If you need to choose the model again after reconnecting, the composer explains why your message is on hold. Switching accounts no longer shows the same conversation twice. (#817, #869)
- **Timeouts and usage limits** — If loading the conversation takes more than five seconds during a switch, Momo retries once. When a usage limit triggers an automatic account switch, Momo keeps your last request even in long conversations. If only a summary of the last request remains, Momo passes it along. An image marker identifies requests that contained only an image. (#872)
- **Remote conversations and privacy** — The list now loads after you reconnect even while conversations keep changing on the paired computer. If a read fails, waiting requests fetch the latest list. When an agent on a paired device requests a conversation, Momo checks its visibility before and after loading it and withholds hidden conversations. (#852, #841)
- **Opening a remote conversation** — Momo distinguishes a deleted conversation from a tab that failed to start or register. Momo switches to a matching tab on this computer or tells you which other computer has the conversation open. When the session path is available, the notice lets you retry on the same host. On a phone, you can join as a viewer. (#830)
- **Remote workers** — Before creating a managed worker, Momo checks the remote computer’s setup without changing its settings or task state. The error tells you whether the check failed or no eligible account was available. Momo verifies who assigned the task and which worker owns it to block commands and reports from previous workers. After reconnecting, Momo resumes report delivery and finishes cleaning up failed launches. (#816, #821)
- **Completion reports and work history** — You can read a worker’s history on the computer where it ran even after the tab closes or the worker goes to sleep. Momo recognizes a repeated completion report after it restores tabs on restart or uploads an expired attachment again. Fixed report ID conflicts on retry and reports left in the outbox after a task finished automatically. (#809)
- **Preview and the composer** — Fixed a stall when the first page and the window layout waited for each other. Preview reconnects when a local server starts late and follows redirects as soon as a page loads. Untitled pages no longer inherit the previous title in history. Back and Forward work after a download. Improved checks that the composer’s activity indicators keep moving at a steady pace. (#810, #870, #812, #819)
- **Built-in skills** — Refreshed the ECC 2.2.3 guidance for documentation, end-to-end testing, security reviews, and Spring Boot verification.

## [0.18.16] - 2026-12-18

Codex 봇이 Momo 도구로 워커에게 작업을 맡길 수 있도록 승인 처리를 고치고, 계정을 바꿔도 홈 대화가 이어지도록 했습니다.

- **봇 도구와 권한** — 전체 접근에서는 허용된 Momo 도구를 바로 실행합니다. 항상 묻기에서는 승인 요청을 표시하고 답을 기다립니다. 연결이 끊기면 다음 요청에서 다시 연결하며 실패한 작업을 임의로 반복하지 않습니다. 프로젝트 파일 편집은 계속 워커에게 맡깁니다. 외부 서버가 사용을 철회한 도구는 실행하지 않습니다.
- **홈 채팅** — 계정이나 모델을 바꿀 때 대화가 새 채팅으로 갈라지거나 재시작 후 이전 기록이 끊기던 문제를 고쳤습니다. 직접 만든 빈 채팅과 닫은 탭의 상태를 유지합니다. ‘중단된 작업 계속’이 켜져 있으면 연결된 기기에서 앱을 다시 열어도 다른 컴퓨터의 워커와 전송 대기 메시지가 유지됩니다.
- **메시지와 사진** — 모델 변경과 세션 준비를 기다리는 시간은 메시지 접수 확인 시간에서 제외합니다. 사진과 작업 보고가 많은 대화를 열 때 메모리 사용을 줄이고, 첨부 하나를 읽지 못해도 나머지 대화를 복원합니다. 공유 첨부는 마지막 대화를 삭제할 때 정리합니다. 사진만 대기 중이면 선택한 언어로 표시합니다. (#798)
- **작업 목록과 기기 연결** — 여러 워크트리의 Git 조회를 묶고 기준 브랜치가 바뀌면 결과를 갱신합니다. 로컬 통계 조회에 인증을 적용하고, 다른 버전의 기기에서 보낸 오류 응답을 저장 성공으로 표시하지 않도록 했습니다. (#799, #800)
- **저장과 정리** — 인증 정보 갱신과 설정 복구를 보강하고 작업 목록의 디스크 사용량을 줄였습니다. 정리할 때 사용 중인 브랜치와 실행 중인 다른 프로세스를 보호합니다. (#801, #802)
- **Windows 업데이트와 진단** — 계정 저장 경로와 메모리 서비스의 시작 및 종료 처리를 고쳤습니다. 업데이트 후 중복 실행을 막고 설치 실패 시 이전 앱을 보호합니다. 지연과 종료 기록을 개선하고 민감한 정보를 가립니다. Windows 빌드의 메모리 사용량과 시간을 측정하고 시간 관련 회귀 검사를 보강했습니다. (#797, #803–#805)

<!-- en -->

Codex bots can delegate work through Momo tools again, and your home conversation follows you when you switch accounts.

- **Tool permissions** — Full access runs authorized Momo tools without extra prompts. Always ask waits for your decision. After a disconnect, Momo reconnects on the next request without replaying the failed action. Workers still handle project edits. Momo checks for revoked tools before running them.
- **Home chats** — Switching accounts or models no longer splits the home conversation into a new chat or loses its earlier messages on restart. Empty chats you created stay available and closed tabs stay closed. With interrupted work set to continue, restarting the app on a connected device keeps the host worker and its queued messages running.
- **Messages and pictures** — The delivery timer starts after the model and session are ready. Chats with many pictures and reports use less memory during restore. An unreadable attachment no longer blocks the conversation. Shared files are reclaimed when their last chat is deleted. Picture-only messages in the queue use your interface language. (#798)
- **Work and connected devices** — Momo shares Git lookups across worktrees and refreshes them when the base changes. Local statistics require authentication. An error from a different app version can no longer look like a successful item change. (#799, #800)
- **Storage and cleanup** — Improved credential refresh and settings recovery, reduced disk use for work items, and protected active branches and unrelated processes during cleanup. (#801, #802)
- **Windows updates and diagnostics** — Fixed account storage paths and memory service startup and shutdown. Prevented duplicate launches after updates and protected the previous installation on failure. Improved delay and shutdown logs, masked sensitive details, added Windows build measurements and strengthened timer tests. (#797, #803–#805)

## [0.18.15] - 2026-12-18

페어링한 기기에서 보낸 메시지의 전달 확인이 늦어질 때 입력창이 막히거나 전송 표시가 멈추고 같은 메시지가 두 번 전송되던 문제를 고쳤습니다.

- **메시지 전송** — 다른 컴퓨터나 휴대폰에서 보낸 메시지는 호스트의 응답, 대기열에 새로 들어간 항목, 대화 기록에 나타난 메시지 중 하나로 전달을 확인합니다. 응답이 늦어도 ‘전달 확인 안 됨’ 배너가 다음 전송을 막지 않고 전송 중 표시가 멈춰 있지 않습니다. 전달되지 않은 초안만 입력창으로 되돌리고, 다시 보낸 메시지가 늦게 도착한 원래 메시지와 함께 두 번 실행되지 않습니다. (#796)
- **사진 첨부** — 업로드 중에 사진의 형식이 바뀌거나 앱을 다시 시작해도 어느 메시지의 사진인지 유지합니다. 사진을 넣은 대기 메시지는 실제로 전달된 뒤에만 대기열에서 빠지고, 사진이 대화에 늦게 표시되어도 해당 메시지에 붙습니다. (#796)
- **격리 계정의 대화 열기** — 격리 계정으로 실행한 대화를 열 때, 특히 페어링한 기기에서 열 때 ‘Invalid session path’ 오류가 나던 문제를 고쳤습니다. 대화는 그 대화를 가진 컴퓨터의 계정 폴더에서 찾고, 다른 기기의 요청은 저장 위치를 직접 지정할 수 없습니다. (#794)
- **설정 › 프로바이더** — omp가 일시정지한 프로바이더 목록에 서비스를 종료한 Yolo-Auto와 12월 28일 이후 Mercury API를 종료하는 Inception이 나타나면 한국어로 표시합니다. 예약된 일시정지도 해당 날짜가 되기 전에 번역이 있는지 검사합니다.
- **릴리즈 파이프라인** — Windows 릴리즈 E2E를 네 갈래로 나누고, 앱 바이너리를 기다리는 동안 Chromium 다운로드와 테스트 선택을 먼저 끝냅니다. Rust 캐시 키에는 작업 공간 루트 설정만 반영해 일부 크레이트를 고쳐도 캐시 전체가 비지 않습니다. 설치된 앱 업데이트 검증은 앱 빌드 작업의 마지막 검사가 통과하면 바로 시작합니다. 앱 동작은 바뀌지 않습니다. (#740)

<!-- en -->

When a message sent from a paired device took a while to confirm, the composer no longer locks up, the sending indicator no longer gets stuck, and the message is no longer sent twice.

- **Sending messages** — For messages sent from another computer or a phone, Momo confirms delivery from the host’s reply, a new queue entry or the message appearing in the conversation. A slow reply no longer shows a “Delivery not confirmed” banner that blocks your next message, and the sending indicator no longer stays on. Momo puts back only drafts that weren’t delivered, and a retried message no longer runs a second time alongside a late original. (#796)
- **Attached pictures** — Momo keeps track of which message a picture belongs to, even if its format changes during upload or the app restarts. A queued message with pictures leaves the queue only once it’s delivered, and pictures that appear late in the conversation attach to the right message. (#796)
- **Opening isolated-account chats** — Opening a chat that ran under an isolated account, especially from a paired device, no longer fails with “Invalid session path”. Momo looks for the chat in that account’s folder on the computer that owns it, and requests from other devices can’t choose where it’s stored. (#794)
- **Settings › Providers** — In Korean, the list of providers omp has paused now translates Yolo-Auto, which has shut down, and Inception, which ends its Mercury API after December 28. A check now makes sure a scheduled pause is translated before its date.
- **Release pipeline** — The Windows release E2E tests run in four shards, and each shard downloads Chromium and selects its tests while it waits for the app binaries. The Rust cache key reflects only the workspace root settings, so editing one crate no longer empties every cache. The installed-app update checks start as soon as the app build’s last check passes. The app itself is unchanged. (#740)

## [0.18.14] - 2026-12-18

Windows에서 워크트리가 많을 때 화면 멈춤과 메모리 급증을 줄이고, 봇이 서로 독립적인 작업을 한꺼번에 시작하는 방식을 기본으로 설정했습니다.

- **한도 순환** — 일간·주간·월간 한도 중 하나라도 85% 이상 사용하면 5시간 한도가 넉넉해도 다음 작업 전에 계정을 전환합니다. 같은 모델을 지원하고 한도에 여유가 있는 다른 계정이 있을 때 적용됩니다. 어떤 에이전트에서든 사용량과 모델 목록을 조회할 수 있고, 에이전트에 소진 순환으로 바꿔 달라고 요청할 수도 있습니다.
- **봇 채팅의 계정 전환** — 워커의 완료 보고나 예약 루틴으로 대화가 다시 시작될 때도 한도를 먼저 확인합니다. 계정이 바뀌어도 보고가 중복되거나 누락되지 않습니다. 루틴 중지 요청은 새 대화로 전달되고, 다음 예약 실행도 그 대화에서 시작됩니다.
- **봇의 병렬 실행** — 봇은 확정된 계획을 할일목록에 등록한 뒤 서로 기다릴 필요가 없는 작업을 한꺼번에 시작합니다. 워커를 더 실행할 수 있고 바로 착수할 작업이 남아 있으면 Momo가 봇에 병렬 실행을 안내합니다.
- **작업 대기열** — 워커가 대기열에 들어가도 계획의 다음 단계가 계속 진행됩니다. 재시작으로 대기 요청이 중단되거나 대기열에서 요청이 폐기되면 봇에 알립니다. 선행 작업이 취소되면 어떤 후속 작업이 대기 중인지도 알려 줍니다.
- **Windows 워크트리 성능** — 동시에 실행하는 Git 프로세스 수를 제한하고, 같은 조회 요청을 모아 처리하며, 최근에 확인한 경로를 재사용합니다. 각 폴더가 속한 프로젝트를 묶어 확인하고 진행 중인 조회를 공유합니다. 이미 확인한 워크트리는 30초에 한 번까지만 다시 확인합니다.
- **리뷰와 화면 갱신** — 같은 리뷰 목록을 여러 곳에서 요청해도 한 번만 읽고, 동일한 커밋끼리 비교하거나 바뀌지 않은 대화 기록을 다시 분석하지 않습니다. 사이드바와 작업 보드에서 불필요한 조회와 화면 갱신을 줄였습니다. 로그는 변경분을 모아 읽고 로그 패널을 연 창에만 보냅니다.
- **3D 모델 뷰어** — 대용량 3D 모델 파일을 나눠 전송해 안정적으로 불러옵니다. 모델과 부속 파일을 합쳐 데스크톱에서는 최대 256 MiB까지, 웹에서는 최대 64 MiB까지 열 수 있습니다. 페어링한 컴퓨터의 파일에도 같은 기준이 적용됩니다. Meshopt 압축 모델도 지원합니다. 다크 모드에서 모델을 열지 못했을 때 밝은 배경이 나타나던 문제를 고쳤습니다.
- **내장 스킬** — Matt 스킬 모음의 Wayfinder가 조사를 마치면 사용자와 결과를 논의합니다. 진행할 작업이 없을 때는 아직 정하지 않은 내용을 어떻게 작업으로 나눌지 묻습니다.

<!-- en -->

Momo reduces freezes and memory spikes when you have many worktrees on Windows, and bots now start independent tasks together by default.

- **Quota rotation** — Momo checks whether you’ve used 85% or more of a daily, weekly or monthly allowance, even if you have plenty left in the five-hour window. If so, it switches before the next task when another account has more room for the same model. You can ask any agent to check usage, list models or switch to drain rotation.
- **Account switching in bot chats** — Momo checks quotas when a worker’s completion report or a scheduled routine wakes an idle chat. Each report arrives once, even if the account changes. Requests to stop a routine go to the new chat, and future scheduled runs start there too.
- **Parallel bot tasks** — Bots add the confirmed plan to the task board and launch independent tasks in one batch. When there’s room for more workers and independent tasks are waiting, Momo prompts the bot to start them in parallel.
- **Task queue** — A queued worker no longer stops the rest of a plan. Momo tells the bot when a restart interrupts a queued request or the queue drops it. If a prerequisite is canceled, the bot also learns which tasks are waiting on it.
- **Windows worktree performance** — Momo limits concurrent Git processes, combines identical requests and reuses recently resolved paths. It checks which project each folder belongs to in batches, shares in-flight lookups and rechecks known worktrees at most once every 30 seconds.
- **Reviews and screen updates** — Momo combines simultaneous requests for the same review list, skips comparisons between identical commits and reuses results from unchanged chat histories. The sidebar and task board make fewer requests and redraw less often. Momo batches log updates and sends them only to windows with the Logs panel open.
- **3D model viewer** — Momo transfers large 3D model files in chunks for more reliable loading. The combined size limit for a model and its supporting files is 256 MiB on desktop and 64 MiB on the web. The same limits apply to files on paired computers. The viewer also supports Meshopt compression. In dark mode, the background stays dark if a model fails to load.
- **Built-in skills** — Wayfinder in the Matt skill pack now includes a step to discuss research findings with you. When no tasks are ready, it asks how to turn any remaining open questions into tasks.

## [0.18.13] - 2026-12-17

Ponytail 플러그인을 직접 설치해도 Momo에 내장된 Ponytail 스킬 6개를 그대로 찾아 쓸 수 있습니다.

- **내장 Ponytail 스킬** — 공식 Ponytail 플러그인을 사용자 계정, 프로젝트 또는 격리 계정에 설치했거나 꺼 두었어도 Momo의 스킬 허브와 검색, 통합 계획 실행(PTC), 스킬 자동 선택에서 내장 Ponytail 스킬 6개가 빠지지 않습니다. 이름이 같은 사용자, 프로젝트 또는 봇 스킬이 있으면 그 스킬을 먼저 씁니다. 대화 세션이 불러오는 스킬과 명령은 지금처럼 직접 설치한 플러그인이 우선합니다. (#777)
- **설정 › 스킬** — Ponytail 플러그인을 설치해도 같은 스킬이 두 번 표시되지 않도록 플러그인 사본만 숨깁니다. 이름이 같은 사용자 스킬은 목록에 그대로 남습니다.

<!-- en -->

Momo’s six built-in Ponytail skills stay available even if you install the Ponytail plugin yourself.

- **Built-in Ponytail skills** — Momo’s Skills Hub, search, multi-step plans (PTC) and automatic skill selection keep all six built-in Ponytail skills, even if you installed the official Ponytail plugin for your user account, a project or an isolated account, or turned it off. A user, project or bot skill with the same name still comes first. Within a chat session, a plugin you installed yourself still supplies the skills and commands, as before. (#777)
- **Settings › Skills** — When the Ponytail plugin is installed, Momo hides only the plugin’s copies so each skill appears once. Your own skills with the same names stay in the list.

## [0.18.12] - 2026-12-17

어떤 에이전트를 선택해도 Momo에 기본으로 포함된 스킬 215개를 같은 목록에서 찾아 읽을 수 있습니다.

- **내장 스킬** — Momo의 스킬 허브와 검색, 통합 계획 실행(PTC)에서 모두 같은 7개 스킬 팩(ponytail, pstack, matt, interfaces, ecc, formal, skills)을 사용합니다. 팩 이름으로도 스킬을 찾을 수 있습니다. (#773)
- **설정과 자동 업데이트** — 어느 에이전트 탭에서 설정을 열어도 스킬 탭이 표시됩니다. 자동 업데이트된 팩이 있으면 그 버전을 먼저 불러오고, ‘내장’ 필터에 같은 스킬이 중복되거나 빠지던 문제를 고쳤습니다.
- **스킬 자동 선택** — 일반 단어나 파일명, 경로가 스킬 이름과 겹쳐도 해당 스킬을 자동으로 선택하지 않습니다. Ponytail 모드 제어 명령은 그대로 전달합니다. 사용자 계정, 프로젝트 또는 격리 계정에 설치한 공식 Ponytail 플러그인이 내장 팩보다 우선합니다.

<!-- en -->

Whichever agent you choose, you can now find and read the same 215 skills included with Momo.

- **Built-in skills** — Momo’s Skills Hub, search and multi-step plans (PTC) all use the same seven skill packs (ponytail, pstack, matt, interfaces, ecc, formal, skills). You can also find skills by pack name. (#773)
- **Settings and automatic updates** — The Skills tab now appears in Settings for every agent. Momo loads automatically updated packs first. The “Built-in” filter no longer misses skills or lists them twice.
- **Automatic skill selection** — Momo no longer selects a skill just because its name appears in ordinary text, a file name or a path. Ponytail mode commands pass through unchanged. The official Ponytail plugin takes precedence over the built-in pack if you installed it for your user account, a project or an isolated account.

## [0.18.11] - 2026-12-17

Windows와 macOS에서 여러 작업이 동시에 돌아갈 때 입력 지연과 화면 멈춤을 줄이고, 봇의 교차 리뷰 진행 상황을 할일목록에서 바로 볼 수 있게 했습니다.

- **창 반응 속도** — 긴 답변이 들어오는 동안에도 입력과 클릭에 더 빨리 반응합니다. 바뀐 탭과 초안만 갱신하고, 여러 작업의 상태를 모아서 저장합니다. 답변에 코드가 있으면 각 코드 블록이 완성될 때 구문을 강조합니다.
- **Windows 자원 관리** — CPU와 메모리가 부족해지는 시점을 더 일찍 감지합니다. 백그라운드 작업의 우선순위를 낮춰 부하가 클 때도 창과 터미널이 입력에 빠르게 반응하도록 했습니다.
- **macOS 대화상자와 Dock** — 파일 선택 창이나 알림창을 띄울 때 다른 창의 조작이 막히지 않습니다. 작업이 끝난 뒤에도 Dock의 진행 표시가 메모리에 남던 문제를 고쳤습니다. (#756)
- **유휴 상태와 숨긴 창** — 기기 연결과 사용량을 불필요하게 다시 확인하거나 별도 프로그램을 실행하는 횟수를 줄였습니다. 봇 얼굴은 움직일 때만 다시 그립니다. 창을 숨기거나 최소화하면 작업은 계속하면서 그 창으로 보내는 실시간 출력만 멈춥니다. 창을 다시 열면 최신 내용이 표시됩니다. (#757, #758)
- **대량 출력과 저장** — 명령이 끝날 때 마지막 출력까지 읽고, 복구하거나 종료하기 전에 대화와 사용량 기록의 저장을 마칩니다. 빌드로 파일이 한꺼번에 바뀌어도 같은 저장소의 Git 상태를 중복 조회하는 일이 줄었습니다.
- **봇 할일목록** — 교차 리뷰가 시작되면 해당 작업 행에 ‘리뷰 중’ 배지와 함께 리뷰어의 현재 활동, 모델, 경과 시간과 토큰 사용량이 표시됩니다. 그 자리에서 리뷰를 열거나 중지할 수 있고, 리뷰가 끝나면 ‘검토·병합 대기’로 돌아갑니다. (#762)
- **사이드바** — 할 일이 없는 봇은 한 줄로 표시합니다. 작업이 있으면 봇 이름 아래에 상태별 건수를 표시하고, 할일목록에 없는 채팅에서 작업 중일 때도 알려 줍니다.
- **입력창** — 방패 아이콘 하나로 실행 설정을 엽니다. 승인 방식, 위임, 속도 등 직접 조절할 항목을 모았습니다. 목표와 오토파일럿은 명령 팔레트나 앱 메뉴에서 열 수 있습니다. (#760)
- **스킬과 도구 검색** — 요청에 적은 스킬 이름, 작업 경로와 구체적인 검색어를 우선해 이 세션에서 쓸 수 있는 스킬과 도구를 찾습니다. 외부 MCP 도구 목록을 잠시 재사용하고, 같은 대화에서는 불러온 도구를 다음 요청에도 쓸 수 있습니다. 서버 연결이나 로그인이 필요하면 해결 방법을 안내합니다.
- **통합 계획 실행(PTC)** — 한 계획에서 이전 대화를 찾아보고 스킬을 확인하거나 읽기 전용 MCP 도구를 호출할 수 있습니다. 외부 서버에서 받은 결과는 그대로 확인하거나 같은 서버에 다시 조회할 때만 쓸 수 있어, 다른 서버로 넘어가거나 쓰기 작업에 쓰이지 않습니다.
- **워커와 스킬 개선** — 이 컴퓨터에서 새 워커를 열 때 필요한 스킬과 이미 허용된 MCP 서버를 지정할 수 있습니다. Momo는 검증 결과와 병합 기록을 바탕으로 실제로 열어 보거나 워커에 지정한 스킬의 성과를 자동으로 집계합니다. 검증을 통과한 해결책은 스킬 개선안에 반영하고, 수정 후 실패가 반복되면 권한에 따라 이전 버전으로 되돌리거나 복원을 제안합니다. (#766)
- **긴 대화 이어받기** — Antigravity에서 이미지 한도에 닿거나 계정을 바꿔 새 대화로 이어갈 때, 기존 지침과 지금 보낸 질문 전체를 먼저 담고 남은 공간에 최근 대화 내용을 채웁니다.
- **기본 스킬** — Matt 스킬 모음의 프로젝트 설정 안내에서 심볼릭 링크가 가리키는 원본을 직접 수정하라는 지침을 제거했습니다.

<!-- en -->

Momo stays more responsive when several tasks run at once on Windows and macOS, and you can follow a bot’s cross-review directly on its task board.

- **Window responsiveness** — Typing and clicks respond faster as long replies stream in. Momo updates only the tabs and drafts that change, saves task updates in batches and highlights code once each block is complete.
- **Windows resource use** — Momo detects CPU and memory pressure earlier and lowers the priority of background work to keep windows and terminals responsive under load.
- **macOS dialogs and Dock** — You can keep using other windows while a file picker or alert is open. Fixed a memory leak in the Dock progress indicator when work finished. (#756)
- **Idle and hidden windows** — Momo makes fewer redundant connection and usage checks, starts fewer helper processes and redraws bot faces only when they move. Hiding or minimizing a window pauses live output to that window while work continues. The window catches up when you bring it back. (#757, #758)
- **Large outputs and saved history** — Momo reads the last lines of output as a command exits and finishes saving conversation and usage records before recovery or shutdown. Builds that change many files at once trigger fewer duplicate Git status checks for the same repository.
- **Bot task board** — A cross-review now appears in the task’s own row with a “Reviewing” badge, the reviewer’s current activity, model, elapsed time and token usage. You can open or stop the review there. When it ends, the row returns to “Ready to review and merge”. (#762)
- **Sidebar** — Idle bots take up one line. Bots with open tasks show counts by status below their names. You can also see when a bot is working in a chat without a task on the board.
- **Composer** — A single shield icon opens Run settings, with controls for tool approval, delegation, speed and other session choices. Open Goal and Autopilot from the command palette or app menu. (#760)
- **Skill and tool search** — Momo gives priority to skill names, paths and specific terms in your request when finding skills and tools available in the session. It briefly caches external MCP tool lists and keeps loaded tools available across turns in the same chat. If a server needs a connection or sign-in, Momo explains what to do.
- **Multi-step plans (PTC)** — A single plan can recall earlier conversations, look up skills and call read-only MCP tools. Results from an external server can be displayed or used for another read on that same server. They cannot feed a write or go to another server.
- **Workers and skill improvements** — You can assign skills and previously approved MCP servers to new workers on this computer. Momo uses check results and merge records to track outcomes automatically for skills that were opened or assigned to a worker. It uses verified fixes to suggest skill improvements. If a revision repeatedly fails, Momo can restore the earlier version or suggest a rollback, depending on permissions. (#766)
- **Long conversations** — When Antigravity continues in a new chat after reaching the image limit or switching accounts, it keeps standing instructions and your entire current question, then fits recent history into the remaining space.
- **Built-in skills** — The Matt skill pack’s project setup guide no longer tells agents to edit the target of a symbolic link directly.

## [0.18.10] - 2026-12-16

봇이 워커의 완료 보고를 놓치거나 입력창의 후속 제안이 잘리던 문제를 고치고, 데스크톱에서 탭이 저절로 움직이거나 열리지 않도록 했습니다.

- **봇 홈 채팅** — 이미지 한도 때문에 새 대화로 넘어간 뒤에도 기존 워커의 완료 보고와 자동 메일이 현재 홈 채팅으로 전달됩니다. 앱이나 서버를 재시작해도 전달이 끊기지 않고, 내 워커 목록에 모든 창에서 복원된 워커가 표시됩니다. 이미 열린 워커를 다시 열려고 하면 어느 탭에 열려 있는지 알려 줍니다. (#741)
- **후속 제안** — 입력창의 제안이 버전 번호나 파일명 중간의 마침표 또는 소수점에서 잘리지 않습니다. ‘v0.18.10’에서 ‘v0.’만 남는 등 이미 잘린 제안도 걸러냅니다. (#742)
- **데스크톱 탭 바** — 드래그로 정한 탭 순서를 저장해 다시 시작할 때 복원합니다. 새 탭은 항상 맨 오른쪽에 열리고, 메시지를 입력하거나 보내고 답변을 받아도 기존 탭은 제자리에 있습니다. 백그라운드에서 워커가 실행되거나 메일이 와도 직접 열지 않은 탭이 나타나거나 닫은 탭이 다시 열리지 않습니다. (#743)

<!-- en -->

Bots now receive worker completion reports reliably, follow-up suggestions stay intact, and desktop tabs no longer move or open on their own.

- **Bot home chat** — When a bot reaches the image limit and continues in a new conversation, completion reports and automatic mail from existing workers reach the current home chat. Delivery continues after an app or server restart, and your worker list includes workers restored in any window. If you try to reopen a worker, Momo tells you which tab already has it open. (#741)
- **Follow-up suggestions** — Suggestions in the composer no longer break at periods in version numbers, file names or decimal numbers. Momo also filters out incomplete suggestions such as “v0.” from “v0.18.10”. (#742)
- **Desktop tab bar** — Momo saves the order you set by dragging tabs and restores it on restart. New tabs always open at the far right. Existing tabs stay in place as you type, send messages and receive replies. Background workers and incoming mail no longer add tabs you didn’t open or bring back tabs you closed. (#743)

## [0.18.9] - 2026-12-16

채팅에서 더 많은 첨부파일을 미리 볼 수 있고, Antigravity에서 큰 이미지를 보낼 때 한도에 걸리는 일이 줄었습니다.

- **문서 미리보기** — 채팅 카드에 HWPX, DOCX, XLSX, OpenDocument(ODT·ODS·ODP), Keynote, Pages, Numbers 파일의 썸네일이나 본문, 표 일부를 보여 줍니다. 대용량 PPTX도 미리 볼 수 있고, 표지에 글이 없으면 표지 그림이나 두 번째 슬라이드의 글을 보여 줍니다. ZIP 카드에는 파일 수와 이름이 표시됩니다.
- **시스템 썸네일** — 파일에 미리보기 이미지가 없으면 파일이 있는 컴퓨터의 macOS Quick Look이나 Windows 셸에서 썸네일을 받아옵니다. 이 컴퓨터와 페어링된 컴퓨터 모두에서 운영체제가 지원하는 HEIC 사진과 구형 PPT·DOC·XLS·HWP 문서도 미리 볼 수 있습니다.
- **미디어 카드** — 동영상 카드에는 재생 아이콘과 함께 이 컴퓨터에 있는 영상의 한 장면을 보여 줍니다. 오디오는 파형 아이콘, 3D 모델은 파일 형식으로 구분합니다. 마크다운은 앞부분을 읽고 SVG 이미지는 확대해 볼 수 있습니다.
- **파일 뷰어** — HWPX 문서의 글과 표를 읽고 그림을 확대하거나 3D 모델을 돌려 볼 수 있습니다. ZIP·JAR·WAR 파일은 압축을 풀지 않고도 파일 경로와 압축 전후 크기를 확인할 수 있습니다. PPTX는 16:9 화면에 표와 이미지를 표시하며, 이미지를 확대하고 발표자 노트를 펼쳐 볼 수 있습니다. 슬라이드가 5장 이상이면 목록에서 원하는 장으로 바로 이동할 수 있습니다. (#731–#734)
- **Antigravity 이미지** — 메시지와 함께 보내는 봇 메일을 통틀어 같은 이미지는 한 번만 보냅니다. 1 MiB 이상인 정지 이미지는 긴 변이 최대 2048픽셀이 되도록 압축을 시도하고, 용량이 줄어들 때만 전송용 사본을 씁니다. 재시작 후에도 실제로 보낸 용량을 기준으로 한도를 계산합니다. 이미지 한도에 맞춰 새 대화로 이어갈 때는 알림을 띄우지 않고, 전송이나 복구에 실패하면 한국어 또는 영어로 대처 방법을 안내합니다. (#730)
- **이미지 저장과 복사** — 원격 탭이나 페어링된 웹 화면에서 확대해 본 이미지를 저장하거나 복사할 때 ‘Failed to fetch’ 오류가 나던 문제를 고쳤습니다. (#735)
- **후속 제안** — 봇이 내부 메일이나 루틴 등의 작업을 답변 없이 마치면 입력창에 이전 답변의 후속 제안이 다시 뜨지 않습니다. (#736)
- **봇 할일목록** — ‘검토·병합 대기’를 별도 병합 아이콘과 배지로 표시해 진행 중이거나 완료된 작업과 구분합니다. 화면에 보이는 상태 아이콘에 애니메이션을 추가하고 모든 테마에서 색상 대비와 좁은 화면의 정렬을 개선했습니다. (#737)
- **Windows 테스트** — Git이 빌드 폴더를 무시하는지 확인한 뒤에 상태 조회 결과의 재사용을 검사하도록 바꿔, 파일 변경 알림이 늦게 도착할 때 테스트가 간헐적으로 실패하던 문제를 고쳤습니다. (#728)

<!-- en -->

You can preview more attachments in chat, and large images are less likely to hit Antigravity’s limit.

- **Document previews** — Chat cards show thumbnails, text excerpts or table rows for HWPX, DOCX, XLSX, OpenDocument (ODT, ODS, ODP), Keynote, Pages and Numbers files. Large PPTX files also get previews. If the cover has no text, the card can show a cover image or text from the second slide. ZIP cards show file names and a file count.
- **System thumbnails** — If a file has no preview image, Momo uses macOS Quick Look or the Windows shell on the computer that holds the file. You can preview HEIC photos and older PPT, DOC, XLS and HWP documents on this computer or a paired computer when its operating system supports them.
- **Media cards** — Videos show a play icon, audio files show a waveform icon and 3D models show their file format. Videos on this computer also show a preview frame. You can read the opening lines of Markdown files and zoom in on SVG images.
- **File viewer** — Read text and tables in HWPX documents, zoom in on pictures and rotate 3D models. Inspect file paths and compare original and compressed sizes without unpacking ZIP, JAR or WAR files. PPTX slides now show tables and images in a 16:9 frame. You can enlarge images, expand speaker notes and jump to a slide from a list in presentations with five or more slides. (#731–#734)
- **Antigravity images** — Momo sends each image only once across a message and its accompanying bot mail. For still images of at least 1 MiB, Momo tries compressing a copy to at most 2048 pixels on the longer side and sends it only if it’s smaller. Even after a restart, only the bytes sent count toward the limit. When the image limit calls for a new conversation, Momo continues the chat silently. If sending images or resuming the chat fails, Momo explains what to try in Korean or English. (#730)
- **Saving and copying images** — Fixed a “Failed to fetch” error when saving or copying an image from the expanded viewer in a remote tab or on a paired web page. (#735)
- **Follow-up suggestions** — The composer no longer brings back suggestions from an earlier reply when a bot stays silent or finishes processing internal mail or a routine without posting a reply. (#736)
- **Bot task board** — A separate merge icon and badge distinguish “Ready to review and merge” from work in progress and completed tasks. Status icons animate while visible, with improved contrast across themes and better alignment on narrow screens. (#737)
- **Windows tests** — The test for Git status reuse now waits for Git to confirm that it ignores the build folder. This fixes intermittent failures when file change notifications arrive late. (#728)

## [0.18.8] - 2026-12-16

Windows에서 빌드 로그가 쌓일 때 화면 멈춤과 입력 지연을 줄이고, 하단 상태 표시줄에 절전 방지 버튼을 추가했습니다.

- **실시간 출력** — 긴 명령 출력은 달라진 부분만 전송하고 분석해 다시 그립니다. 새 줄이 들어올 때마다 화면 배치를 강제로 다시 계산하던 동작을 없애고, 위로 스크롤해 읽는 동안에는 그 위치를 유지합니다. 여러 서브에이전트의 진행 상황도 모아서 화면에 반영합니다.
- **여러 탭과 세션** — 같은 컴퓨터에서 여러 탭이 동시에 포트를 조회하면 프로세스와 포트를 한 번만 확인합니다. 3초마다 Git 상태를 확인할 때는 파일이 바뀔 때까지 이전 결과를 재사용하고, 겹치는 요청은 한 번에 처리합니다. 세션 목록을 갱신할 때는 변경된 대화의 기본 정보만 다시 읽고, 그대로인 목록은 다시 저장하지 않습니다.
- **페어링과 자동화** — 같은 탭을 여러 기기에서 볼 때 전송할 내용을 한 번만 준비합니다. 느린 연결에서는 전송 대기 용량을 제한하고, 중간에 빠진 내용이 있으면 최신 상태로 다시 맞춥니다. 파일 변경 자동화는 직접 감시 대상으로 지정한 경우를 제외하고 빌드 결과물을 미리 걸러냅니다. 변경이 대기열 한도를 넘으면 감시 폴더를 다시 확인합니다.
- **화면 반응 속도** — 화면이 계속 끊기면 작업 중 표시의 애니메이션을 초당 10프레임으로 낮췄다가 부하가 줄면 원래 속도로 돌립니다. Windows 성능 검사에서 프레임 지연과 프로세스별 자원 사용량을 다시 측정할 수 있습니다. (#713–#720, #722–#724)
- **절전 방지** — 작업 중 자동 절전 방지와 수동 고정이 다시 동작합니다. 전원에 연결한 노트북은 절전 방지가 켜진 동안 덮개를 닫아도 작업을 이어갑니다. 하단 상태 표시줄의 아이콘을 누를 때마다 ‘작업 중 자동 → 항상 깨어있기 → 끄기’ 순으로 바뀝니다. 아이콘에 현재 상태가 표시되고, 일반 설정과 상태 표시줄 어디서 바꿔도 양쪽에 즉시 반영됩니다. (#710, #711)
- **봇 채팅** — 이 컴퓨터와 페어링된 컴퓨터 모두에서 사이드바의 봇 채팅을 우클릭하거나 더보기 메뉴를 열어 관리할 수 있습니다. 탭이나 세션 목록에서 삭제한 채팅은 양쪽 목록에서 즉시 사라지고 Momo를 다시 열어도 나타나지 않습니다. (#712)
- **봇 메일** — 한 번에 전달하는 메일 묶음에는 이미지를 최대 6장, 합계 8 MiB까지 본문에 넣고 나머지는 파일 경로로 남깁니다. Antigravity에서는 이미지 한도에 닿기 전에 새 대화로 이어가며, 긴 내용을 줄일 때 중요한 보고와 리뷰 판정을 먼저 남깁니다. (#721)
- **기본 스킬** — ECC와 Matt 스킬 모음을 갱신했습니다. ECC에는 Git, Kubernetes, React, TypeScript와 보안 관련 지침이 보강됐습니다.
- **릴리즈 검증** — 새 빌드의 다운로드나 macOS 업데이트용 디스크 이미지 열기가 일시적으로 실패하면 잠시 후 다시 시도합니다. 끝내 이미지를 열지 못하면 시도별 오류 원인을 기록합니다. (#709)

<!-- en -->

Momo stays more responsive on Windows as build logs stream in, and you can now control Keep awake from the status bar.

- **Live output** — Momo sends, parses and redraws only the parts of a long command log that change. New lines no longer force the window to recalculate its layout, and scrolling up keeps your place as output arrives. Progress updates from multiple subagents now appear in batches.
- **Tabs and sessions** — Tabs checking ports at the same time share one scan of the computer’s processes and ports. Momo still checks Git status every three seconds, but now shares simultaneous requests and reuses results until files change. Refreshing the session list rereads only the headers of changed conversations and skips saving an unchanged list.
- **Paired devices and automation** — Momo prepares each update once for everyone viewing the same tab. It limits the bytes waiting to go over a slow connection and resyncs from the latest state after a gap. File automations skip build output folders unless you watch one directly. If too many changes arrive at once, Momo rescans the watched folder.
- **Animation and diagnostics** — When the window keeps dropping frames, activity animations slow to 10 frames per second and return to normal as the load eases. Windows performance checks can again measure frame delays and resource use by process. (#713–#720, #722–#724)
- **Keep awake** — Automatic and manual sleep prevention work again. When Keep awake is active, a plugged-in laptop keeps working with the lid closed. Click the status bar icon to cycle through Auto while working, Always on and Off. The icon shows the current state, and changes in the status bar or General settings appear in both places immediately. (#710, #711)
- **Bot chats** — Right-click a bot chat or open its More menu in the sidebar on this computer or a paired computer. Deleting a chat from a tab or the session list removes it from both lists immediately, and it stays deleted when you reopen Momo. (#712)
- **Bot mail** — Each batch includes up to six inline images totaling at most 8 MiB. Additional images remain available by file path. Antigravity moves to a fresh conversation before reaching its image limit. When space is tight, important reports and review decisions take priority over routine progress updates. (#721)
- **Built-in skills** — Refreshed the ECC and Matt skill packs, including updated ECC guidance on Git, Kubernetes, React, TypeScript and security.
- **Release checks** — Momo retries downloads when a newly uploaded build is not yet available and retries mounting the macOS update disk image after a temporary failure. If mounting still fails, the log includes the reason for each attempt. (#709)

## [0.18.7] - 2026-12-16

macOS 릴리즈 검증에서 가장 늦게 끝나던 테스트를 따로 나눠 릴리즈 파이프라인을 단축했으며, 앱 동작은 바뀌지 않습니다.

- **릴리즈 파이프라인** — macOS 네이티브 단위 테스트를 세 갈래로 나눠, 가장 큰 테스트 묶음이 다른 여덟 크레이트의 테스트 옆에서 마지막에 링크되며 배포를 붙잡던 대기를 없앴습니다. v0.18.6에서는 이 갈래가 9분 8초 걸려 배포를 67초 늦췄습니다. 모든 대상을 빌드하는 macOS clippy 검사는 Tauri 빌드가 넘겨준 러너에서 별도 작업으로 돌고, 설치된 앱 업데이트 검증은 macOS 바이너리를 빌드한 러너에서 시작합니다. 동시에 시작하는 macOS 작업은 여전히 여덟 개 이하이며, 빠진 검사는 없습니다. (#706)
- **회귀 가드** — 릴리즈 워크플로 테스트가 macOS 네이티브 검사 네 갈래와 새 clippy 작업, 그 작업에 대한 배포 조건을 고정하고, 각 단위 테스트 갈래가 건너뛰는 빌드를 실제 크레이트 의존 관계로 확인합니다. 나중에 시작하는 macOS 작업이 모두 자신이 기다리는 macOS 작업이 돌려준 러너에서 시작하는지도 검사합니다. 단위 테스트 로그에는 러너의 CPU 수와 메모리, macOS에서는 스왑 대신 메모리 압축 사용량을 남깁니다. 호스트 macOS 러너에는 스왑이 없어 이전 수치는 늘 0이었습니다. (#706)

<!-- en -->

The macOS release checks now run their slowest test build on its own, shortening the release pipeline; the app itself is unchanged.

- **Release pipeline** — macOS native unit tests now run in three legs, so the largest test unit no longer links last beside eight other crates' tests and holds up publishing. In v0.18.6 that leg took 9 min 8 s and delayed publishing by 67 s. The macOS clippy check of all targets runs as its own job on a runner the Tauri build hands back, and the installed-update check starts on the runner that built the macOS binaries. No more than eight macOS jobs start at once, and no check was dropped. (#706)
- **Regression guards** — Release workflow tests now pin the four macOS native check legs, the new clippy job and how publishing depends on it, and check the builds each unit test leg skips against the workspace's real crate graph. Another test checks that every later macOS job starts on a runner handed back by a macOS job it waits for. Unit test logs now record each runner's CPU count and memory, and on macOS the memory compressor's use instead of swap: hosted macOS runners have no swap, so the old reading was always 0. (#706)

## [0.18.6] - 2026-12-16

이미지가 많이 쌓인 Antigravity 대화가 24 MiB 미디어 한도에 걸려도 새 대화로 옮겨 계속 이어갑니다.

- **Antigravity 이미지 한도** — Antigravity가 요청 미디어 24 MiB 한도를 넘었다며 턴을 거절하면, 이전 메시지를 텍스트로 넘겨받은 새 대화에서 그 턴을 한 번 더 이어갑니다. 넘겨준 이전 내용은 대화창에 보이지 않고 보낸 메시지는 입력한 그대로 남으며, 새 대화에서도 거절되면 오류 하나로 턴을 마칩니다. 보내기 전에도 이미지 크기를 확인해, 메시지 하나의 이미지가 24 MiB를 넘으면 보내지 않고 대화에 보낸 이미지가 16 MiB를 넘게 되면 먼저 새 대화로 옮깁니다. 새 대화의 설정이나 첫 메시지가 실패해도 이전 내용을 잃지 않으며, 옮기는 중에 추가 지시를 보내도 봇 홈, 작업 항목, 탭 세션이 새 대화를 따라갑니다. (#693)
- **코드 정리** — 쓰이지 않는 IPC 페이로드 타입과 브리지 코드를 제거했습니다. Rust 크레이트 네 곳의 ECMAScript 공백 판정과 JSON 서로게이트 처리, 화면의 브라우저 저장소 접근과 최근 기록 한도를 각각 하나로 합쳤습니다. Direct API는 세 가지 요청 형식의 사용자 메시지 첨부를 하나의 빌더로 만들며, 요청 본문은 이전과 바이트 단위로 같습니다. (#694, #695, #696, #703)
- **테스트 정리** — 화면 테스트의 DOM 준비, E2E의 루프백 포트 탐색, omp 턴 복원 테스트와 원격 재개 E2E 시나리오의 준비 코드, 코어 설치 테스트의 옵션, 에이전트 제어 서비스 테스트의 테스트 호스트와 포트 기록, Rust 백엔드 테스트의 턴·세션·서버 풀 대기를 공용 도우미로 통합했습니다. 이번 정리로 기존 기능을 유지하면서 코드 2,744줄(제품 코드 314줄, 테스트 2,430줄)을 순감축했습니다. (#697, #698, #699, #700, #701, #702, #703)

<!-- en -->

Antigravity chats that have collected many images now move to a new conversation and keep going instead of stopping at the 24 MiB media limit.

- **Antigravity image limit** — When Antigravity refuses a turn because the request's media exceeds 24 MiB, Momo continues that turn once in a new conversation that receives the earlier messages as text. The carried-over history stays out of the chat, your message is saved as you typed it, and if the new conversation refuses too, the turn ends with a single error. Momo also checks image sizes before sending: a message whose own images exceed 24 MiB is not sent, and one that would take the conversation's images past 16 MiB moves to a new conversation first. A failed setup or first message in the new conversation no longer loses the earlier context, and steering during the move keeps the bot's home, work items and tab session with the new conversation. (#693)
- **Code cleanup** — We removed unused IPC payload types and bridge code, and consolidated ECMAScript whitespace and JSON surrogate handling across four Rust crates as well as browser storage access and recent history limits in the UI. Direct API now builds user message attachments for its three request formats with one builder, and request bodies are byte-for-byte unchanged. (#694, #695, #696, #703)
- **Test cleanup** — Shared helpers now cover DOM setup in UI tests, the E2E loopback port probe, setup for omp turn restore tests and remote resume E2E scenarios, options in the core's setup tests, the test host and port recording in agent control service tests, and turn, session and server pool waits in Rust backend tests. The cleanup reduced the codebase by a net 2,744 lines (314 in product code, 2,430 in tests) without changing app behavior. (#697, #698, #699, #700, #701, #702, #703)

## [0.18.5] - 2026-12-15

macOS 배포 대기 시간을 줄이고, 빌드를 다시 실행할 때 이전 검증 결과로 배포되지 않도록 했습니다.

- **릴리즈 파이프라인 및 검증** — macOS 앱을 패키징하는 동안 스모크 테스트 환경을 준비합니다. 릴리즈를 다시 실행하면 각 병렬 검증 작업이 해당 앱의 최신 빌드가 끝난 뒤에 통과했는지 확인합니다. (#668)
- **네이티브 Rust 코어와 백엔드** — OMP, Claude Code, Codex, Antigravity, Direct API를 지원하는 코어에서 세션 조회, CLI 대화 기록, 공유 서버 시작과 종료에 쓰이는 중복 코드를 통합했습니다. 원격 이미지 참조와 Base64 디코딩, 터미널 로그인 결과 처리도 통합했습니다. 이전 호스트의 미사용 도구 래퍼를 제거하고 형식 모델의 참조 태그를 현재 코드에 맞췄습니다. (#669, #671, #672, #673, #678, #684, #685)
- **UI와 코드 정리** — 메시지 표시 조건과 사용량 추출, 사이드바 메뉴와 세션별 리뷰 조회, 명령 팔레트 등록 코드를 통합했습니다. 미사용 내보내기와 중복 테스트 준비 코드도 정리했습니다. 릴리즈 파이프라인 변경을 제외하면 이번 정리로 기존 기능을 유지하면서 코드 2,522줄을 순감축했습니다. (#674, #675, #676, #679, #680, #686, #687, #688, #689, #690, #691)

<!-- en -->

macOS releases take less time to prepare, and a rebuilt app can no longer ship with test results from an earlier build.

- **Release pipeline and verification** — Momo prepares the macOS smoke test environment while packaging the app. On a rerun, the release workflow checks that each parallel verification job passed after its latest build finished. (#668)
- **Native Rust core and backends** — The core that supports OMP, Claude Code, Codex, Antigravity and Direct API now shares code for session lookup, CLI transcripts and shared server startup and shutdown. We also consolidated remote image references, Base64 decoding and CLI sign-in results, removed unused tool wrappers from the former host and updated the formal model’s reference tags to match the code. (#669, #671, #672, #673, #678, #684, #685)
- **UI and code cleanup** — We consolidated message visibility checks, usage extraction, sidebar menus, session review lookups and command palette registration. We also removed unused exports and duplicate test setup. Excluding release pipeline changes, the cleanup reduced the codebase by a net 2,522 lines without changing app behavior. (#674, #675, #676, #679, #680, #686, #687, #688, #689, #690, #691)

## [0.18.4] - 2026-12-15

봇이 여러 도구를 한 번에 실행할 수 있고, 대화를 다시 불러올 때 첨부 이미지가 사라지거나 메시지가 중복되던 문제를 고쳤습니다.

- **도구 실행** — OMP, Claude Code, Codex, Antigravity, Direct API에서 `momo_ptc`로 여러 단계를 하나의 계획으로 묶으면 Momo가 권한을 확인하고 직접 실행합니다. 봇 코디네이터와 오케스트레이션 스킬에 세션과 작업 상태를 동시에 조회하고, 결과에 따라 워커를 여는 방법을 추가했습니다. (#662, #663)
- **Antigravity 사용량** — 하단 상태바에 Gemini 풀 사용량을 우선 표시합니다. 사용량 팝오버와 Insights에서는 계속 Gemini와 Claude/GPT 두 풀을 모두 확인할 수 있습니다. (#664)
- **이미지 첨부** — 페어링한 기기에서 대화를 다시 열 때 보낸 메시지 상단에 이미지가 표시되지 않던 문제를 고쳤습니다. 이미지를 다시 받지 못하면 원본과 일치하는 사본만 복원합니다. 답변 아래에 같은 메시지가 한 번 더 나타나던 문제도 고쳤습니다. (#665)

<!-- en -->

Bots can now run several tools in one request, and reloading a conversation no longer hides attached images or duplicates messages.

- **Tool execution** — With `momo_ptc`, bots can group several steps into one plan across OMP, Claude Code, Codex, Antigravity and Direct API. Momo checks permissions and runs the plan directly. The bot coordinator and orchestration guides now show how to check sessions and task status in parallel and start a worker based on the results. (#662, #663)
- **Antigravity usage** — The bottom status bar now prioritizes usage from the Gemini pool. The usage popover and Insights still show both the Gemini and Claude/GPT pools. (#664)
- **Image attachments** — Fixed missing images at the top of sent messages when reopening a conversation on a paired device. If an image can’t be fetched again, Momo restores a copy only if it matches the original. Fixed the same message appearing again below the reply. (#665)

## [0.18.3] - 2026-12-15

봇 채팅에서 끊긴 MCP 도구 연결을 복구하고, 워커가 한 공급자의 사용 한도를 모두 쓰면 같은 역할에 지정된 다른 공급자로 작업을 이어갑니다.

- **봇 채팅** — 계정 전환이 실패해도 기존 대화의 MCP 도구를 계속 쓸 수 있습니다. 연결 자격이 만료되면 다음 턴에 같은 대화를 다시 연결합니다. 긴급할 때 봇은 `momo_bot`의 `restart_self` 동작이나 터미널의 `momo bot restart-self`로 자기 채팅만 재시작할 수 있습니다. (#659)
- **워커 배정** — 모델을 지원하는 활성 계정 전체의 잔여 한도와 부하를 보고 워커를 배정합니다. 작업 시작 전이나 실행 중에 한도에 도달하면 같은 모델의 다른 계정을 먼저 시도하고, 모두 소진되면 역할 목록에서 다른 공급자의 모델을 골라 대화 이력을 넘깁니다. (#660)
- **CLI** — 재시도가 예약된 탭이 있을 때 `momo bot work list`와 MCP 도구가 데스크톱 상태를 읽지 못하던 문제를 고쳤습니다. (#661)
- **미리보기** — macOS에서 임시 프로필로 연 미리보기도 키체인을 조회하지 않습니다. 종료할 때 키체인 응답을 기다리다 Chromium이 강제 종료되던 문제를 고쳤습니다. Windows에서 첫 페이지를 여는 동작도 안정화했습니다. (#655)
- **디스크 공간 부족** — 공간이 확보된 뒤 다시 저장에 성공하면 공간 부족 대기 상태를 저장 잠금 안에서 바로 해제합니다. 저장이 끝났는데도 알림 상태가 잠시 공간 부족으로 남던 문제를 고쳤습니다. (#655)
- **릴리즈** — Windows 단위 테스트를 크레이트별 세 그룹으로 나누고 `momo_core`를 통합 테스트와 같은 작업에서 빌드해 중복 빌드를 줄였습니다. (#656)

<!-- en -->

Bot chats can recover their MCP tools, and workers can continue with another provider assigned to the same role when a provider runs out of quota.

- **Bot chats** — A failed account switch leaves the current chat's MCP tools connected. If the session lease expires, Momo reconnects the same conversation on the next turn. In an emergency, a bot can restart only its own chat using the `restart_self` action of `momo_bot` or the `momo bot restart-self` command. (#659)
- **Worker routing** — Momo considers remaining quota and load across all active accounts that support each model. If quota runs out before or during a turn, the worker tries other accounts for the same model first, then carries the conversation over to another provider's model configured for that role. (#660)
- **CLI** — Fixed a desktop state parsing error that blocked `momo bot work list` and MCP tools when a tab had a scheduled retry. (#661)
- **Preview** — On macOS, Preview with a temporary profile no longer queries the Keychain, so Chromium is no longer force-quit while waiting for a Keychain response on close. The first page load on Windows is also more reliable. (#655)
- **Low disk space** — When a retried save succeeds after space frees up, Momo clears the low disk space hold under the save lock right away, so the warning state no longer briefly outlasts the finished save. (#655)
- **Releases** — Windows unit tests now run in three crate groups, and `momo_core` builds in the same job as the integration tests to reduce duplicate builds. (#656)

## [0.18.2] - 2026-12-15

Momo 설치 파일이 크게 작아졌고, 봇 채팅에서 오늘과 전날의 사용량과 비용을 한눈에 비교할 수 있습니다.

- **미리보기** — 내장 Brave를 제거했습니다. 미리보기를 열면 컴퓨터에서 Chrome, Edge, Chromium 순으로 설치된 브라우저를 찾습니다. 브라우저가 다시 설치 파일에 포함되지 않도록 다섯 단계에서 검사합니다. (#639)
- **앱 용량** — macOS에서 `momo-core`, `momo`, `momo-shell`의 불필요한 심볼 내보내기 정보와 4 MiB를 차지하던 창 아이콘을 줄였습니다. 중복된 `.br` 파일과 라이선스 고지를 정리하고, Mermaid는 필요한 다이어그램만 불러오도록 JSZip과 분리했습니다. (#640, #641, #643, #644)
- **메모리 서비스** — `ai-memory`를 크기 우선 설정(`opt-level="s"`)으로 빌드하고 로컬 임베딩, 내장 문서와 `pt-BR` 번역을 제외했습니다. 로컬 임베딩을 직접 지정했다면 설정을 비우거나 원격 제공자를 선택하세요. (#640, #642)
- **봇 사용량** — 봇 채팅 하단에만 `오늘(전날)` 형식으로 사용량이나 비용을 표시합니다. 눌러서 본 채팅과 하위 워커의 합계와 세부 내역을 확인하세요. OMP, Claude Code, Codex, Antigravity, Direct API에서 모두 사용할 수 있습니다. (#647)
- **채팅 관리** — 봇의 ‘채팅’ 탭에서 행을 우클릭해 열기, 홈 채팅 지정, 이름 변경, 삭제를 할 수 있습니다. 모든 백엔드에서 열려 있지 않은 채팅을 삭제할 때 발생하던 `Invalid session path` 오류도 고쳤습니다. (#653)
- **MCP와 스킬** — 모든 백엔드가 Momo의 MCP 설정(`~/.momo/mcp.json`), 스킬 저장소와 스킬 프롬프트를 함께 씁니다. 터미널에서는 `momo mcp`로 서버를 관리할 수 있습니다. (#651)
- **알림 변경** — 데스크톱 알림, 웹 푸시, 알림 소리와 `momo_notify`를 제거했습니다. 예약, 내부 메일과 받은함은 유지되며 이전 버전의 설정도 계속 읽습니다. (#652)
- **작업 위임** — OMP 봇의 쓰기 보호 규칙이 `momo_item`, `momo_session_open` 등 작업 위임에 필요한 도구까지 차단하던 문제를 고치고 다섯 백엔드에서 도구 권한을 검증했습니다. (#645)
- **대화 기록** — 턴을 중단하고 새 메시지를 보낼 때 순서가 뒤집히거나, 채팅이 진행 중일 때 이전 메시지를 불러오면 `stale_cursor` 오류가 나거나, 이미지 때문에 전송량이 16 MiB를 넘어 페어링 기기의 채팅이 비던 문제를 고쳤습니다. Antigravity 봇의 답변에 `NO_REPLY` 복원 지시문이 노출되던 문제도 해결했습니다. (#646, #650)
- **이미지 생성** — 오케스트레이션의 ‘이미지 생성’ 목록에는 이미지를 만들 수 있는 모델만 표시합니다. 저장된 모델이 이미지를 만들 수 없거나 서비스가 503 오류를 반환하면 `momo_generate_image`가 사용 가능한 구독을 찾아 다시 시도합니다. (#648)
- **릴리즈와 테스트** — macOS arm64 단위 테스트와 통합 테스트를 별도로 실행하고 릴리즈 노트 문구를 정리했습니다. 로컬 도구는 같은 조건에서 검증된 다른 워크트리의 빌드를 재사용하고, Rust 크레이트 네 개의 테스트 대기 시간을 줄였습니다. (#631, #633, #638)

<!-- en -->

Momo installers are much smaller, and bot chats now let you compare today’s usage and cost with yesterday’s at a glance.

- **Preview** — Momo no longer bundles Brave. It checks for Chrome first, then Edge, then Chromium. Five checks keep the browser out of future installers. (#639)
- **App size** — On macOS we trimmed unused symbol exports from `momo-core`, `momo` and `momo-shell` and shrank a window icon that took up 4 MiB. We removed duplicate `.br` files and license notices and separated Mermaid from JSZip so diagrams load only the code they need. (#640, #641, #643, #644)
- **Memory service** — We optimized `ai-memory` for size (`opt-level="s"`) and removed local embeddings, bundled documentation and the `pt-BR` translation. If you explicitly selected local embeddings, clear that setting or choose a remote provider. (#640, #642)
- **Bot usage** — The status bar in bot chats shows usage or cost as `Today (Yesterday)`. Click to see totals and a breakdown for the chat and its workers across OMP, Claude Code, Codex, Antigravity and Direct API. (#647)
- **Chat management** — Right-click a row in a bot’s Chats tab to open, set as home, rename or delete a chat. Fixed the `Invalid session path` error when deleting a closed chat across all backends. (#653)
- **MCP and skills** — All backends now share Momo’s MCP configuration (`~/.momo/mcp.json`), skill storage and skill prompts. Manage servers from the terminal with `momo mcp`. (#651)
- **Notifications** — We removed desktop notifications, web push, notification sounds and `momo_notify`. Schedules, internal mail and the inbox remain available, and Momo still reads settings from earlier versions. (#652)
- **Delegation** — Fixed the OMP bot write guard blocking delegation tools such as `momo_item` and `momo_session_open`. We checked tool permissions across all five backends. (#645)
- **Chat history** — Fixed out-of-order messages after interrupting a turn, `stale_cursor` errors when loading earlier messages in a busy chat, and blank chats on paired devices when images pushed a transfer over 16 MiB. Antigravity bot replies no longer expose `NO_REPLY` recovery instructions. (#646, #650)
- **Image generation** — The Image generation picker in Orchestration lists only models that can create images. If a saved model cannot generate images or the service returns a 503 error, `momo_generate_image` retries with an available subscription. (#648)
- **Releases and tests** — macOS arm64 unit and integration tests now run separately. We simplified release notes, enabled local tooling to reuse verified builds from sibling worktrees with matching inputs, and shortened test waits in four Rust crates. (#631, #633, #638)

## [0.18.1] - 2026-12-14

페어링한 기기의 봇 채팅에서 끝난 워커가 남아 있던 문제와 실행 중인 세션의 대화 기록을 읽지 못하던 문제를 고쳤고, 릴리즈와 테스트 실행 시간을 줄였습니다.

- **끝난 워커 정리** — 페어링한 기기가 이 컴퓨터에 둔 봇 채팅에서 실행한 워커가 작업을 마친 뒤에도 닫히지 않고 세션도 삭제되지 않아 봇 할 일 목록(‘✓ 대기’)과 사이드바에 남던 문제를 고쳤습니다. 창이 없는 호스트에서도 끝난 워커를 바로 해제하고, 아무도 보고 있지 않은 워커를 열려 있는 탭으로 잘못 판단하지 않으며, 해제하는 사이 다른 창이나 기기가 그 워커를 열면 닫지 않습니다. (#635)
- **실행 중인 세션의 대화 기록** — 실행 중인 세션의 대화 기록을 읽을 때(`momo_session_read`) 일부 에이전트 백엔드에서 `Unknown command` 오류로 실패하던 문제를 고쳤습니다. (#636)
- **더 빠른 릴리즈와 테스트** — 릴리즈, CI, 야간 E2E와 로컬 테스트에서 작업을 겹쳐 실행하고 불필요한 대기를 없애 전체 실행 시간을 줄였습니다. (#628, #629, #630, #632, #634)

<!-- en -->

Finished workers no longer linger in bot chats hosted for paired devices, transcripts of running sessions can be read again, and releases and tests run faster.

- **Finished worker cleanup** — Workers started from a bot chat that a paired device keeps on this computer now close and delete their sessions when they finish, instead of staying in the bot’s to-do list as waiting and in the sidebar. Momo releases them even on a host with no open window, no longer mistakes a worker nobody is viewing for an open tab, and keeps a worker open if a window or device opens it while it is being released. (#635)
- **Running session transcripts** — Reading the transcript of a running session (`momo_session_read`) no longer fails with `Unknown command` on some agent backends. (#636)
- **Faster releases and tests** — Releases, CI, nightly E2E and local test runs now overlap independent work and skip unnecessary waits, cutting their total run time. (#628, #629, #630, #632, #634)

## [0.18.0] - 2026-12-14

이제 Momo에서 MCP 서버를 연결하고 스킬을 검토해 설치할 수 있으며, 대화가 긴 봇도 더 빨리 열립니다.

- **MCP 허브** — 14개 프리셋에서 서버를 고르거나 stdio, HTTP, SSE 서버를 직접 추가하고 편집할 수 있습니다. 서버를 펼쳐 도구를 확인하고, OAuth나 토큰으로 인증한 뒤 연결을 테스트하세요. 서버 설정은 모든 에이전트 백엔드와 동기화되고 각 봇의 허용 목록도 반영됩니다. (#616)
- **스킬 허브** — 스킬을 한곳에서 검색하고 필터로 좁혀 사용 횟수와 성공률을 확인하거나 바로 편집하세요. 카탈로그에서 한 번의 클릭으로 설치하고, 봇이 스스로 익힌 스킬을 이전 버전으로 되돌리거나 전역 스킬로 승격할 수 있습니다. GitHub나 로컬 폴더에서 설치할 때는 Rust 검사기가 프롬프트 인젝션, 숨은 유니코드 제어 문자, 원격 코드 실행, 자격 증명 접근 등 위험한 패턴을 차단하고 설치 직전에 내용이 바뀌지 않았는지 다시 확인합니다. (#617)
- **대용량 봇 열기** — 대화 기록을 순차적으로 읽어 초기 전송량을 최대 60분의 1로 줄이고 긴 줄 검사를 127배 빠르게 했습니다. 이미지와 3D 모델은 화면에 들어올 때 불러오고, 쓰지 않는 WebGL 자원은 해제합니다. 완료 목록을 접어 두면 서버 요청도 줄어듭니다. (#625)
- **봇 설정** — ‘둘러보기’와 메모리 정리 스위치를 없앴습니다. 홈 대화가 있는 봇은 매일 현지 시각 오전 3시에 자동으로 메모리를 정리하도록 예약됩니다. (#621)
- **계정 목록** — 사용량과 설정에서 계정을 표시 이름 기준으로 A부터 Z까지 같은 순서로 보여 줍니다. (#614)
- **답변 속 파일** — 파일 링크와 경로는 답변 본문에 그대로 두고 하단에 파일 카드를 자동으로 덧붙이지 않습니다. (#611)
- **일회성 알람** — 에이전트가 만든 일회성 알람은 실행이 끝나는 즉시 정리합니다. 예약된 알람과 반복 일정은 유지합니다. (#620)
- **업데이트 후 작업 재개** — 재시작 후에도 백그라운드 워커가 원래 사용하던 계정으로 작업을 이어 갑니다. 재시도 상태에 계속 멈추거나 재시도가 남았는데도 실패를 보고하던 문제를 고쳤습니다. (#609, #612)
- **한도에 따른 계정 전환** — 구독 한도와 월간 한도 메시지도 인식해 다른 계정이나 백엔드에서 같은 모델로 작업을 이어 갑니다. (#610)
- **Apple Foundation Models** — 격리된 계정에 연결하지 않은 모델인 `Apple AFM 3 Core Advanced`가 자동으로 활성화되거나 모델 목록에 나타나던 문제를 고쳤습니다. (#613)
- **MCP 연결** — 데스크톱 세션에서 서버 목록 조회, 서버 추가, 로그인, 연결 테스트가 다시 작동합니다. (#615)
- **세션 정리** — 격리된 계정의 세션을 삭제할 때 발생하던 오류와 작업을 마친 워커가 ‘✓ 대기’ 상태로 쌓이던 문제를 고쳤습니다. (#624)
- **워커 완료 알림** — 워커가 질문하거나 작업이 막혔다고 보고한 뒤 대기 중인 후속 작업을 마치면 완료 메시지를 한 번 보내고 다른 워커가 실행될 자리를 비웁니다. (#626)
- **테스트 안정화** — 격리 실행에 이전 세션의 승인 모드가 섞이지 않게 하고, 페어링한 기기의 두 가지 모델 요청 형식을 모두 검사합니다. (#623)

<!-- en -->

You can now connect MCP servers and review and install skills in Momo, and bots with long chat histories open faster.

- **MCP hub** — Choose from 14 presets or add and edit custom stdio, HTTP and SSE servers. Expand a server to see its tools, sign in with OAuth or a token and test the connection. Server settings sync across all agent backends and respect each bot’s allowlist. (#616)
- **Skills hub** — Search and filter skills in one place, check usage counts and success rates, and edit skills inline. Install from the catalog in one click, restore an earlier version of a skill your bot learned or make it available globally. For GitHub and local installs, a Rust scanner blocks risky patterns such as prompt injection, hidden Unicode controls, remote code execution and credential access. Momo checks again just before installation to make sure the reviewed content hasn’t changed. (#617)
- **Opening large bots** — Momo streams chat history, cutting the initial transfer to as little as 1/60 of its previous size and checking long lines 127 times faster. Images and 3D models load as they come into view, and Momo releases unused WebGL resources. Keeping the completed list collapsed also saves server requests. (#625)
- **Bot settings** — Removed Look around and the memory cleanup switch. Momo now schedules memory cleanup for each bot with a home chat every day at 3 a.m. local time. (#621)
- **Account lists** — Usage and Settings now show accounts in the same A–Z order by display name. (#614)
- **Files in replies** — File links and paths stay inline. Momo no longer adds file cards at the bottom of each reply. (#611)
- **One-time alarms** — Momo removes one-time alarms created by agents as soon as they finish. Upcoming alarms and recurring schedules stay in place. (#620)
- **Resuming work after updates** — Background workers now resume on their original account after a restart, even when it isn’t the default. Fixed retries getting stuck and failures being reported while retries were still available. (#609, #612)
- **Account switching** — Momo now recognizes subscription and monthly limit messages and continues with the same model on another account or backend. (#610)
- **Apple Foundation Models** — Fixed `Apple AFM 3 Core Advanced` being enabled or listed automatically for isolated accounts that hadn’t connected it. (#613)
- **MCP connections** — Restored server listings, server setup, sign-in and connection tests in desktop sessions. (#615)
- **Session cleanup** — Fixed errors when deleting sessions from isolated accounts and finished workers piling up as waiting. (#624)
- **Worker notifications** — When a worker asks a question or reports a blocker and then finishes a queued follow-up, Momo delivers one completion message and frees the worker slot. (#626)
- **Test reliability** — Isolated runs no longer inherit a session’s approval mode, and tests now cover both model request formats used by paired devices. (#623)

## [0.17.0] - 2026-12-14

이제 오케스트레이션의 `이미지 생성` 역할로 구독 계정에서 이미지를 만들 수 있고, 계정의 크레딧이나 한도가 소진되어도 다른 계정으로 바꿔 작업을 이어 갑니다.

- **이미지 생성** — 오케스트레이션에 `이미지 생성` 역할 풀을 추가하고, 이미지 생성 도구(`momo_generate_image`, `generate_image`)가 이 풀을 함께 쓰도록 통합했습니다. 구독 계정(Codex/ChatGPT, Antigravity, Google AI Ultra)과 직접 추가한 API 계정의 한도를 순서대로 사용하고, `momo_session_open(model: "image")`로 이미지 작업을 맡길 수 있습니다. 풀에 계정이 없을 때 유료 API로 자동 과금되지 않습니다. (#596)
- **계정 자동 전환** — `Your workspace is out of credits`처럼 크레딧이나 한도가 소진되었다는 오류가 나면 해당 계정을 즉시 제외하고, 같은 모델을 쓸 수 있는 다른 계정으로 바꿔 중단된 턴을 이어서 실행합니다. (#600)
- **완료된 봇 워커 정리** — 작업이 끝난 봇 워커 세션이 사이드바에 계속 쌓이던 문제를 고쳤습니다. Git 저장소가 아닌 폴더, Windows, 재시작 후 복원된 세션, 탭이 이미 닫힌 저장 세션에서도 완료된 작업의 워커를 안전하게 닫고 정리합니다. 사람이 입력한 세션, 외부 워크트리, 아직 병합되지 않은 작업은 그대로 둡니다. (#602)
- **사용량 계정 목록** — 사용량 팝오버 오른쪽의 계정 목록을 더 촘촘하게 바꿨습니다. 데스크톱에서는 2열, 모바일에서는 한 행에 맞춰 계정 4~6개를 스크롤 없이 볼 수 있고, Antigravity 항목도 2열로 정렬합니다. (#599)
- **Google AI Ultra 사용량과 업데이트 표시** — Momo가 설치하고 업데이트하는 검증된 `omp` 버전을 19.6.0으로 올렸습니다. 이전 버전을 쓰던 컴퓨터도 자동으로 19.6.0을 받아 Google AI Ultra 사용량을 바로 읽습니다. 업데이트해야 사용량을 읽을 수 있는 계정은 사용량 팝오버, 계정 목록, 설정 › 계정, 상태 표시줄에서 막연한 "새로고침 실패" 대신 "업데이트 필요"로 표시하고, 툴팁에서 자세한 이유를 보여 줍니다. (#603)
- **채팅 카드 정렬** — `Row` 안의 `Stat`, `Model3D`, `Card`, `Image`가 같은 폭으로 나란히 정렬됩니다. 좁은 화면에서는 2×2 또는 한 열로 쌓이고, 버튼은 36px 터치 영역을 갖추며, 3D 미리보기 정보는 두 줄로 간결하게 표시합니다. (#604)
- **Windows 테스트 안정화** — 간헐적으로 실패하던 Windows E2E 테스트 2개의 타이밍 문제를 근본적으로 고쳤습니다. (#601)

<!-- en -->

Image generation now runs through an `Image generation` role in orchestration using your subscription accounts, and Momo switches to another account and keeps working when one runs out of credits or hits its limit.

- **Image generation** — Added an `Image generation` role pool to orchestration, and the image generation tools (`momo_generate_image`, `generate_image`) now draw from it. Momo works through the limits of your subscription accounts (Codex/ChatGPT, Antigravity, Google AI Ultra) and the API accounts you added yourself, and you can hand off image work with `momo_session_open(model: "image")`. When the pool has no accounts, Momo never falls back to paid API billing on its own. (#596)
- **Automatic account switching** — When an account runs out of credits or hits its limit (for example `Your workspace is out of credits`), Momo sets that account aside right away, switches to another account that supports the same model and continues the interrupted turn. (#600)
- **Finished bot workers** — Fixed finished bot worker sessions piling up in the sidebar. Momo now closes and cleans up workers of completed items in folders without Git, on Windows, after a restart and for saved sessions whose tab was already closed. Sessions you typed in, external worktrees and unmerged work stay untouched. (#602)
- **Usage account list** — The account list on the right of the usage popover is now more compact: two columns on desktop and a tighter row on mobile show four to six accounts without scrolling, and Antigravity entries line up in two columns. (#599)
- **Google AI Ultra usage and update status** — Momo now installs and updates to the tested `omp` 19.6.0. Computers on an older version get 19.6.0 automatically and read Google AI Ultra usage right away. Accounts that need an update to show their usage now read "Update required" instead of a vague "Refresh failed" in the usage popover, the account list, Settings › Accounts and the status bar, with the full reason in the tooltip. (#603)
- **Chat card layout** — `Stat`, `Model3D`, `Card` and `Image` inside a `Row` now share the width evenly. On narrow screens they stack as a 2×2 grid or a single column, buttons keep a 36px touch target, and the 3D preview shows its details in two compact lines. (#604)
- **Windows tests** — Fixed the timing behind two intermittent Windows E2E test failures. (#601)

## [0.16.1] - 2026-12-14

Momo를 다시 시작해도 대화별로 선택한 모델이 유지되고, 하위 작업이 진행 중일 때는 상위 대화의 입력창에도 작업 표시가 나타납니다.

- **모델 선택** — 모델 목록에서 `@default`를 제거했습니다. 재시작하거나 대화를 복원할 때 선택한 모델을 유지하고 `Unknown model ID: @default (-32602)` 오류가 발생하던 문제를 고쳤습니다. (#592)
- **이미지** — 카드에 이미 표시한 이미지는 같은 답변 하단에 파일 카드로 다시 표시하지 않습니다. (#593)
- **작업 표시** — 자식 세션, 봇, 원격 워커, 서브에이전트가 작업하는 동안 상위 대화의 입력창에서 작업 애니메이션이 사라지던 문제를 고쳤습니다. (#594)
- **Google Gemini Ultra 사용량** — 이전 버전의 omp에서 Gemini Ultra 사용량만 조회되지 않으면 `omp` 19.6.0 이상으로 업데이트하라는 안내가 나타납니다. 여러 계정을 함께 쓸 때 다른 계정의 사용량은 그대로 표시합니다. (#595)
- **봇 사이드바** — 봇 대화의 오른쪽 사이드바에서 작업, 파일 탐색기, 에이전트, Git 변경, 검사, 터미널, 미리보기를 바로 열 수 있습니다. 모바일에서는 메뉴를 정확히 누를 수 있도록 터치 영역을 조정했습니다. (#597)

<!-- en -->

Momo now remembers each chat’s model after a restart and shows when delegated work is still running in the parent chat’s composer.

- **Model selection** — Removed `@default` from the model picker. Restarting Momo or restoring a chat now keeps your selected model and avoids the `Unknown model ID: @default (-32602)` error. (#592)
- **Images** — Images shown in a chat card no longer appear again as file cards at the bottom of the same reply. (#593)
- **Work indicator** — Fixed an issue where the animation in the parent chat’s composer disappeared while child sessions, bots, remote workers or subagents were still working. (#594)
- **Google Gemini Ultra usage** — When only Gemini Ultra usage is missing on an older version of `omp`, Momo suggests updating to 19.6.0 or later. Usage for your other accounts stays visible. (#595)
- **Bot sidebar** — Open Work, File Explorer, Agents, Git Changes, Checks, Terminal and Preview directly from the right sidebar in a bot chat. Adjusted touch targets on mobile to make each menu easier to tap. (#597)

## [0.16.0] - 2026-12-13

이제 대화에서 3D 모델을 돌려 보고 구조와 치수를 확인하거나 애니메이션을 재생할 수 있습니다.

- **3D 모델 뷰어** — 채팅 카드의 `Model3D`가 확장자로 7가지 형식(`.glb`, `.gltf`, `.obj`와 `.mtl`, `.fbx`, `.stl`, `.ply`, `.dae`)을 구분합니다. 첫 화면 번들에 3D 엔진과 로더를 추가하지 않고 모델을 열 때 필요한 코드만 불러옵니다. 로컬·페어링 기기·모바일에서 기존 파일 경로(`fs.readBinary`·`/blob`)로 읽어 메모리에서 해석합니다. 외부 요청 없이 모델 폴더에서 텍스처와 동반 파일을 읽고, Windows 절대 경로가 남아 있으면 같은 이름의 파일을 찾습니다. (#586)
- **시점과 표시** — 마우스나 터치로 360° 회전하고 확대·축소할 수 있습니다. 정면·후면·좌우·상단·사선(¾) 시점과 초기화, 전체 화면, 배경 전환, PNG 저장을 지원합니다. PBR·Unlit·와이어프레임·노멀 모드를 전환하고 경계 상자·격자·축·스켈레톤을 겹쳐 볼 수 있습니다. (#586)
- **애니메이션과 치수** — 클립을 골라 재생하거나 일시 정지하고, 타임라인을 드래그하거나 속도(0.25~2배)를 바꿀 수 있습니다. 화면에 삼각형·정점·메시·재질·본 개수와 너비×높이×깊이를 표시합니다. 단위가 정해진 모델은 미터로 표시합니다. (#586)
- **Windows CI** — 테스트에서 전역 CLI 잠금 대기를 추적하고 마지막 실행 양보 시점의 경합을 해결해 테스트 결과를 더 일관되게 만들었습니다. (#589)

<!-- en -->

You can now rotate 3D models, inspect their structure and dimensions, and play animations right in chat.

- **3D model viewer** — The new `Model3D` viewer in chat cards recognizes seven formats by extension (`.glb`, `.gltf`, `.obj` with `.mtl`, `.fbx`, `.stl`, `.ply`, `.dae`). It loads the engine and required format loaders on demand, adding no engine or loader bytes to the initial bundle. On local, paired and mobile devices, it reads files through `fs.readBinary` and `/blob` and parses them in memory. Textures and companion files come from the model folder without external requests. For absolute Windows texture paths, it also looks for a matching filename there. (#586)
- **Views and overlays** — Orbit 360° and zoom with a mouse or touch. Choose front, back, left, right, top or three-quarter views, reset the camera, go full screen, change the background or save a PNG. Switch between PBR, unlit, wireframe and normal views and overlay the bounding box, grid, axes or rig skeleton. (#586)
- **Animation and dimensions** — Select a clip, play or pause it, scrub the timeline and adjust speed from 0.25× to 2×. The on-screen display shows triangle, vertex, mesh, material and bone counts plus width × height × depth, in meters when the model defines its units. (#586)
- **Windows CI** — Tests now track waits for global CLI locks and handle a race at the final yield, making results more consistent. (#589)

## [0.15.3] - 2026-12-13

입력창을 간소화하고 새 계정을 추가할 때 대화별 모델이 바뀌거나 업데이트 후 워커가 맡은 작업을 잃는 문제를 고쳤습니다.

- **입력창** — 프롬프트 개선 버튼과 미리보기를 없애고, 후속 추천 칩과 입력 중 표시되는 제안 옆에서 바로 보내기 버튼을 제거했습니다. 추론 강도를 자동으로 설정하면 입력창에는 `자동`만 표시하고, 완료된 답변 아래에는 실제 모델과 추론 강도를 표시합니다. 후속 추천은 계속 캐시에 저장합니다. (#577, #580)
- **워커 속도** — 모든 백엔드에서 긴 추론 뒤 한꺼번에 도착한 토큰을 짧은 출력 시간으로만 나누거나 누적 사용량을 중복 집계해 생성 속도(`tok/s`)가 부풀려지던 문제를 고쳤습니다. (#578)
- **계정과 모델** — omp에 연결하면 예전에 다른 곳에서 로그인한 계정이나 로그인하지 않은 공급자의 모델이 보이던 문제를 고쳤습니다. 사용량도 다시 새로고칠 수 있습니다. 계정과 사용량 목록은 공급자 이름순으로 정렬하고 Antigravity와 Gemini Ultra는 Google 아래에 모았습니다. 계정 설정에서 엔드포인트와 고급 섹션을 없앴습니다. 계정이나 모델을 추가해도 열린 대화의 모델은 바뀌지 않습니다. (#579, #581)
- **워커 복원** — 자동 업데이트나 예정된 재시작 때 진행 중인 작업의 할당이 취소되던 문제를 고쳤습니다. 작업을 복원하지 못하면 워커를 연 봇에 알립니다. (#582)
- **설정과 계정 보호** — `prefs.json`·`accounts.json`·`orchestration.json`을 디스크에 동기화하고 검증해 NUL 문자로 인한 손상을 방지하고, 손상된 파일은 백업에서 자동 복구합니다. Windows에서 파일 잠금으로 계정을 삭제하지 못하면 재시도하고 남은 파일은 다음 실행 때 정리합니다. (#583)
- **원격 봇** — Antigravity를 포함한 원격 봇의 홈 채팅이 저장 목록에서 빠지거나 원격 워커가 `momo_report`로 보고할 상위 세션을 찾지 못하던 문제를 고쳤습니다. (#584)
- **Windows** — Antigravity 경로 형식을 통일하고 백그라운드에서 인증을 다시 확인합니다. 셸에 UTF-8을 적용하고 알림에 필요한 앱 ID(`AppUserModelID`)를 복구했습니다. (#585)

<!-- en -->

Momo now has a simpler composer, keeps your model selection when you add accounts and preserves worker assignments across updates.

- **Composer** — We removed the prompt rewrite button and preview, along with the send buttons beside follow-up chips and inline suggestions. With automatic reasoning enabled, the composer shows only `Auto`. Completed replies still show the actual model and reasoning effort, and Momo still caches follow-up suggestions. (#577, #580)
- **Worker speed** — Across all backends, Momo now measures tokens over the matching request interval. Counting cumulative usage twice or dividing a whole batch of tokens by the brief output time after long reasoning could inflate `tok/s`. (#578)
- **Accounts and models** — We fixed usage refresh failures. Connecting to omp no longer brings in old global sign-ins or models from providers you haven’t signed in to. Account and usage lists now group providers A–Z, with Antigravity and Gemini Ultra under Google. We removed the endpoint and advanced sections from account settings. Adding accounts or models keeps the selected model in each open chat. (#579, #581)
- **Worker recovery** — Automatic updates and planned restarts now preserve active worker assignments. If recovery fails, Momo notifies the bot that started the worker. (#582)
- **Settings and accounts** — Momo syncs `prefs.json`, `accounts.json` and `orchestration.json` to disk and verifies them to guard against NUL corruption. It automatically restores damaged files from backups. On Windows, Momo retries account deletion when files are locked and finishes pending cleanup at startup. (#583)
- **Remote bots** — We fixed missing home chats for remote bots, including Antigravity, in the saved chat list. Remote workers can now find the parent session when sending reports with `momo_report`. (#584)
- **Windows** — Momo normalizes Antigravity paths and rechecks authentication in the background. Shells now use UTF-8, and we restored the app ID (`AppUserModelID`) required for notifications. (#585)

## [0.15.2] - 2026-12-13

페어링한 다른 컴퓨터의 봇이나 열린 세션에 메시지를 보내거나 새 워커를 열 때 탭이 사라졌다는 오류가 뜨던 문제를 고쳤습니다.

- **원격 봇과 세션** — 원격 명령(`prompt`, `agent_control_aside`, `agent_control_worker`)을 보내고 받는 과정을 수정해 `This session's tab is gone.` 오류(`TAB_GONE`)를 해결했습니다. 여러 기기에 같은 세션 ID가 있어도 메시지가 이 컴퓨터의 세션으로 잘못 전달되지 않습니다. (#574)
- **Windows 호환성** — 한글 폴더 이름을 포함한 Windows 경로와 업로드 파일명 처리를 개선했습니다. MCP 배치 파일 실행, 프로세스 종료 대기, 임시 탭 정리도 개선했습니다. (#574)

<!-- en -->

We fixed a missing-tab error that could prevent you from messaging a bot or an open session on a paired computer or starting a new worker there.

- **Remote bots and sessions** — We fixed how paired computers send and receive commands (`prompt`, `agent_control_aside`, `agent_control_worker`) to resolve the `This session's tab is gone.` error (`TAB_GONE`). When multiple devices share a session ID, messages now reach the selected computer instead of going to a local session. (#574)
- **Windows compatibility** — Momo now handles Windows paths, including Korean folder names, and uploaded filenames more reliably. We also improved how Momo runs MCP batch files, waits for processes to exit and cleans up temporary tabs. (#574)

## [0.15.1] - 2026-12-13

휴대폰에서 다른 앱을 쓰거나 화면 잠금을 해제한 뒤 Momo로 돌아오면 대화가 멈추던 문제를 고쳤습니다.

- **모바일 연결 복구** — 모바일 웹과 PWA에서 절전 전에 쌓인 이벤트 때문에 끊긴 연결을 유지하던 문제를 고쳤습니다. 복귀 후 2.5초 안에 `pong` 응답이 없으면 즉시 연결을 교체합니다. 재시도 대기 시간을 초기화하고 미완료 RPC를 정리한 뒤 현재 탭과 대화를 다시 동기화합니다. (#571)
- **페어링 기기와 모델명** — 페어링된 모바일 웹에서 인증 정보를 노출하지 않고 원격 기기의 오케스트레이션 역할과 사용량을 조회하고(`workspace`) 역할을 편집할 수 있습니다(`settings-write`). 모바일 입력창은 Antigravity 캐시와 원격 기기에서 불러온 Gemini 4 Neon을 모두 브랜드 심볼과 함께 `4 Neon`으로 표시합니다. (#572)
- **할당량 원장** — 기존 영수증 데이터를 그대로 스트리밍해 기기 잠금을 보유하는 동안 원장을 다시 조립하는 비용을 줄였습니다. 부하가 클 때도 Windows 경합 테스트가 안정적으로 실행되도록 했습니다. (#570)

<!-- en -->

We fixed a freeze when you return to Momo after switching apps or unlocking your phone.

- **Mobile reconnection** — Buffered events from before sleep could keep a dead connection open in the mobile browser or PWA. If no `pong` arrives within 2.5 seconds of your return, Momo immediately replaces the connection, resets the retry delay, clears pending RPCs and resyncs the current tab and conversation. (#571)
- **Paired devices and model names** — On the paired mobile web page, you can now view a remote computer’s orchestration roles and usage (`workspace`) and edit roles (`settings-write`) without exposing credentials. The mobile composer shows Gemini 4 Neon as `4 Neon` alongside its brand symbol whether the model comes from the Antigravity cache or a remote computer. (#572)
- **Quota ledger** — Streaming existing receipt bytes directly reduces the work needed to rebuild the ledger while holding the device lock. We also made Windows contention tests more reliable under heavy load. (#570)

## [0.15.0] - 2026-12-13

봇이 지난 작업에서 배운 스킬과 기억을 다음 작업에 활용하고, 작업이 진행되는 동안 추론 강도를 스스로 조절합니다.

- **자동 추론** — 로컬 Rust 엔진이 요청과 도구 실행 결과에 따라 추론 단계를 실시간으로 조절합니다. 작업에 따라 필요한 도구를 동적으로 골라 에이전트에 제공합니다. (#538, #544)
- **스킬과 기억** — 반복해서 성공한 작업에서 스킬을 자동으로 추출하고 버전과 성공률을 기록합니다(`momo_skill`). 관련 스킬을 골라 봇과 작업자에게 전달합니다. 기억을 한곳에서 관리하고(`momo_memory`), FTS5로 지난 대화도 검색합니다(`momo_recall`). 봇 설정에서 학습한 스킬과 기억을 관리할 수 있습니다. (#540–#542, #544)
- **응답 속도** — 탭 전환, 모델 선택, 세션 검색, 봇과 계정별 모델 조회를 응답 시간 100ms 이하를 목표로 최적화했습니다. 프롬프트 개선안과 추천을 캐시에 저장하고 대화 맥락을 구성하는 시간도 줄였습니다. 발신함(`send_outbox`)은 수신자별 한도에 도달하면 가장 오래된 메시지부터 정리합니다. (#545–#547)
- **봇 얼굴과 입력창** — 3D 봇이 스스로 시선을 옮기고 움직임에 맞춰 스프링처럼 부드럽게 흔들립니다. 무광 클레이 얼굴 6종과 8가지 색으로 만든 48개 조합에서 직접 고르거나, 남은 조합 중 하나를 무작위로 배정받을 수 있습니다. 입력창의 입자는 작업량에 따라 움직입니다. (#555–#557)
- **봇과 채팅** — 봇 페이지와 채팅 사이드바를 할 일 목록·채팅·설정 세 탭으로 통일하고 중복된 활동 탭을 없앴습니다. 새 채팅도 하위 목록에 표시됩니다. 작업 블록의 아이콘으로 스킬과 기억 사용을, 작업자 보고의 `#보드번호`로 해당 작업을 확인할 수 있습니다. (#548, #552, #558–#560)
- **작업 상태** — 도구 실행 중에도 입력창 상태바에 생성 속도(tok/s)가 정수로 표시됩니다. 브랜드 심볼 옆 모델명을 줄이고 완료된 답변 아래에 모델명과 추론 강도를 다시 표시합니다. 모바일 실행 설정과 오케스트레이션 화면에서 항목이 가려지거나 줄이 어긋나는 문제를 고쳤습니다. (#549, #550, #554, #561)
- **권한과 계정** — 기본 권한인 전체(Full Access)가 의도치 않게 바뀌지 않도록 했습니다. 소유자가 지정한 앱을 제거하거나 외부 폴더를 정리할 수 있습니다. 계정을 삭제하면 오케스트레이션에서 해당 계정 연결을 정리하고, 기존 설정에 남은 잘못된 연결도 복구합니다. (#562, #567)
- **작업자 보고** — 모든 에이전트 백엔드와 원격 페어링에서 작업 완료 보고가 누락돼 대기 상태로 남는 문제를 줄였습니다. 완료 보고가 오면 절전 중인 상위 세션을 깨우고, 완료된 작업자(✓)는 사이드바에서 자동으로 정리합니다. Windows 원격 봇 세션의 경로 처리와 삭제 오류도 고쳤습니다. (#551, #553, #564, #566)

<!-- en -->

Bots now draw on skills and memories from previous tasks and adjust their reasoning effort as they work.

- **Automatic reasoning** — A local Rust engine adjusts reasoning effort in real time based on your request and tool results. Agents receive a selection of tools relevant to the task. (#538, #544)
- **Skills and memory** — Bots turn repeated successes into reusable skills, track versions and success rates (`momo_skill`), and share relevant skills with workers. They manage memories in one place (`momo_memory`) and search past conversations with FTS5 (`momo_recall`). You can manage learned skills and memories in bot settings. (#540–#542, #544)
- **Responsiveness** — We optimized tab switching, model selection, session search, bot lookups and per-account model lists to target a response within 100 ms. Momo caches prompt rewrites and suggestions and assembles conversation context faster. When a recipient’s outbox (`send_outbox`) reaches capacity, the oldest message for that recipient is removed first. (#545–#547)
- **Bot faces and composer** — 3D bots shift their gaze independently and move with spring physics. Choose from 48 combinations of six matte clay faces and eight colors, or let Momo randomly assign an unused combination. Particles in the composer respond to the workload. (#555–#557)
- **Bots and chats** — The bot page and chat sidebar now share three tabs (Items, Chats and Settings). We removed the duplicate Activity tab and restored missing chats in the list. Icons in work blocks show when bots use skills or memory. Worker reports include the board item number. (#548, #552, #558–#560)
- **Work status** — The composer shows whole tokens per second (tok/s) even during tool calls. Shorter model names appear beside brand symbols, and completed replies once again show the model and reasoning effort. We fixed clipping and wrapping in mobile Run settings and orchestration controls. (#549, #550, #554, #561)
- **Permissions and accounts** — Full Access stays selected by default and allows owners to request removal of specific apps and cleanup of designated external folders. Removing an account clears its orchestration references. Momo also repairs stale references in saved settings. (#562, #567)
- **Worker reports** — Improved completion reporting across all agent backends and paired devices so finished tasks are less likely to stay marked as waiting. Reports wake sleeping parent sessions, and completed workers (✓) clear from the sidebar automatically. Fixed path and deletion errors for remote bot sessions on Windows. (#551, #553, #564, #566)

## [0.14.4] - 2026-12-13

긴 대화와 봇 목록을 더 빠르게 표시하고, 원격 연결이 끊겼다가 복구돼도 봇 답변의 이미지를 다시 불러옵니다.

- 기기 간 명령 전달, 페이지 알림, 탭 복구 등 IPC/RPC 26개 영역에서 누락과 경합을 수정하고 계약 테스트 11개를 추가했습니다. (#520)
- 화면 전반의 한·영 문구와 서비스 심볼을 점검해 통일하고 모델 목록을 A→Z 순으로 정렬했습니다. (#521)
- Node.js 제거 후 남은 미사용 코드를 정리하고 Rust의 작업 취소 처리를 보강했습니다. 채팅과 봇 목록의 반복 조회를 O(n)으로 개선해 해당 연산이 각각 500배, 220배 빨라졌습니다. (#522)
- 원격 탭이 다시 연결되면 누락된 봇 답변 이미지를 재요청합니다. (#535)
- 아웃박스의 미확인 메시지 200건 한도를 수신자별로 적용해 한 수신자의 대기 메시지가 다른 수신자에게 보내는 메시지를 막지 않습니다. (#536)
- 작업자가 출력을 묶어서 보낼 때도 할 일 목록에 실시간 생성 속도(tok/s)가 표시되도록 집계부터 원격 화면까지 전달 과정을 수정했습니다. (#537)
- Direct API에서 사용할 수 있는 코딩 도구를 늘리고 대화 맥락 관리와 MCP 도구 실행을 지원합니다. (#543)

<!-- en -->

Long chats and bot lists load faster, and images in bot replies load again when a remote connection recovers.

- Fixed missing messages and race conditions across 26 IPC/RPC areas, including paired commands, page notifications and tab recovery. Added 11 contract tests. (#520)
- Audited English and Korean text and service symbols throughout the app, corrected inconsistencies and sorted model lists A–Z. (#521)
- Removed unused code left after the Node.js migration and made Rust task cancellation safer. Linear-time O(n) lookups sped up the affected chat and bot list operations by 500× and 220× respectively. (#522)
- Remote tabs now request missing bot reply images again after reconnecting. (#535)
- The outbox now allows 200 unconfirmed messages per recipient, so one recipient’s backlog no longer blocks sends to others. (#536)
- Fixed live token rates (tok/s) from worker output tracking through to remote task lists, including when workers send output in batches. (#537)
- Expanded the coding tools available through the Direct API and added support for managing conversation context and running MCP tools. (#543)

## [0.14.3] - 2026-12-13

앱을 재시작하거나 원격 탭을 열거나 새 창을 복원할 때 세션이 열리지 않던 오류를 수정했습니다. (#534)

Momo가 `momo-journal:` 가상 세션과 핸들이 없는 네이티브 세션 ID를 `Invalid session path` 오류로 거부하던 문제를 해결했습니다.

<!-- en -->

Fixed a bug that prevented sessions from opening when restarting Momo, opening a remote tab, or restoring a new window. (#534)

Momo previously rejected `momo-journal:` virtual sessions and native session IDs without handles with an `Invalid session path` error.

## [0.14.2] - 2026-12-13

여러 계정과 백엔드에서 쓰는 모델이 한 줄로 표시되고, 한도에 도달하면 사용 가능한 다른 계정이나 백엔드로 자동 전환됩니다. (#518)

- **계정과 사용량** — Google 계정을 한곳에 모으고 Antigravity와 Gemini를 라벨로 구분했습니다. `+ 계정 추가` 선택지를 네 개로 줄이고 omp의 주요 공급자를 Claude, Gemini, GPT, OpenRouter로 정리했습니다. 로컬 추론 엔진 자동 탐지를 제거했습니다. omp 계정별 사용 한도를 막대로 표시하고 로그인 후 연결 시간을 줄였습니다. (#511, #519, #530, #512)
- **모델 설정** — 입자가 움직이는 슬라이더나 두 열로 된 `사고 수준 ⇅` 목록에서 추론 강도를 고르고 `⚡`로 빠른 모드를 켤 수 있습니다. 오케스트레이션 설정을 다섯 열로 정렬하고 역할 기호와 omp 로고(`OmpMark`)를 복원했습니다. (#517, #513)
- **채팅** — 작업 중 Enter를 누르면 추가 지시가 즉시 전달됩니다. 입력창 아래 ponytail 표시를 없애고 자동 스크롤을 고쳤습니다. 원격 호스트의 로컬 이미지와 Antigravity의 대화형 카드가 대화에 표시됩니다. (#514, #515, #526, #527, #529)
- **봇과 탭** — 봇 아바타(`BotFace`)를 무광 점토 질감의 3D로 새로 디자인했습니다. 할 일 목록에서 실시간 `tok/s`를 확인할 수 있고 토큰 처리 속도와 누적 사용량에 따라 배경 입자가 달라집니다. 수동 병합 버튼을 없앴습니다. 상단 탭을 끌어 순서를 바꾸거나 여러 탭을 선택해 한 번에 닫을 수 있습니다. (#525, #532, #516, #523, #531, #524)
- **작업 위임** — 워커를 비동기로 즉시 시작하고 작업 배정을 한 번에 확정합니다. 끝난 작업의 워크트리를 바로 회수하고 재시작 후에도 진행 중인 작업을 복원합니다. 대기가 끝나면 ‘하위 세션 대기’ 표시가 사라집니다. 초가 바뀌는 순간에도 워크트리 테스트가 안정적으로 실행되도록 했습니다. (#528, #510)
- **기본 스킬** — Matt 스킬 모음을 1.3.2로 업데이트했습니다.

<!-- en -->

Each model now appears once, and Momo automatically switches to another available account or backend when you reach a quota limit. (#518)

- **Accounts and usage** — Google accounts are grouped together with Antigravity and Gemini labels. Add account now offers four choices. The omp picker highlights Claude, Gemini, GPT and OpenRouter. Momo no longer scans for local inference engines. Each omp account has a quota bar, and sign-in finishes sooner. (#511, #519, #530, #512)
- **Model controls** — Choose a reasoning level with an animated particle slider or a two-column list, and toggle fast mode with ⚡. Orchestration controls now line up in five columns with restored role symbols and the omp logo. (#517, #513)
- **Chat** — Enter sends steering instructions immediately during a run. We removed the ponytail indicator below the composer and fixed automatic scrolling. Remote sessions now display images from the host inline, and Antigravity chats show inline cards again. (#514, #515, #526, #527, #529)
- **Bots and tabs** — Bot avatars have a new matte clay 3D look. Task rows show live `tok/s` with background particles reflecting token speed and total usage. We removed the manual merge button. Drag tabs to reorder them or select several to close together. (#525, #532, #516, #523, #531, #524)
- **Delegation** — Workers start immediately in the background. Momo assigns work atomically, reclaims worktrees as soon as tasks finish, restores active work after restart and clears the waiting indicator when child sessions finish. Worktree tests now use a fixed time to avoid failures at second boundaries. (#528, #510)
- **Built-in skills** — Updated the Matt skill pack to 1.3.2.

## [0.14.1] - 2026-12-13

봇 홈 채팅에서 모델을 바꿔도 기존 대화와 워커 연결이 유지되고, 원격 세션에서도 모델과 추론 강도를 바꿀 수 있습니다.

- **봇 홈 채팅과 워커** — 모델이나 계정을 바꿀 때 홈 채팅이 둘로 갈라지던 문제를 고쳤습니다. 앱 재시작 후에도 워커 열기와 조회, 메시지·보고 전달, 예약 작업 재개, 할 일 등록, 워크트리 비교가 올바른 세션에서 동작하도록 수정했습니다. (#501, #506, #509)
- **원격 기기** — 계정과 모델 목록을 갱신할 때 이전 연결의 상태가 덮어쓰지 않도록 했습니다. 모델, 빠른 모드, 사고 수준을 바꿀 때 연결 오류가 뜨던 문제를 고쳤습니다. (#508)
- **추가 지시** — 대기 메시지를 편집하거나 삭제하고 순서를 바꿀 수 있습니다. Codex와 Antigravity가 작업 중 받은 지시를 순서대로 더 빨리 반영합니다. 세션 오류에 일괄적으로 표시되던 omp 문구를 없애고 실제 실패 사유를 보여 줍니다. (#500, #503, #507)
- **Windows** — 계정을 다시 등록한 뒤 기존 봇 홈 채팅이 시작되지 않던 문제를 고쳤습니다. Codex CLI `0.177.3`에서 새 세션을 열거나 재개할 때 실행 모드에 맞게 샌드박스와 승인 정책을 적용합니다. (#503, #504)
- **계정과 모델 설정** — ‘+ 계정 추가’에서 Gemini 구독 계정으로 바로 로그인할 수 있습니다. 계정과 모델 목록을 공급자 이름순(A–Z)으로 정렬하고, 사고 수준이 8단계인 모델도 모든 선택지가 보이도록 했습니다. omp에 연결하지 않아도 Momo의 기본 설정을 바꿀 수 있습니다. (#498, #502, #505)
- **설정 복구** — `accounts.json`과 `orchestration.json`을 저장할 때 백업을 남기고, 파일이 비거나 손상되면 정상 백업에서 자동으로 복구합니다. (#499)
- **빌드와 테스트** — 의존성을 업데이트하고, 릴리즈 시간을 10분 이내로 줄이기 위해 Windows 빌드를 재사용하고 검사를 병렬로 실행합니다. Windows에서 공급자별 대기 탭 수 테스트가 간헐적으로 실패하던 문제도 고쳤습니다. (#495, #496, #497)

<!-- en -->

Switching models keeps your bot’s home chat and workers together, and you can change models and reasoning effort in remote sessions.

- **Bot chats and workers** — Switching models or accounts no longer splits the home chat. After a restart, opening and finding workers, delivering messages and reports, resuming scheduled work, adding items and comparing worktrees now use the correct session. (#501, #506, #509)
- **Remote devices** — Late replies from an old connection no longer overwrite the current account and model lists. Fixed connection errors when changing models, Fast mode or reasoning effort. (#508)
- **Additional instructions** — You can edit, remove and reorder queued messages again. Codex and Antigravity apply instructions sent during a turn sooner and in order. Session errors now show the underlying cause without assuming every session uses omp. (#500, #503, #507)
- **Windows** — Existing bot chats can start again after you reconnect an account. Codex CLI `0.177.3` now applies sandbox and approval settings for the selected execution mode when starting or resuming a session. (#503, #504)
- **Accounts and models** — Sign in with a Gemini subscription directly from Add account. Accounts and models are sorted by provider from A to Z, all eight reasoning levels fit in the picker, and Momo’s own settings remain available without an omp connection. (#498, #502, #505)
- **Settings recovery** — Momo backs up `accounts.json` and `orchestration.json` when saving and automatically restores empty or damaged files from a valid backup. (#499)
- **Builds and tests** — We updated dependencies, reused Windows builds and parallelized checks to target release times under ten minutes. We also fixed an intermittent Windows test failure when counting tabs waiting on the same provider. (#495, #496, #497)

## [0.14.0] - 2026-12-12

Momo 데스크톱 앱이 이제 Node.js 런타임 없이 Rust와 Tauri로 실행됩니다.

- **데스크톱 앱** — 모든 CorePort 요청을 Rust 코어에 직접 연결하고 `src/main`, `node_host`, Electron 호환 계층과 내장 Node.js 런타임을 제거했습니다. 테스트와 패키징도 새 구조에 맞췄습니다. (#96, #361, #479, #480, #481, #482, #483, #484)
- **Antigravity** — 봇이 명령 실행 권한을 거부당한 뒤 빈 응답으로 턴을 끝내던 문제를 고쳤습니다. (#486)
- **세션 정리와 제목** — 작업을 마친 워커의 세션과 일회성 세션을 자동으로 정리하고, `[momo-retry-turn]` 같은 내부 지시가 대화 제목으로 표시되던 문제를 고쳤습니다. (#487)
- **오케스트레이션 설정** — 모델이 지원하지 않는 추론 강도를 조정해 저장 시 `unsupported_level` 오류가 나던 문제를 고쳤습니다. 저장에 실패해도 설정 화면에서 계속 수정할 수 있습니다. (#488)
- **워크트리 디스크 사용량** — 여러 워커가 동시에 작업할 때 Cargo 캐시가 차지하는 공간을 제한하고, 병합을 마친 워커가 종료되면 워크트리 공간을 바로 회수합니다. (#489)
- **Rust 코드 정리** — 3단계 작업을 마무리하며 Rust 크레이트 7개에서 중복 코드와 이전 실행 방식에 쓰던 어댑터를 정리했습니다. (#97)

<!-- en -->

The Momo desktop app now runs on Rust and Tauri without a Node.js runtime.

- **Desktop app** — All CorePort requests now go directly to the Rust core. We removed `src/main`, `node_host`, the Electron compatibility layer and the bundled Node.js runtime, and updated tests and packaging to match. (#96, #361, #479, #480, #481, #482, #483, #484)
- **Antigravity** — Fixed a bug that caused bots to end a turn with an empty response after a command was denied. (#486)
- **Session cleanup and titles** — Momo automatically cleans up completed worker sessions and one-off sessions. Internal instructions such as `[momo-retry-turn]` no longer appear as conversation titles. (#487)
- **Orchestration settings** — Momo adjusts unsupported reasoning effort levels to prevent `unsupported_level` errors when saving. Settings remain editable if a save fails. (#488)
- **Worktree disk usage** — Momo limits Cargo cache growth while workers run in parallel and reclaims worktree space as soon as a worker retires after its changes merge. (#489)
- **Rust cleanup** — We finished Stage 3 by removing duplicate code and obsolete adapters across seven Rust crates. (#97)

## [0.13.8] - 2026-12-12

작업 중에도 추가 지시를 바로 전달하고, 현재 턴이 끝나면 사용할 모델과 추론 강도를 미리 선택할 수 있습니다.

- **다크·라이트 테마** — 배경부터 팝업까지 여섯 단계의 명암으로 구분하고, 공통 버튼과 채팅 카드에 피치색 강조와 일관된 상태별 색상을 적용했습니다. 컨텍스트 사용량은 링으로 표시하며, 모바일에서 드롭다운은 하단 시트 위에 열립니다. (#465, #466)
- **추가 지시와 모델 전환** — 작업 중 보낸 메시지는 대기열에 쌓이지 않고 진행 중인 턴에 바로 전달됩니다. 모델이나 추론 강도를 바꾸면 현재 턴은 기존 설정으로 마치고, 선택한 설정으로 자동 전환해 대화를 이어갑니다. (#462, #455)
- **봇 할 일** — 작업 보드의 각 항목에서 실시간 토큰 처리 속도(`tok/s`)와 누적 토큰 사용량을 확인할 수 있습니다. (#464)
- **데스크톱과 모바일** — 설정에서 기기를 바꿀 때 이전 기기의 정보가 섞이던 문제를 포함해 26건을 개선했습니다. 확장 입력창, 상하 분할 화면, 좁은 Windows 창의 제목 표시줄 배치를 바로잡고 이미지 확대, 텍스트 선택 막대, 대화상자 포커스 동작을 다듬었습니다. 모바일 웹에서 연결된 기기의 계정을 볼 때 표시되던 오류와 하단 시트에 드롭다운이 가리던 문제도 고쳤습니다. (#449, #450, #452, #453, #454)
- **CLI와 봇 안정성** — Windows에서 Codex CLI 자동 승인 시 샌드박스가 설정되지 않아 시작이 막히던 문제를 고쳤습니다. Antigravity에서 `gh pr`과 `gh issue`로 조회할 수 있고, 명령이 거절돼도 턴이 자동으로 이어집니다. 새 CLI 모델을 자동으로 감지하며, 봇 워커가 완료를 보고한 뒤 턴을 마치면 코디네이터에 다시 알립니다. (#463, #443, #448, #447)
- **Rust 이관** — 세션과 탭 관리, 미리보기, 예약 작업, 기기 연결, 사이드바 프로젝트 관리 등 핵심 서비스를 Rust로 옮겼습니다. 작업 목록을 다시 열 때 간헐적으로 실패하던 문제도 고쳤습니다. (#436, #437, #438, #439, #440, #441, #444, #445, #446, #457, #458, #459, #460, #467, #468, #469)

<!-- en -->

You can send instructions while work is in progress and choose the model and reasoning effort to use when the current turn ends.

- **Dark and light themes** — Six shades distinguish layers from the background to popovers. Shared controls and inline chat cards use peach accents and consistent colors for each status. A ring shows context usage, and mobile dropdowns open above bottom sheets. (#465, #466)
- **Live instructions and model changes** — Messages go straight to the active turn without waiting in the queue. If you change the model or reasoning effort, the current turn finishes with its original settings and the conversation automatically continues with your new selection. (#462, #455)
- **Bot tasks** — Each work board item shows its live token rate (`tok/s`) and total tokens used. (#464)
- **Desktop and mobile** — The 26 improvements include keeping device details separate when switching devices in Settings, fixing layouts for the expanded composer, vertical splits and narrow Windows title bars, and refining image zoom, the text selection bar and dialog focus. We also fixed an error when viewing paired device accounts on the mobile web and made sure bottom sheets no longer cover dropdowns. (#449, #450, #452, #453, #454)
- **CLI and bot reliability** — Codex CLI starts with Auto-approve on Windows even when the sandbox is unconfigured. Antigravity supports read-only `gh pr` and `gh issue` queries and resumes the turn automatically after denying a command. Momo detects new CLI models automatically and notifies the coordinator again when a bot worker finishes its turn after reporting completion. (#463, #443, #448, #447)
- **Rust migration** — Moved more core services to Rust, including session and tab management, Preview, scheduled tasks, device connections and sidebar projects. We also fixed an intermittent failure when reopening the task list. (#436, #437, #438, #439, #440, #441, #444, #445, #446, #457, #458, #459, #460, #467, #468, #469)

## [0.13.7] - 2026-12-12

봇 코디네이터의 조회·승인 오류를 고치고, 컨텍스트 사용량에 가장 최근 모델 호출의 실측값을 표시합니다.

- **봇 코디네이터** — Antigravity에서 Momo 도구가 승인 대기에 걸리거나 외부 쓰기를 거절한 뒤 응답이 끊기던 문제를 고쳤습니다. 읽기 전용 명령 조합, 한글 기기 이름 조회, 현재 대화의 아티팩트 저장과 안전한 워크트리 정리도 허용합니다. (#417)
- **컨텍스트 사용량** — Antigravity의 여러 호출에 걸친 누적 토큰 때문에 사용량이 100%로 고정되던 문제를 고쳤습니다. 컴팩션과 세션 재열기 후에도 현재 사용량을 표시합니다.
- **원격 기기** — 남은 원격 연결 작업 두 가지를 Rust로 옮기고 기존 IPC 포트를 제거했습니다. (#435)

- **Windows와 기기 연결** — 다운로드 폴더가 아직 없는 사용자 프로필에서도 앱이 시작되며, 휴대폰을 연결하면 설정의 기기 목록이 즉시 갱신됩니다.
- **배포 검사** — dev 푸시의 자동 CI를 없애고 필수 Windows 앱 검사를 main 배포에 통합했습니다.

<!-- en -->

Bot coordinators can run their usual queries again, and the context meter shows usage from the most recent model call.

- **Bot coordinators** — Antigravity automatically approves Momo tools and continues responding after it denies an external write. Coordinators can chain read-only queries, look up devices with Korean names, save artifacts for the current conversation, and clean up worktrees safely. (#417)
- **Context usage** — The meter no longer adds tokens across Antigravity calls and gets stuck at 100%. It refreshes after compaction and restores current usage when a session reopens.
- **Remote devices** — Moved the last two remote connection operations to Rust and removed the former IPC port. (#435)
- **Windows and device connections** — The app starts before a new profile has created its Downloads folder, and Settings refreshes the device list when a phone connects.
- **Release checks** — Dev pushes no longer start CI. The required Windows app tests now run on the main release commit.

## [0.13.6] - 2026-12-12

모든 에이전트 백엔드에서 채팅 안의 카드로 응답할 수 있고, 좁은 데스크톱 창에서도 휴대폰과 같은 입력창을 사용할 수 있습니다.

- **인라인 카드** — OMP, Claude Code, Codex, Antigravity, Direct API에서 카드가 도구 목록에 접히지 않고 대화에 표시됩니다. 카드 표시 엔진을 0.17.0으로 올리고 입력 검증, 선택지 필터링, 탭 전환, 아이콘·이미지 표시 등 카드 렌더링과 상호작용 문제 17건을 고쳤습니다. (#383, #384, #391, #392)
- **창과 입력창** — macOS 제목 표시줄에서 신호등 버튼, Momo 이름, 탭을 세로 중앙에 맞췄습니다. 좁은 데스크톱 창과 휴대폰에서 입력창 상태바와 시트가 같은 방식으로 배치되며, 워커 목록은 한 번만 표시됩니다. (#415, #416)
- **봇 홈 채팅** — 다섯 백엔드 모두에서 홈 채팅은 프로젝트 코드 수정을 워커에게 맡기고 진행을 조율합니다. 첫 실행(`first_run`) 안내도 이 역할에 맞췄습니다. (#417)
- **계정과 CLI 도구** — 설정 › 계정에서 같은 공급자의 로그인 방법을 한곳에 모으고 OAuth 공급자 ID 103개의 매핑을 바로잡았습니다. 설정 › 업데이트에서는 선택한 기기의 CLI 도구를 카드 하나에 표시하며, 설치된 OMP를 미설치로 표시하던 오류를 고쳤습니다. (#381, #382)
- **채팅 본문과 선택** — Windows에서 `file:///C:/...` 형식의 마크다운 파일·이미지 링크를 열 때 드라이브 문자 앞에 슬래시가 붙어 파일을 찾지 못하던 문제를 고쳤습니다. 본문 이미지는 별도 행에 정렬하며 같은 이미지를 하단 파일 카드에 다시 표시하지 않습니다. 텍스트를 드래그하면 ‘인용 · 복사 · 새 채팅’이 표시됩니다. (#379, #380, #428, #429)
- **Rust 이관** — Stage 1을 마쳤습니다. Stage 2에서는 핵심 IPC와 프로토콜 처리, 시크릿 저장, 로컬 터미널, 통계, 원격 연결, Autopilot 승인, Preview 페이지 관리를 Rust로 옮겼습니다. Stage 3에서는 크레이트 7개의 중복 로직과 미사용 코드를 1차로 정리했습니다. (#353, #362, #393, #408, #422, #424, #425, #430, #432)

<!-- en -->

You can respond to cards directly in chat on every agent backend and use the mobile composer layout in narrow desktop windows.

- **Inline cards** — OMP, Claude Code, Codex, Antigravity, and Direct API show cards directly in the conversation, including cards delivered through tool groups. We upgraded the card rendering engine to 0.17.0 and fixed 17 rendering and interaction issues, including input validation, choice filtering, tab switching, and icon and image display. (#383, #384, #391, #392)
- **Window and composer layout** — The macOS title bar vertically centers the window controls, Momo name, and tabs. Narrow desktop windows and phones share the same composer status bar and sheet layout, and the worker list appears only once. (#415, #416)
- **Bot home chats** — On all five backends, the home chat delegates project code edits to workers and coordinates their work. The first-run instructions (`first_run`) now reflect that role. (#417)
- **Accounts and CLI tools** — Settings › Accounts groups sign-in methods by provider and correctly maps all 103 OAuth provider IDs. Settings › Updates shows one CLI tools card for the selected device and correctly recognizes an installed OMP. (#381, #382)
- **Chat content and selection** — On Windows, Markdown file and image links such as `file:///C:/...` now open without an extra slash before the drive letter. Images align on their own row and appear only once in a message. Selecting text shows three short actions: Quote, Copy, and New chat. (#379, #380, #428, #429)
- **Rust migration** — Stage 1 is complete. Stage 2 moved core IPC and protocol handling, secret storage, local terminals, statistics, remote connections, Autopilot approvals, and Preview page management to Rust. Stage 3 completed its first pass over seven crates to consolidate duplicate logic and remove unused code. (#353, #362, #393, #408, #422, #424, #425, #430, #432)

## [0.13.5] - 2026-12-11

업데이트 후에도 원격 연결 설정이 유지되고, 워커가 지정한 모델로 시작하며, 같은 공급자의 계정과 사용 한도를 한곳에서 확인할 수 있습니다.

- **원격 연결** — Momo를 종료하거나 업데이트한 뒤 다시 열어도 다른 기기의 연결을 허용하는 설정이 그대로 유지됩니다. (#279)
- **워커 모델** — 오케스트레이션 워커는 선택한 백엔드에서 역할별 워커 풀에 지정한 모델로 시작합니다. (#343)
- **연결된 계정** — Anthropic, OpenAI, Google 등 공급자별로 계정을 모아 보여 주고, 계정마다 `CLI`, `OMP`, `API` 배지를 표시합니다. 한도에 도달하면 같은 공급자에서 해당 모델을 지원하는 계정으로 전환합니다. (#285)
- **계정 추가** — 추천 공급자를 세 열로 배치했습니다. OMP를 선택하면 같은 창에서 공급자 목록을 보고 바로 연결할 수 있습니다. (#284, #291)
- **CLI 도구** — 설정 › 업데이트 및 정보에서 이 컴퓨터와 페어링된 컴퓨터의 도구를 확인할 수 있습니다. 기기별로 도구 하나가 한 줄에 표시되고, OMP에는 고유 심볼을 사용합니다. (#283, #290, #292, #295)
- **채팅 작업함** — 하위 세션 메시지를 처리한 작업함은 해당 메시지 행에 접혀 있습니다. 행을 펼치면 보고와 도구 호출을 함께 볼 수 있습니다. 토큰 사용량 중복 합산, 외부 파일 경로 표시 오류, 개별 도구 오류 때문에 완료된 턴이 실패로 표시되던 문제도 고쳤습니다. (#294, #297)
- **사용량과 입력창** — 사용량 팝오버 오른쪽 계정 카드에서 중복 기록 버튼을 없애고 전원 스위치를 작은 아이콘으로 줄였습니다. 입력창에서 오프라인 제안 일시 중지 안내를 없앴습니다. (#286, #321)
- **봇 할 일** — 검토·병합할 항목부터 작업 중, 대기, 예정 순으로 모아 보여 줍니다. 진행할 항목은 같은 상태 안에서 번호순으로, 완료 항목은 최근에 끝난 순으로 표시합니다. (#323)
- **Rust 이관과 검증** — Stage 1에서 코어·프리뷰·셸·호스트 서비스의 로직을 Rust로 옮겼습니다. 저장된 탭 배치 복원, 공유 모델 대기 집계, MCP 변경 전달, 호스트 알림과 백그라운드 작업 집계를 포함합니다. Windows 재연결 테스트는 화면에 하위 세션이 준비된 뒤 닫기를 검증합니다. (#329, #338, #342, #345)

<!-- en -->

Remote sharing stays enabled across updates, workers start with their assigned models, and accounts and usage limits are grouped by provider.

- **Remote sharing** — Momo remembers whether other devices can connect when you quit, restart, or update the app. (#279)
- **Worker models** — Orchestration workers start with the model assigned to their role’s worker pool for the selected backend. (#343)
- **Connected accounts** — Accounts are grouped by provider, including Anthropic, OpenAI, and Google. Each account shows its `CLI`, `OMP`, or `API` badge. When an account reaches its limit, rotation uses a compatible account from the same provider. (#285)
- **Adding accounts** — Featured providers appear in three columns. Choose OMP to see its providers and connect one directly in the dialog. (#284, #291)
- **CLI tools** — Settings › Updates & about lists tools for this computer and each paired computer. Each tool gets one row per device, and OMP appears with its own symbol. (#283, #290, #292, #295)
- **Chat work details** — Expand a child session’s message to see its report alongside the tools used to handle it. Work cards now count tokens once, show external file paths correctly, and preserve a completed turn’s status when an individual tool fails. (#294, #297)
- **Usage and composer** — The account cards on the right of the usage popover have a small power icon and one fewer history button. The composer no longer shows the notice about suggestions pausing while offline. (#286, #321)
- **Bot items** — Items ready for review or merge appear first, followed by active, waiting, and planned work. Open items are ordered by number within each state. Completed items appear last, most recently finished first. (#323)
- **Rust migration and tests** — Stage 1 moved more core, preview, shell, and host service logic to Rust, including saved tab layout restoration, shared model wait counts, MCP change notifications, host notices, and background work counts. The Windows reconnect test now waits for the page to show the child session is ready before closing it. (#329, #338, #342, #345)

## [0.13.4] - 2026-12-10

모든 에이전트 백엔드에서 컨텍스트 사용량이 실제 값대로 보이고, 봇 홈 채팅과 사이드바 순서가 정리됐으며, 채팅 갱신이 멈추거나 원격 탭이 열리지 않던 문제를 고쳤습니다.

- **컨텍스트 사용량 정확도**: Antigravity, Claude Code, Codex와 Anthropic·OpenAI·OpenRouter·Gemini API 직접 연결 모두에서 실제 컨텍스트 토큰을 추적합니다. 컴팩션 이후 경계를 반영하고, 같은 호출이 두 번 세어지던 문제를 없앴으며, 실측값 앞의 `~` 표시를 뺐습니다.
- **봇 홈 채팅**: 봇에서 "새 채팅"을 누르면 기존 홈 채팅은 그대로 두고 서브 채팅이 추가됩니다. 홈 채팅에는 "<봇 이름> 홈 채팅" 제목이 자동으로 붙고, 서브 채팅의 `⋯` 메뉴에서 "홈 채팅으로 지정"할 수 있습니다.
- **사이드바 순서**: 새로 만든 봇과 세션이 목록 맨 아래(만든 순서)에 추가됩니다.
- **채팅 갱신**: 채팅 상단의 "갱신하는 중..."이 사라지지 않던 문제와 다시 불러올 때 `<momo-bot-note>`가 그대로 보이던 문제를 고쳤습니다.
- **원격 탭 열기**: 다시 시도할 때 `port N is already open` 오류로 탭이 열리지 않던 문제를 고쳤습니다.
- **워커 세션 정리**: 끝났거나 은퇴한 워커 세션의 저장 기록이 남아 쌓이던 문제를 고쳤습니다.
- **입력창 실행 설정**: 실행/권한과 워크플로 버튼을 하나로 합쳤고, 오케스트레이션 역할별 모델 선택이 같은 왼쪽 선에서 시작하며, 실행 설정 팝오버와 휴대폰 시트의 머리 부분을 줄였습니다.
- **리소스 모니터**는 macOS 활성 상태 보기와 같은 기준으로 메모리를 계산합니다. 시스템 메모리 사용량은 항상 Momo 사용량 이상이며, CPU 사용률은 기기 전체 기준 0~100%로 표시합니다. 1,000 MB부터는 1.0 GB로 표시하고, 팝오버가 열려 있는 동안 로컬·원격 기기 수치를 2초마다 갱신합니다.
- **계정 사용량**은 같은 공급자에 계정이 여러 개면 한도를 모두 쓴 계정보다 실제 요청을 처리할 수 있는 활성 계정을 먼저 보여 줍니다.
- **추천 프롬프트**에서 이미 요청했거나 진행 중이거나 끝난 작업을 제외합니다. 기본 봇은 복사할 답장 초안을 `text` 코드 블록에 담습니다.
- **디스크 자동 관리**는 무거운 작업에 필요한 여유 공간을 5~6 GiB로 낮췄습니다. 여유 공간이 12 GiB 미만이면 사용하지 않는 작업 트리의 재생성 가능한 빌드 결과물을 자동 정리합니다.
- **탭 닫기**와 창 레이아웃 조회가 겹칠 때 코어가 중단되던 문제를 고쳤습니다.
- **기타**: macOS 테스트를 안정화했습니다.

<!-- en -->

Context usage now shows the real numbers on every agent backend, Bot Home chats and the sidebar order are tidied up, and stuck chat refreshes and remote tabs that would not open are fixed.

- **Context usage accuracy**: Antigravity, Claude Code, Codex and direct Anthropic, OpenAI, OpenRouter and Gemini API connections all track the real context tokens. The count follows compaction boundaries, no longer counts one call twice, and measured values lose their `~`.
- **Bot Home chats**: "New chat" on a bot keeps the existing home chat and adds a sub-chat. The home chat is titled "<bot name> home chat" automatically, and a sub-chat's `⋯` menu can make it the home chat.
- **Sidebar order**: New bots and sessions are added at the bottom of the list, in creation order.
- **Chat refresh**: "Refreshing…" at the top of a chat no longer stays forever, and a reload no longer shows a raw `<momo-bot-note>`.
- **Opening remote tabs**: A retry no longer fails to open the tab with `port N is already open`.
- **Worker session cleanup**: Finished or retired worker sessions no longer leave their saved records piling up.
- **Composer Run settings**: The Run/permissions and Workflow buttons are one button, every orchestration role's model starts on the same left edge, and the head of the Run settings popover and phone sheet is more compact.
- **Resource monitor** memory figures on macOS now follow Activity Monitor. System memory usage is always at least as high as Momo’s, CPU usage is shown on a 0–100% scale for the whole machine, and 1,000 MB displays as 1.0 GB. Local and remote readings refresh every two seconds while the popover is open.
- **Account usage** now shows the active account that can handle requests ahead of an account that has used its full allowance with the same provider.
- **Prompt suggestions** skip work you already requested, started or finished. Default bots put copyable reply drafts in a `text` code block.
- **Automatic disk care** lowers the free space required for heavy tasks to 5–6 GiB. When free space falls below 12 GiB, Momo clears rebuildable output from idle worktrees.
- **Closing a tab** while Momo reads the window layout no longer crashes the core.
- **Other**: macOS tests are steadier.

## [0.13.3] - 2026-12-10

Claude Code 워커가 백그라운드 작업을 기다리다 30분에 강제 종료되던 문제와 봇 홈 할일목록이 앱 업데이트·재연결 뒤 어긋나던 문제를 고쳤고, Google AI Ultra(Gemini) 로그인과 더 간단한 계정 추가를 더했습니다.

- **Claude Code 워커 대기**: 백그라운드 Bash나 `ScheduleWakeup`을 기다리던 Claude Code 워커가 30분 시점에 `[killed]`로 끊기던 문제를 고쳤습니다.
- **봇 홈 할일목록 동기화**: 앱 업데이트나 재연결 뒤 이미 끝난 항목이 작업 중·예정으로 남거나 두 번 보이던 문제를 고쳤습니다.
- **봇 홈 할일목록 정렬**: 항목을 상태순(확인 필요·작업 중·대기 중·예정·완료)으로, 같은 상태 안에서는 이름순으로 보여 줍니다.
- **Google AI Ultra 로그인**: Google Gemini OAuth(`google-ai-ultra`, omp 19.4.10 이상)로 로그인할 수 있고, 설정의 추천 프로바이더에 Google 카드와 아이콘이 생겼습니다. Gemini API 키는 그 카드 안에서 넣습니다.
- **계정 추가**: 계정 추가 창에서 "분리 보관" 안내와 "기존 로그인 가져오기" 단계를 없애 한 번 고르면 바로 추가됩니다.
- **휴대폰 봇 시트**: 사용량 한도를 사이드바 하단과 같은 모양으로 보여 주고, 작업 중인 할일 목록을 시트 안에 바로 펼쳐 보여 줍니다.
- **휴대폰 모델 선택**: 모델 선택 시트가 목록 길이만큼만 높아지고, 검색 줄 끝에 × 닫기 버튼이 생겼습니다.
- **사고 수준 선택**: 모델·계정·역할 선택기와 예약 실행·에이전트 편집기의 사고 수준 목록에서 "끔"을 뺐습니다. 이전에 "끔"으로 저장된 값은 기본값으로 열립니다.
- **휴대폰 입력창 버튼**: 입력창 앞쪽의 추가·실행·워크플로 버튼 간격을 좁혀 모델 이름이 더 길게 보입니다.
- **기타**: macOS CI의 핵심 경로를 10분 안쪽으로 줄였고(`prepare` 대기, `agent-desktop` 순서, `http.rs`의 150초 대기 제거, 네이티브 빌드 캐시 키 수정), 네이티브(Rust) 전환을 이어 갔습니다.

<!-- en -->

Claude Code workers waiting on background work are no longer killed at 30 minutes, the Bot Home item list stays right after an app update or reconnect, and Google AI Ultra (Gemini) sign-in and a simpler account add arrive.

- **Claude Code worker waits**: A Claude Code worker waiting on a background Bash job or a `ScheduleWakeup` is no longer cut off as `[killed]` at 30 minutes.
- **Bot Home item sync**: After an app update or a reconnect, finished items no longer stay as in progress or upcoming, and no longer show twice.
- **Bot Home item order**: Items are ordered by status (needs review, in progress, waiting, upcoming, done), then by title.
- **Google AI Ultra sign-in**: You can sign in with Google Gemini OAuth (`google-ai-ultra`, omp 19.4.10 or newer), and the featured providers in Settings show a Google card with its icon; the Gemini API key goes inside that card.
- **Adding an account**: The add-account dialog drops the isolation note and the "import existing sign-in" step, so one pick adds the account.
- **Phone bot sheet**: Usage limits look as they do in the sidebar footer, and the items at work show inline in the sheet.
- **Phone model picker**: The model sheet is only as tall as its rows, and its search row ends in a × close button.
- **Thinking level**: The model, account and role pickers and the schedule and agent editors no longer offer Off; a value saved as Off opens on the default.
- **Phone composer buttons**: The add, Run and Workflow buttons at the start of the phone composer sit closer together, so the model name shows longer.
- **Also**: The macOS CI critical path is under 10 minutes (`prepare` drain, `agent-desktop` order, no 150 s wait in `http.rs`, a fixed native build cache key), and the move to native Rust continues.

## [0.13.2] - 2026-12-10

Mobbin 같은 원격 OAuth MCP 서버에 로그인한 뒤에도 `disconnected, 0 tools`로 남던 문제와 macOS에서 로그인 셸의 `PATH`가 뒤로 밀리던 문제를 고쳤고, 사이드바·봇 목록 동기화와 Claude Code 워커 재개 오류를 바로잡았습니다.

- **원격 MCP 로그인**: OAuth 원격 MCP(Mobbin 등)에 로그인하면 이미 열린 Claude Code·Codex·Antigravity 채팅에도 바로 연결되고 토큰이 자동으로 갱신되며, 목록이 실제 연결 상태를 보여 줍니다.
- **macOS `PATH` 순서**: GUI 앱에서 시작한 세션에서 `launchd`의 `/usr/bin`이 로그인 셸(`mise`·Homebrew)의 경로보다 앞에 오던 문제를 고쳤습니다.
- **사이드바 · 봇 목록**: 삭제된 워커 워크트리(`agent-*`)가 사이드바 최상위 폴더로 남던 문제와, 다른 기기나 CLI에서 만든 봇이 이 컴퓨터의 사이드바에 바로 나타나지 않던 문제를 고쳤습니다.
- **Claude Code 워커 재개**: 앱을 다시 시작한 뒤 재개한 Claude Code 워커가 이전 턴의 답을 돌려주고 작업을 하지 않던 문제를 고쳤습니다.
- **채팅 도구 행**: 도구 호출 행의 긴 파일 경로 때문에 채팅 화면 전체가 좌우로 스크롤되던 문제를 고쳤습니다.
- **세션 열기**: Claude Code·Codex 같은 채팅 탭 옆에서 저장된 세션을 열 때 `switch_session` 미지원 오류가 나던 문제를 고쳤습니다.
- **문구 정비**: 오류 메시지와 안내 문구, 도구 설명을 어떤 에이전트를 쓰든 똑같이 읽히도록 다듬었습니다.
- **기타**: Windows Rust 테스트 샤드의 중복 빌드를 없앴고, 네이티브(Rust) 전환을 이어 가며 코드를 줄였습니다.

<!-- en -->

Remote OAuth MCP servers such as Mobbin no longer stay `disconnected, 0 tools` after sign-in, the login shell's `PATH` no longer falls behind launchd's on macOS, and sidebar and bot list sync and Claude Code worker resume are fixed.

- **Remote MCP sign-in**: Signing in to a remote OAuth MCP server (Mobbin and others) reaches Claude Code, Codex and Antigravity chats that are already open, tokens refresh on their own, and the list shows real connections.
- **macOS `PATH` order**: Sessions started from the app no longer put launchd's `/usr/bin` ahead of the login shell's paths (`mise`, Homebrew).
- **Sidebar and bot list**: A deleted worker worktree (`agent-*`) no longer stays as a top-level sidebar folder, and a bot made on another device or from the CLI shows in this computer's sidebar right away.
- **Claude Code worker resume**: A Claude Code worker resumed after an app restart no longer returns the previous turn's answer without doing the work.
- **Chat tool rows**: A long file path in a tool call row no longer makes the whole chat scroll sideways.
- **Opening sessions**: Opening a saved session beside a Claude Code or Codex chat tab no longer fails with an unsupported `switch_session` error.
- **Wording**: Error messages, hints and tool descriptions now read the same whichever agent you use.
- **Also**: Windows Rust test shards no longer build twice, and the move to native Rust continues with less code.

## [0.13.1] - 2026-12-09

Claude Code·Codex·Antigravity·Direct API 탭에서도 Mobbin 같은 원격 OAuth MCP 서버를 추가·로그인해 쓸 수 있게 되었고, 봇 채팅의 질문을 채팅 위 카드에서 하나씩 답할 수 있으며, 워커 정체 알림 오탐과 기기 간 사이드바 세션 불일치를 근본 수정했습니다.

- **비OMP 백엔드의 MCP**: Antigravity·Claude Code·Codex·Direct API 탭에서 원격 OAuth MCP 서버(Mobbin 등)를 추가하고 로그인할 수 있고, 사용자가 omp에 설치·로그인한 MCP 서버의 도구를 Claude Code·Antigravity·Codex 세션에서도 씁니다.
- **봇 질문 카드**: 봇 홈의 `확인할 것`이 한 줄로 접힌 목록이 되고, 봇 채팅의 질문은 입력창 위 카드에서 하나씩 답합니다.
- **워커 · 메일 안정성**: 빌드·테스트 중인 자식 프로세스가 있거나 무거운 슬롯을 잡은 조용한 워커에는 정체 알림을 띄우지 않고, `NO_REPLY` 뒤 백그라운드 `momo-mail` 응답과 깨움 행이 실시간·다시 불러오기 모두에서 순서와 경계를 지킵니다. `momo_session_open`이 역할 풀을 건너뛰고 모델을 직접 지정하면 경고합니다.
- **기기 간 사이드바**: 다른 기기에서 `이 기기에는 아직 세션이 없어요.`가 뜨거나 제거된 프로젝트의 실행 중 봇 워커가 빠지던 문제를 고쳤습니다.
- **기타**: 창 알림(멈춤·충돌·트레이로 닫기 안내)을 네이티브 셸이 직접 처리하고, Rust 코어를 7개 크레이트로 나눠 빌드 산출물을 줄였으며, 릴리즈 파이프라인과 Linux·Node 테스트 플레이크를 정리했습니다.

<!-- en -->

Claude Code, Codex, Antigravity and Direct API tabs can now add and sign in to remote OAuth MCP servers such as Mobbin, a bot chat's questions are answered one at a time in a card above the composer, and false worker stall notices and sidebar session mismatches between devices are fixed at the root.

- **MCP on non-OMP backends**: Antigravity, Claude Code, Codex and Direct API tabs add and sign in to remote OAuth MCP servers (Mobbin and others), and Claude Code, Antigravity and Codex sessions get the tools of the MCP servers the person installed and signed in to in omp.
- **Bot questions card**: A bot home's `needs you` list folds to one line each, and a bot chat's questions are answered one at a time in a card above the composer.
- **Worker and mail reliability**: A silent worker whose child process still builds or tests, or that holds a heavy slot, no longer gets a stall notice; background `momo-mail` replies and wakes after `NO_REPLY` keep their order and boundaries live and after a reload; `momo_session_open` warns when it bypasses the role pool with a raw model id.
- **Sidebar across devices**: Another device no longer shows `No sessions on this device yet.` by mistake, and a removed project's running bot workers stay listed.
- **Also**: The native shell handles window notices (hang, crash, close-to-tray) itself, the Rust core is split into seven crates for much smaller build output, and the release pipeline and Linux and Node test flakes are cleaned up.

## [0.13.0] - 2026-12-09

비OMP 백엔드에서도 컨텍스트 사용량·호스트 도구·봇 둘러보기를 쓸 수 있게 되었고, 워커가 계정 한도 여유와 실행 부하를 따져 모델에 자동 분배되며, 원격 봇 세션 열기와 사이드바·탭바의 세션 표시 문제를 근본 수정했습니다.

- **비OMP 백엔드 지원 확대**: Claude Code·Codex 등 비OMP 탭에서도 컨텍스트 사용량 팝오버와 세부 내역(`get_context_inspect`·`get_context_report`)을 볼 수 있고, 호스트 내장 도구(`terminal_read`·`visualize`)와 봇의 읽기 전용 둘러보기가 동작합니다.
- **워커 스마트 자동 분배**: 오케스트레이션 워커 풀이 모델별 한도 여유, 실행 중인 워커 수, 작업 성격을 함께 따져 워커를 나눠 배정하며, 한도 순환 모드에서 역할 풀 모델이 다시 차례대로 돌아갑니다.
- **봇 홈 개선**: 실행 중인 백그라운드 터미널·감시 작업을 실시간으로 보여 주고, 중복된 `워커` 섹션을 `할일목록` 하나로 합쳤으며, 루틴이 없으면 숨기고 정체성(`SOUL.md`·`MEMORY`)을 한 줄로 줄였습니다. 도구 활동의 파일 경로도 짧게 표시합니다.
- **원격 · 세션 안정성**: 원격 봇 세션이 열리지 않거나 `momo_session_open`이 3분간 멈추던 문제, Windows 원격 세션이 `갱신하는 중…`에서 멈추던 문제, 기기마다 사이드바 세션 목록이 다르거나 실행 중 세션이 빠지던 문제, 열지 않은 봇 워커 탭이 상단 탭바에 생기던 문제를 고쳤습니다. 이미 열린 봇 홈은 바로 포커스됩니다.
- **기타**: 워커가 `momo_report done` 없이 유휴 상태로 끝날 때 오프너 알림이 누락되던 문제(`#168`), 루틴 턴 안에서 `momo_schedule cancel`이 자기 턴을 중단하던 문제와 중복 중단 로그를 고쳤고, 원격 호스트 서비스의 탭 이벤트·읽기 응답을 Rust 코어로 옮겼으며, 릴리즈 파이프라인을 10분 이내로 줄였습니다.

<!-- en -->

Non-OMP backends now get the context usage view, host tools and a bot's Look around, workers are spread across models by quota headroom and running load, and opening remote bot sessions and the sidebar and tab strip session views are fixed at the root.

- **Wider non-OMP support**: Claude Code, Codex and other non-OMP tabs show the context usage popover and its breakdown (`get_context_inspect`, `get_context_report`), and run the host tools (`terminal_read`, `visualize`) and a bot's read-only Look around.
- **Smart worker distribution**: The orchestration worker pool weighs each model's quota headroom, its running workers and the task's nature when it assigns a worker, and role pool models take turns again in quota rotation.
- **Bot home**: Live background terminals and watches show at the bottom, the duplicate `Workers` section is folded into one items list, empty Routines hide, Identity (`SOUL.md`, `MEMORY`) fits on one line, and tool activity shows shorter file paths.
- **Remote and session reliability**: Remote bot sessions open again and `momo_session_open` no longer blocks for three minutes; a Windows remote session no longer stays on `Updating…`; the sidebar shows the same sessions on every device and never drops a running one; bot worker tabs nobody opened stay off the top strip; an open bot Home is focused at once.
- **Also**: Every silent idle turn end of a worker without `momo_report done` now notifies its opener (`#168`); `momo_schedule cancel` inside a routine turn no longer aborts that turn and logs one stop, the remote host's tab events and read answers moved into the Rust core, and the release pipeline runs in under ten minutes.

## [0.12.0] - 2026-12-08

계정 자동 순환을 상시 켜고 한도 소진 시 모든 백엔드에서 다른 계정으로 넘겨 턴을 이어가며, 봇 워커를 이 컴퓨터 자원에 맞춰 자동 배정하고, 비OMP CLI 세션이 응답 없이 멈춰 있던 문제를 근본 수정했습니다.

- **계정 자동 순환 · 한도 소진 시 턴 재개**: 계정 순환이 항상 켜지며 설정에서 `한도 순환`(기본)과 `소진 순환` 두 방식 중 고를 수 있습니다. 한 계정의 한도가 소진되면 Claude Code·Codex·Antigravity·Direct API 등 모든 백엔드에서 다른 계정으로 자동 전환해 끊긴 턴을 이어갑니다. 수동 계정 선택 바는 제거했습니다.
- **봇 · 워커 자동 스케줄링과 자원 보호**: 이 컴퓨터의 워커 예산을 넘는 세션 열기는 공정 큐에서 기다렸다가 자리가 나면 스스로 시작하고, 완료 알림을 묶어 전달하며 호스트 요약을 봇에 보여 줍니다. RAM 기준 무거운 작업 슬롯 제한, cargo 빌드 자동 직렬화, 메모리 워치독, 끝난 워커 회수로 메모리 부족을 막습니다. 봇 홈을 로컬·원격 공통으로 중앙화했고, 페어링된 봇끼리의 메시징(`bot:이름@기기`)과 빈 `오류` 배너를 고쳤습니다.
- **비OMP 세션 안정성**: Claude Code가 백그라운드 작업 뒤 다시 답할 때 탭이 영원히 실행 중으로 남던 좀비 세션을 고치고, 잃어버리거나 멈춘 턴을 끝내는 정체 워치독과 30분간 진척 없는 워커를 여는 쪽에 알리는 기능을 추가했습니다. 비OMP 탭에도 호스트 명령, 답변 언어·프로필, 승인, 사이드 메시지(aside)를 지원합니다.
- **기타**: 페어링된 기기의 탭을 모두 Rust 코어에서 실행하도록 이관(R-D 컷오버)했고, 채팅 카드 구성 요소로 Badge·Progress·Stat·Table·Code·Callout을 추가했습니다. 탭 바의 ×가 진행 중 작업을 숨기거나 삭제된 세션이 남거나 한 세션이 탭 두 개로 열리던 문제를 고쳤습니다.

<!-- en -->

Account rotation is now always on and moves an exhausted turn to another account on every backend, bot workers are scheduled automatically to fit this computer's resources, and non-OMP CLI sessions no longer hang as zombies.

- **Automatic account rotation & turn resume on exhausted quota**: Rotation is always on, with two modes in Settings: `quota` (default) and `drain`. When an account runs out, Claude Code, Codex, Antigravity and direct API tabs switch to another account and resume the cut-off turn. The manual account picker bar is gone.
- **Automatic worker scheduling & resource guard**: A session opened beyond this computer's worker budget waits in a fair queue and starts by itself when a slot frees; completion wakes are batched and bots see a host digest. A RAM-based heavy slot cap, automatic cargo serialization, a memory watchdog and hibernation of finished workers prevent out-of-memory stalls. Bot home is centralized across local and paired computers, and messaging a paired bot (`bot:name@device`) and the empty `Error` banner are fixed.
- **Non-OMP session reliability**: A Claude Code tab no longer stays running forever after a reply that follows a background task; a stall watchdog ends lost or stalled turns, and an opener hears when its worker shows no step for 30 minutes. Non-OMP tabs now get host commands, reply language and profile, approvals and asides.
- **Also**: Every paired device tab now runs in the Rust core (R-D cutover), and the chat card catalog gains Badge, Progress, Stat, Table, Code and Callout. The tab strip's × no longer hides live work, deleted sessions leave the strip, and a session opens in one tab only.

## [0.11.0] - 2026-12-07

전 제공자의 사용량 새로고침과 로그인 안정성을 근본적으로 끌어올리고, 비OMP Autopilot·오케스트레이션 역할 풀 자동 분산·Rust 단일 이벤트 드레인·모바일 통합 작업 시트와 20라운드 채팅 UI 정밀 개선을 반영했습니다.

- **사용량 새로고침 · 로그인 만료 오탐 근본 제거**: 모든 제공자(Claude Code · Codex · Antigravity · OMP/Direct API)에 직전 정상 스냅샷 유지(Stale-While-Revalidate), 계정별 single-flight 요청 병합, `Retry-After` 존중 및 지터 지수 백오프를 적용했습니다. Codex OAuth(`codex_oauth.rs`) 10분 선제 갱신·교차 프로세스 파일 락·회전 토큰 복구를 추가하고, Claude Code·Antigravity의 401/403·키체인 잠금·네트워크 일시 오류로 인한 거짓 `로그인 만료`를 차단했으며, 외부 CLI 재로그인 시 자동 회복되도록 보강했습니다.
- **비OMP Autopilot · 오케스트레이션 자동 분산 · 봇 실시간 표시**: Antigravity·Claude Code·Codex·Direct API에서도 OMP `gui-bridge` 없이 네이티브 Autopilot이 동작하며, 시작 실패 시 고아 워크트리·탭을 자동 롤백합니다. `momo_session_open`에서 `model`을 생략해도 설정된 `워커` 오케스트레이션 풀로 자동 순환 배정되며, 원격 기기 봇 사이드바 작업 중(🟡) 표시와 봇 홈 진행 중 항목 2행 실시간 도구·활동·모델명 표시를 복구했습니다. 봇 아바타(`BotAvatar`/`BotFace`)에 눈 깜빡임·시선 스캔·호버·상태별 순수 CSS 마이크로 애니메이션을 추가했습니다.
- **채팅 · 모바일 · 계정/사용량 UI 전면 다듬기**: 모바일 `WorkRail`의 이중 진입점(플로팅 보드 카드 + 봇 바텀 시트)을 단일 바 → 단일 통합 바텀 시트로 통합하고 긴 바텀 시트 스크롤 클리핑을 수정했습니다. 설정 계정 목록에서 `"분리 보관"`·`"분리된 CLI 홈"` 등 내부 저장 방식 문구를 제거하고 2열 정렬 사용량 그리드로 정보 밀도를 높였습니다. 다중 이미지 라이트박스에 카톡 스타일 하단 썸네일 스트립과 한 손가락 스와이프를 추가하고, 20라운드에 걸쳐 `<html lang>` 한글 행간·어절 줄바꿈(`keep-all`), 미리보기 없는 파일의 컴팩트 1행 다중 칩화·확장자 보존 말줄임, diff 풀폭 띠, 코드/출력 양쪽 페이드, 인용구·에러 카드·점프 버튼·터치 타깃 캐스케이드를 전면 교정했습니다.
- **Rust Phase F 코어 이관 · CEF 완전 제거 · 안정성**: `momo-core` 단일 이벤트 드레인(C5 컷오버 + 데스크톱 `answer fence`)을 완료하고 Node `EventBatcher`/`message-update-slim`/`subagent-frames`를 제거했으며, 원격 `RemoteTab` 상태기계(R-D 1단계)를 Rust로 이관했습니다. CEF 호스트 잔여물과 데드 코드·중복 UI 셸을 대거 정리해 32.5K LOC 이상 감축했고, 복수 `NO_REPLY` 블록 노출(`NO_REPLY\nNO_REPLY`), Vitest `momo-core` 프로필 저널 누출(`momo-b2a-b5-*`), CI 플레이크 4건을 근본 수정했습니다.

<!-- en -->

Hardened usage refresh and OAuth sign-in reliability across every provider, added native non-OMP Autopilot and automatic worker-pool orchestration, cut over to the Rust core single event drain, unified the mobile work sheet, and shipped 20 rounds of chat UI polish.

- **Resilient usage refresh & zero false sign-in expiry**: Added Last-Known-Good (stale-while-revalidate) snapshots, per-account single-flight coalescing, `Retry-After` support, and jittered exponential backoff across Claude Code, Codex, Antigravity, and OMP/Direct API. Implemented native Codex OAuth (`codex_oauth.rs`) with 10-minute proactive refresh, cross-process file locks, and external rotation recovery; eliminated false `Sign-in expired` errors from transient 401/403, Keychain locks, or network blips; and auto-cleared stale auth failures after external CLI re-login.
- **Non-OMP Autopilot, auto worker-pool orchestration & live bot indicators**: Enabled native Autopilot on Antigravity, Claude Code, Codex, and Direct API without OMP's `gui-bridge`, with automatic orphan worktree/tab rollback on start failure. Omitting `model` in `momo_session_open` now distributes across the configured `worker` orchestration pool automatically. Restored remote bot sidebar working arcs (🟡) and live 2-line tool activity + model names on Bot Home, and added pure-CSS micro-animations (blinking, reading scan, hover, paused breathing) to `BotAvatar`/`BotFace`.
- **Chat, mobile & accounts/usage UI polish**: Unified the split mobile `WorkRail` entry points into a single bar opening one integrated bottom sheet and fixed tall sheet scroll clipping. Removed internal storage labels (`Isolated`, `Isolated CLI home`) from Settings › Accounts and compacted account usage into an aligned 2-column grid. Added a bottom thumbnail strip and 1-finger swipe to the multi-image lightbox, and completed 20 rounds of chat polish including live `<html lang>` sync for Korean typography (`keep-all`), compact multi-per-row chips with extension-preserving truncation for non-preview files, full-width diff bands, dual-edge scroll fades, quote/error-card alignment, and touch-target cascade fixes.
- **Rust Phase F core cutover, CEF removal & reliability**: Completed the Rust `momo-core` single event drain cutover (C5 + desktop answer fence), deleted Node's `EventBatcher`/`message-update-slim`/`subagent-frames`, and ported the `RemoteTab` state machine (R-D step 1) to Rust. Removed remaining CEF host artifacts, dead code, and duplicated renderer shells (>32.5K net LOC reduced), and fixed multi-block `NO_REPLY` leaks, Vitest `momo-core` profile journal leaks (`momo-b2a-b5-*`), and 4 CI test flakes.

## [0.10.0] - 2026-12-07

비OMP 백엔드의 재시작 이어받기·워커 자동 정리·OAuth 안정성을 대폭 보강하고, 멀티 호스트 리소스 팝오버·턴 메타(모델·추론 강도·토큰)·봇 홈 실시간 항목 표시를 추가했습니다.

- **봇 홈·채팅·모바일 UI 다듬기**: 완료된 턴 하단에 사용 모델명·실제 적용된 추론 강도(`auto` 해석 결과 포함)·턴 합산 토큰(`↑in ↓out 캐시`)을 표시합니다. 봇 홈 `항목` 목록은 `작업 중 → 대기 → 완료` 순으로 정렬하고, 진행 중인 항목을 경과 시간·실시간 활동·호버 액션(`↗` `■`)과 병합 대기 배지로 2행 표시하며, 완료 항목은 최근 3건과 `+더보기` 접힘 목록으로 정리했습니다. 우측 패널이나 모바일 레일이 이미 워커를 보여줄 때 컴포저 위 중복 워커 행을 숨기고, 에이전트가 연 백그라운드 워커는 데스크톱 상단 탭 바에 쌓이지 않도록 정리했습니다. 대기 상태의 `WorkRail`은 완전히 접혀 `0px`가 되며, 모바일 헤더의 중복 제목을 제거했습니다.
- **멀티 호스트 리소스 팝오버**: 상태 표시줄의 기기 표시를 간결한 `[아이콘] ● 1/2` 형태로 압축하고, 클릭 시 연결된 모든 컴퓨터의 CPU·RAM·Momo 사용량과 1px 헤어라인 바를 한눈에 보여주는 통합 리소스 팝오버를 제공합니다.
- **비OMP 오케스트레이션·재시작·OAuth·워커 자동 정리**: 앱 재시작 시 Antigravity·Claude Code·Codex·Direct API 세션도 중단된 작업을 이어받을 수 있게 복구했고, 재시작 후 메일 시간순 복원과 `Deleted`/`Closed` 영수증 스팸 숨김을 수정했습니다. Claude Code 회전형 OAuth 리프레시 토큰에 계정별 락·원자적 저장·스트림 복구를 적용하고 Antigravity 오탐 로그인 만료를 방지했습니다. 병합 완료된 워크트리에 `node_modules`·`target` 같은 재생성 가능한 캐시만 남아 있을 때도 안전하게 자동 정리(`.env` 보존)하며, `momo_report` 없이 끝난 워커도 부모 코디네이터를 자동으로 깨우도록 보강했습니다.
- **`NO_REPLY` 잔여 누수 차단·테스트 격리·릴리즈 고속화**: `stopReason` 누락·멀티 청크·마크다운 장식 `NO_REPLY` 경로까지 완전히 숨기고, Rust 코어 테스트가 실제 사용자 사이드바에 유령 세션을 남기지 않도록 프로필·저널 경로를 테스트 전용 임시 디렉터리로 격리했습니다. macOS 체크 병렬화와 캐시 정비로 릴리즈 파이프라인 속도를 개선했습니다.

<!-- en -->

Hardened non-OMP relaunch continuation, automatic worktree cleanup, and OAuth refresh stability, while adding a multi-host Resources popover, per-turn model/thinking/token metadata, and live 2-line Bot Home items.

- **Bot Home, chat & mobile UI polish**: Settled turns now show the model display name, resolved thinking level (including `auto`-selected effort), and summed turn token usage (`↑in ↓out cache`) in the turn footer. Bot Home items sort as `Working → Waiting → Done`, render active items in 2 live lines (elapsed clock, live tool activity, hover open/stop, and review/merge badge), and show the latest 3 completed items with an expandable `+more` drawer. Hid duplicate composer worker rows when the right panel or mobile rail already shows them, excluded agent-opened background workers from the top desktop tab strip, collapsed idle `WorkRail` to `0px`, and removed duplicate mobile header titles.
- **Multi-host Resources popover**: Compacted the status bar machine indicator to `[icon] ● 1/2` and replaced the popover with a unified multi-computer CPU/RAM/Momo view with 1px hairline meters.
- **Non-OMP orchestration, relaunch, OAuth & worker cleanup**: Enabled relaunch continuation for Antigravity, Claude Code, Codex, and Direct API sessions, fixed chronological mail restoration after restarts, and hid `Deleted`/`Closed` receipt noise. Added per-account locking, atomic writes, and stream recovery for rotating Claude Code OAuth refresh tokens while preventing false-positive Antigravity sign-in expiry. Auto-retire now safely removes merged worktrees containing only regenerable caches (`node_modules`, `target`, etc., preserving `.env`), and parent coordinators automatically wake when a child finishes idle without calling `momo_report`.
- **Quiet `NO_REPLY`, test isolation & faster releases**: Closed remaining bare `NO_REPLY` leak paths (empty `stopReason`, multi-chunk blocks, markdown-wrapped text), isolated Rust core tests from real user profile/journal directories so `cargo test` never leaks ghost sessions into the sidebar, and sped up the release pipeline with cache fixes and parallel macOS checks.

## [0.9.0] - 2026-12-07

작업 화면을 우측 패널·컴포저 레일·모바일 시트로 전면 리디자인하고, 자동 리소스 관리·기준 브라우저·GitHub 고속 감지를 모든 백엔드로 확장했습니다.

- **작업 화면 5.2 전면 리디자인**: 중복되던 `WorkBoard` 우측 컬럼과 하단 작업 바를 없애고, 넓은 창(1200px 이상)에서는 우측 패널이 기본으로 열립니다. 프로젝트 세션 첫 탭으로 **작업(`work`) 요약 탭**(워크트리 · 할 일 · 변경 파일 · 검사 영수증 · 실행 중 포트)을 추가했고, **봇 홈 패널**은 확인 필요 질문 바로 응답 · 워커 병합/열기/중지 · 항목 · 루틴 · 정체성으로 재정비했습니다. 좁은 창(720px)에서는 컴포저 첫 줄의 32px `WorkRail`로, 모바일(390px)에서는 한 줄 요약 바와 바텀 시트로 이어지며, 채팅 작업 카드는 상자 대신 간결한 줄 형태로 다듬었습니다.
- **자동 리소스 관리·기준 브라우저 전 백엔드 확장**: Claude Code와 Codex 탭도 유휴 절전(`idle_release`) 대상에 포함하고, Antigravity(`agy acp`)·Codex의 `momo mcp` 자식이 절전을 막지 않도록 수정했습니다. Codex exec/app-server의 에이전트 메모리 집계와 탭 종료 시 손자 프로세스 정리(`MOMO_SESSION_TAG`)를 복구했습니다. 설정의 브라우저 자동인식·기준 브라우저를 비OMP(Antigravity · Claude Code · Codex · Direct API) 탭에서도 바로 사용할 수 있게 연결했습니다.
- **봇·탭·사이드바·컴포저 다듬기**: 상단 탭 바에 봇 홈 채팅이 `홈 채팅` 대신 실제 봇 이름(`모모`, `유유` 등 원격 기기 봇 포함)으로 표시됩니다. 사이드바 봇 행에서 불필요한 상대 시간 표시를 제거하고, 드래그 앤 드롭 순서 변경 시 드롭 직후 오클릭 방지와 오프라인/숨김 봇 순서 보존을 보강했습니다. 원격 기기 봇의 위임 워커가 실행 중일 때 봇 행의 작업 중 아크가 실시간 동기화되도록 수정하고, 컴포저 모델 칩의 중복 계정명 표시를 제거했습니다.
- **`NO_REPLY` 완전 숨김·고속 GitHub 이벤트 감지·CI 간소화**: 도구 호출 턴과 Antigravity ACP 등 모든 백엔드에서 단독 `NO_REPLY`가 채팅에 남지 않도록 고치고, 봇 홈 채팅이 오너와 소통하는 오케스트레이터로 동작하도록 규칙을 강화했습니다. GitHub 이벤트 스케줄에 `ETag`(`If-None-Match`) 조건부 요청과 30초(CI)/60초(일반) 고속 폴링을 적용했고, `dev` 푸시 CI를 경량 검증(`static` · `build`)으로 단순화했으며 네이티브 빌드 `include_str!`/`include_bytes!` fingerprint 누락 정적 검사를 추가했습니다.

<!-- en -->

Redesigned the work surface across the side panel, composer rail, and mobile sheet, and extended automatic resource management, default browser wiring, and fast GitHub event polling to every backend.

- **5.2 work surface redesign**: Removed the duplicate docked `WorkBoard` column and bottom work bars; wide windows (1200px+) now open the right side panel by default. Added a **Work** summary tab for project sessions (worktree, todos, changed files, check receipts, running ports) and rebuilt **Bot Home** with inline quick replies, worker Merge/Open/Stop actions, items, routines, and identity. Narrow windows (720px) fold the same summary into a 32px composer `WorkRail`, phones (390px) open it as a bottom sheet, and in-chat work cards render as clean lines instead of boxes.
- **Automatic resource management & default browser on all backends**: Enabled idle hibernation (`idle_release`) for Claude Code and Codex tabs, ignored Momo's own `momo mcp` child when checking Antigravity/Codex idleness, restored Codex agent memory accounting, and preserved `MOMO_SESSION_TAG` so closing tabs cleans up grandchild processes. Wired Settings' auto-detected/default browser into non-OMP tabs (Antigravity, Claude Code, Codex, Direct API).
- **Bot tabs, sidebar, remote sync & composer polish**: Bot home tabs now display the bot's name (including paired-device bots) instead of a generic "Home chat". Removed relative timestamps from sidebar bot rows, prevented accidental clicks right after drag-reordering, and preserved the order of hidden/offline bots. Synced remote bot working arcs with delegated workers via host session lists, and removed redundant account emails from the composer model chip.
- **Quiet `NO_REPLY`, fast GitHub event polling & CI**: Hid bare `NO_REPLY` across tool turns and all backends, reinforced the bot home chat orchestrator role, upgraded GitHub event schedules to `ETag` (`If-None-Match`) conditional requests with 30s CI / 60s general polling, simplified `dev` push CI to lightweight `static` + `build`, and added a static test catching missing `include_str!`/`include_bytes!` native build fingerprint entries.

## [0.8.1] - 2026-12-06

봇 간 공유 서버 격리와 사이드바·오케스트레이션·상단바 UI 다듬기를 반영하고, 완료된 워커 세션과 빈 응답 정리를 안정화했습니다.

- **봇 격리·워커 정리**: Antigravity ACP와 Codex 공유 서버 키를 세션·작업 폴더·`MOMO_SESSION_LEASE` 단위로 격리해 여러 봇이 동시에 일할 때 워크스페이스와 MCP 리스가 섞이던 문제를 수정했습니다. 워크트리 자동 정리 시 저장된 워커 세션도 함께 삭제해 `폴더 없음` 좀비 행이 남지 않도록 했습니다.
- **사이드바·원격 기기·봇 상태**: 사이드바 봇 목록을 드래그 앤 드롭으로 정렬할 수 있습니다. Windows와 원격 기기 경로 비교를 정규화해 봇의 작업 중 표시가 모든 기기에서 정확히 나타나도록 고쳤고, 원격 기기 세션 우클릭 메뉴의 닫기·삭제 동작을 복구했습니다.
- **채팅·컴포저·오케스트레이션·상단바**: 봇 채팅을 포함한 모든 채팅에서 빈 `NO_REPLY` 응답을 숨기고, 하단 작업 영역에 활성 루틴과 백그라운드 작업 상태를 한 줄로 표시합니다. 컴포저 대기열의 중복 서브헤더를 제거하고, 오케스트레이션 역할 모델 행을 한 줄로 압축했으며, macOS 상단바 여백과 앱 이름 정렬을 다듬었습니다.
- **빌드·안정성**: Rust 릴리즈 프로필을 병렬 thin LTO로 전환해 빌드 시간을 줄였고, Windows CI 테스트의 일시적 타이밍 플레이크를 수정했습니다.

<!-- en -->

Isolated shared backend servers per bot session, polished sidebar, orchestration, and titlebar layouts, and tightened worker cleanup and quiet-turn filtering.

- **Bot isolation & worker cleanup**: Scoped shared Antigravity ACP and Codex server keys by session, working directory, and `MOMO_SESSION_LEASE` so concurrent bots never leak workspaces or MCP leases. Auto-retire now deletes the saved worker session alongside cleaned worktrees so `No folder` zombie rows are not left behind.
- **Sidebar, remote devices & bot activity**: Added drag-and-drop reordering for bots in the sidebar. Normalized Windows and remote path matching so bot working indicators appear reliably across paired devices, and restored Close/Delete actions in remote device session context menus.
- **Chat, composer, orchestration & titlebar**: Hid bare `NO_REPLY` messages in all chats including bot chats, and added a 1-line summary for active routines and unlisted background work. Removed the duplicate composer queue sub-header, compressed orchestration role model rows into a compact single line, and aligned macOS titlebar spacing and pill sizing.
- **Build & reliability**: Switched Rust release profiles to parallel thin LTO for faster builds and fixed a Windows runner timing flake in quota contention tests.

## [0.8.0] - 2026-12-06

앱 업데이터와 공유 서버 멀티플렉싱을 Rust 네이티브로 전환하고, 오케스트레이션과 데스크톱·모바일 채팅 UI를 대폭 개선했습니다.

- **네이티브 업데이터·공유 서버·리소스 관리**: Windows NSIS 설치와 macOS 번들 스왑, 업데이트 상태·스케줄러를 `tauri-shell`과 `momo-core` Rust로 전면 이관했습니다. Codex `app-server`와 Antigravity `agy acp` 공유 서버 멀티플렉싱 풀을 도입해 여러 세션이 하나의 백엔드 프로세스를 공유하고, 에이전트 빌드 병렬도(`CARGO_BUILD_JOBS`) 조절 및 유휴 네이티브 워커 정리로 시스템 부하를 낮췄습니다.
- **오케스트레이션·계정 안정성**: 역할별 다중 모델 풀, `design` 역할, 미지정 역할의 부모 세션 모델 상속, 제공자별 그룹화 모델 선택기와 `auto` 추론 강도를 통합했습니다. `momo_app`을 신규 오케스트레이션 액션으로 교체하고 레거시 OMP `models.set_role`을 제거했습니다. 인증이 만료된 Claude Code 계정은 `로그인 만료` 배지로 표시하고 코디네이터·워커·예약 라우팅에서 자동 제외하며, `momo_session_open`에 전달한 `provider/model`이 해당 제공자 백엔드로 정확히 열리도록 수정했습니다.
- **채팅·컴포저·모바일 UI 개선**: 입력창 위 후속 메시지 대기열 트레이, 컨텍스트 사용량 링 아이콘, 첨부 이미지 번호 표시, 인라인 로컬 이미지 라이트박스(확대/이동/캐러셀)와 GitHub 콜아웃 5종을 추가했습니다. 에이전트 간 메시지(`momo-mail` / `momo-agent-message`)는 1줄 접힘 행으로 정리하고, 모바일 2단 사이드바 드로어, 1줄 사용량 요약 바, 단순화된 봇 설정·봇 홈 작업 요약, 과도한 파일 카드 자동 생성 제한을 적용했습니다.
- **워크트리·세션·권한**: `.momo/worktree-setup` 승인 다이얼로그를 제거해 자동 실행되도록 하고, 완료·일회성 워커 세션 자동 정리 및 네이티브 세션 삭제(`delete: true`)·저널 세션 조회(`momo-journal:*`)·원격 워크트리 그룹화 버그를 수정했습니다. macOS 전용 기기 권한 확인 및 사전 승인 설정 페이지를 추가했습니다.

<!-- en -->

App updates and shared backend multiplexing now run natively in Rust, alongside major orchestration upgrades and desktop/mobile chat UI improvements.

- **Native updater, shared servers & resource management**: Moved Windows NSIS install, macOS bundle swap, and update status/scheduling into Rust (`tauri-shell` and `momo-core`). Added shared multiplexing pools for Codex `app-server` and Antigravity `agy acp` so concurrent sessions share one backend process, plus agent build parallelism throttling (`CARGO_BUILD_JOBS`) and idle native worker cleanup.
- **Orchestration & account reliability**: Unified provider-grouped model pickers and `auto` thinking level, added the `design` role, per-role multi-model pools, and parent model inheritance for unassigned roles, and replaced legacy `models.set_role` with new `momo_app` orchestration actions. Expired Claude Code accounts now display a `로그인 만료` (sign-in expired) badge and are skipped during coordinator/worker/schedule routing; `momo_session_open` now maps `provider/model` cleanly to the matching provider backend.
- **Chat, composer & mobile UI**: Added a docked follow-up queue tray above the composer, an Orca-style context usage ring icon, numbered attached images, inline local image rendering with a pan/zoom/carousel lightbox, and five GitHub callouts. Collapsed agent-to-agent messages (`momo-mail` / `momo-agent-message`) into 1-line expandable rows, introduced a 2-column mobile sidebar drawer and compact 1-line usage bar, simplified Bot Settings and Bot Home status summaries, and reduced noisy auto-generated file cards.
- **Worktrees, sessions & permissions**: Removed the `.momo/worktree-setup` approval dialog so setup hooks run automatically, auto-retired completed/throwaway agent worker sessions, and fixed native session deletion (`delete: true`), stored `momo-journal:*` discovery, and remote worktree grouping. Added a macOS-only device permissions status and pre-approval settings page.

## [0.7.10] - 2026-12-06

다섯 런타임 모두에서 봇에 일을 맡기고, 등록한 계정으로 예약을 실행하고, 예약한 대화에서 작업을 이어갈 수 있습니다.

- Antigravity, Claude Code, Codex CLI, 직접 API, OMP 세션에서 실제 `HOME`·`USERPROFILE`을 사용합니다. 계정을 바꿔도 `gh`, Git, SSH, macOS 키체인과 로그인 셸의 로캘·프록시·인증서(CA)·개발 도구 설정을 쓸 수 있습니다. 계정별로 제공자 설정만 분리하며 Antigravity는 `agy acp --gemini-dir`로 설정 폴더를 지정합니다. 격리된 OMP 계정에서는 미등록 `amazon-bedrock`·`bedrock-mantle`을 자동 선택하지 않습니다. OMP가 설치돼 있으면 활성 OMP 계정이 없어도 `omp --version` 실행이나 `~/.omp` 생성 없이 터미널을 열 수 있습니다.
- 다섯 런타임 모두에서 `momo_session_open`으로 워커를 열고 봇 아이템(`managed_items`)을 위임할 수 있습니다. `momo` CLI는 실행할 때마다 발급하는 `MOMO_SESSION_LEASE`로 호출한 세션을 확인합니다. Antigravity·Claude·Codex의 `momo mcp`는 동시 요청과 `notifications/cancelled`를 처리하고, Codex의 MCP 도구 제한 시간은 3,600초입니다. 직접 API는 Momo 호스트 도구를 사용하고 각 제공자의 내장 도구도 계속 사용할 수 있습니다.
- 비OMP 워커의 보고는 창이 없어도 부모 대화를 깨웁니다. 중지를 누르면 대기 중인 보고는 다음 사용자 턴에 전달하고, 재시작해도 이미 받은 보고를 다시 보내지 않습니다. 취소한 워커는 macOS 프로세스 그룹이나 Windows Job Object의 종료를 확인한 뒤 재배정합니다. 재시작 후 복원된 대기 워커와 이전 버전에서 만든 워커에도 적용됩니다.
- 비OMP 봇도 각 봇의 도구 승인 설정(`chatApproval`)을 따르고 실행 설정에 실제 승인 모드를 표시합니다. Codex의 `exec`와 `exec resume`은 `--skip-git-repo-check`로 Git 저장소가 아닌 봇 폴더에서도 동작합니다. 직접 API의 `run_command`는 최대 600초간 실행할 수 있고, 전체 접근(`FullAccess`)에서는 작업공간 밖의 파일도 다룰 수 있습니다. Windows `cmd` 인자는 `raw_arg`로 전달해 따옴표를 보존합니다. Antigravity는 전체 접근에서 추가로 들어오는 `session/request_permission`에 자동 응답합니다.
- 창 없이 실행하는 예약은 등록한 계정의 런타임을 사용합니다. 모델에 맞춰 추론 강도를 조정하고 재시도할 오류와 경고를 구분합니다. 비OMP 봇도 `momo schedule create --target self`로 현재 대화에 알림을 예약하면 그 대화에서 작업을 이어갑니다. Windows의 `--supervise` 프로세스는 불필요하게 상속한 표준 입출력 핸들을 닫습니다.
- 내장 `matt` 스킬 팩을 1.3.2로 업데이트했습니다.

<!-- en -->

Bots on all five runtimes can delegate work, run schedules with a registered account and resume the conversation that set the schedule.

- Antigravity, Claude Code, Codex CLI, Direct API and OMP sessions use your real `HOME` or `USERPROFILE`. Switching accounts preserves access to `gh`, Git, SSH and macOS Keychain, along with your login shell’s locale, proxy, CA certificates and toolchain settings. Only provider configuration is isolated per account. Antigravity selects its configuration directory with `agy acp --gemini-dir`. Isolated OMP accounts block automatic discovery of unregistered `amazon-bedrock` and `bedrock-mantle` providers. With OMP installed and no enabled OMP accounts, you can open a terminal without running `omp --version` or creating `~/.omp`.
- All five runtimes can open workers with `momo_session_open` and delegate bot items (`managed_items`). The `momo` CLI authenticates the calling session with a `MOMO_SESSION_LEASE` issued for each launch. On Antigravity, Claude and Codex, `momo mcp` supports concurrent requests and `notifications/cancelled`. Codex allows up to 3,600 seconds for an MCP tool call. Direct API sessions can call Momo host tools, and each provider’s built-in tools remain available.
- Reports from non-OMP workers wake the parent conversation even when no window is open. Pressing Stop folds queued reports into the next user turn. Restarting the app does not deliver an acknowledged report twice. Before reassigning a canceled item, Momo confirms its worker’s macOS process group or Windows Job Object has ended. This also covers sleeping workers restored after a restart and workers from earlier versions.
- Non-OMP bots honor their own tool approval setting (`chatApproval`), and Run Settings shows the effective mode. Codex passes `--skip-git-repo-check` to `exec` and `exec resume` so both work in bot homes outside Git repositories. Direct API’s `run_command` can run for up to 600 seconds, and `FullAccess` permits file access outside the workspace. Windows `cmd` preserves argument quoting through `raw_arg`. Antigravity automatically answers additional `session/request_permission` requests in `FullAccess` mode.
- Headless schedules use the runtime of a registered account, adjust reasoning effort to the model and distinguish retryable errors from warnings. Non-OMP bots can use `momo schedule create --target self` to wake the conversation that created the schedule. On Windows, `--supervise` processes close extra inherited standard I/O handles.
- Updated the built-in `matt` skill pack to 1.3.2.

## [0.7.9] - 2026-12-06

페어링한 기기에서도 데스크톱과 같은 명령을 쓰고, 제공자별로 계정을 관리하고, 봇을 눌러 홈 채팅을 바로 이어갈 수 있습니다.

- 페어링한 컴퓨터와 모바일 웹에서 연 세션도 `momo repo list`, `momo device list` 등 로컬과 같은 CLI 명령을 쓸 수 있습니다. 세션에 적용하던 `MOMO_CONTROL_OFF` 제한을 없앴습니다. 새 웹 기기는 권한 8개를 모두 받습니다. 기존 기본 권한 7개를 유지한 기기는 자동으로 관리 권한(`pairing-admin`)을 받아 모바일 웹 설정과 페어링한 기기를 관리할 수 있습니다. 직접 줄인 권한, 로그인 쿠키 확인, 기기 접근 철회는 그대로 적용됩니다.
- 설정 › 계정에서 같은 제공자의 계정을 한 카드에 모았습니다. 계정 수와 관계없이 ‘자동 한도 순환’ 카드를 볼 수 있고, 설정은 재시작 후에도 유지됩니다. 계정 이름 입력과 변경을 없애고 계정 목록, 오케스트레이션의 역할·대체 계정 선택, 입력창, 순환 알림에 같은 이메일이나 계정 식별 정보를 표시합니다.
- 사이드바의 봇이나 접힌 사이드바의 아바타, 봇 페이지, 대화 속 봇 카드를 누르면 곧바로 그 봇의 홈 채팅이 열립니다. 모바일 웹과 페어링한 컴퓨터에서도 새 세션 확인, 프로젝트 시작 카드, 초기 설정 화면을 건너뜁니다. 접수된 메시지는 탭을 닫거나 앱을 재시작해도 남고, 홈 제목은 `<봇> · 홈`으로 유지됩니다. 봇 관리는 상세 버튼에서 열 수 있습니다.
- 내장 팩은 `resources/momo-builtin`, 저장소 규칙과 스킬은 `.momo/rules`와 `.momo/skills`로 옮겼습니다. 등록 계정이 없는 새 프로필에서는 시작할 때 `omp`를 실행하거나 `~/.omp`를 만들지 않습니다. 내부 환경 변수는 `OMP_GUI_*`에서 `MOMO_*`로 바뀌며, 0.7.8에서 업데이트하면 예전 ai-memory 설정(`.mcp.json`)을 갱신하고 이전 태그로 실행 중인 세션도 찾습니다. 하위 세션에는 `momo` CLI 제어 변수를 전달하고 테스트용 `MOMO_TEST_*`는 제거합니다.

<!-- en -->

You can use desktop commands from paired devices, manage accounts by provider and open a bot directly into its Home Chat.

- Sessions opened from paired computers or the phone page now have the same CLI access as local sessions, including `momo repo list` and `momo device list`. The `MOMO_CONTROL_OFF` restriction is gone. Newly paired web devices get all eight permissions. Devices with the previous seven defaults automatically gain `pairing-admin`, which lets them manage mobile web settings and paired devices. Manually narrowed permissions, cookie authentication and device revocation still apply.
- Settings › Accounts groups accounts by provider. The Auto Limit Rotation card and toggle are visible at any account count, and your choice survives a restart. Custom account names and rename controls are gone. Accounts, orchestration role and fallback pickers, the composer and rotation notifications all show the same email or account identity.
- Select a bot from the sidebar, its collapsed avatar, the Bots page or a chat card to open its single Home Chat immediately. The same works on the phone page and paired computers, without a new-session prompt, project starter cards or onboarding. Accepted messages survive closing the tab and restarting the app, and the title stays `<bot> · Home`. The details button opens bot management.
- Built-in packs moved to `resources/momo-builtin`, and repository rules and skills to `.momo/rules` and `.momo/skills`. Starting with a fresh profile and no accounts no longer runs `omp` or creates `~/.omp`. Internal variables moved from `OMP_GUI_*` to `MOMO_*`. Upgrading from 0.7.8 refreshes stale ai-memory `.mcp.json` settings and recognizes running sessions with the old tag. Child sessions keep their `momo` CLI control variables and drop `MOMO_TEST_*` test variables.

## [0.7.8] - 2026-12-05

페어링한 기기의 대화를 한곳에서 찾아 이어가고, 어느 기기에서 봇을 열어도 같은 홈 채팅으로 돌아갈 수 있습니다.

- 페어링한 컴퓨터와 모바일 웹의 기기별 세션 목록에 제공자 CLI·직접 API·OMP의 저장된 대화와 실행 중인 대화가 함께 표시됩니다. 실행 중인 대화에는 바로 연결하고, 탭을 닫은 네이티브 대화는 기록을 읽거나 다시 열어 이어갈 수 있습니다.
- 데스크톱, 모바일, 페어링한 컴퓨터에서 봇을 누르면 모든 백엔드에서 그 봇의 홈 채팅이 다시 열립니다. `+ 새 채팅`을 누르거나 `momo bot new-chat <봇>`을 실행할 때만 새 대화가 홈이 됩니다.
- 계정별로 `$HOME`이 분리된 Antigravity·Claude Code·Codex 세션에서도 `momo`가 `control/endpoint.json`을 통해 앱에 연결됩니다. 제공자 CLI 세션에는 `momo` 명령과 내장 스킬 사용법이 자동으로 전달됩니다. `momo device list`로 페어링한 기기를, `momo repo list`로 이 컴퓨터의 등록 프로젝트를 확인하세요. 다른 기기는 `momo repo list --on <기기>`로 조회하고, 스킬은 `momo skills`에서 찾을 수 있습니다.
- 화면을 역할별 배경 6단계, 경계선 3종, 14·16·18px 아이콘으로 통일했습니다. 설정·봇·질문함을 열면 280px 세션 사이드바가 접혀 본문이 넓어집니다. 설정 탭 15개의 관련 항목을 같은 카드 형식(`SettingsGroup`)으로 묶고 불필요한 안내 약 200개를 덜어냈습니다. 예전 `--omp-*` 스타일과 모바일 전용 구조 선택자를 정리하고, 폭 390px 화면에서도 계정 카드와 긴 모델명, 목록 행이 잘 보이고 터미널을 가로로 스크롤할 수 있게 했습니다.

<!-- en -->

You can find and resume conversations by device and return to the same bot Home Chat from any paired screen.

- Each device’s session list on paired computers and the mobile web now includes both saved and running conversations across provider CLIs, the direct API and OMP. Attach to a running conversation, or read the history of a closed native chat and resume it.
- Opening a bot on desktop, mobile or a paired computer returns to its persistent Home Chat on every backend. A new conversation becomes Home only when you choose `+ New chat` or run `momo bot new-chat <bot>`.
- Antigravity, Claude Code and Codex sessions with an isolated account `$HOME` can now reach the app through `control/endpoint.json`. Provider CLI sessions automatically receive the `momo` command and built-in skill instructions. Use `momo device list` for paired computers, `momo repo list` for registered projects on this computer, `momo repo list --on <device>` for another computer’s projects, and `momo skills` to find skills.
- Six background levels, three border styles and 14, 16 and 18px icons distinguish areas across the app. Opening Settings, Bots or the question inbox collapses the 280px session sidebar to give the page more room. All 15 Settings tabs now group related controls into consistent `SettingsGroup` cards, with about 200 redundant text entries removed. We retired the legacy `--omp-*` styles and mobile structural selectors. At 390px wide, account cards, long model names and list rows fit the screen, and the terminal scrolls horizontally.

## [0.7.7] - 2026-12-05

Antigravity CLI에서 봇과 대화할 수 있고, 휴대폰에서도 키보드에 가리지 않고 모델의 사고 수준을 고를 수 있습니다.

- Gemini 4 Neon 등 Antigravity CLI 모델로 봇과 대화할 때 ACP 세션을 만들거나 재개하거나 불러오면 봇의 상시 지시(`SOUL.md`, `MEMORY.md`, 도구와 규칙)가 전달됩니다. 지시를 수정하면 같은 대화에 바로 반영됩니다.
- 휴대폰과 터치 기기에서 모델 선택기를 열어도 가상 키보드가 자동으로 뜨지 않습니다. 화면 너비가 499px 이하에서도 키보드를 올린 채 ‘사고 수준’의 ‘자동’과 모든 고정 단계를 볼 수 있습니다. 모든 화면에서 모델 선택기 하단의 ‘+ 계정 관리’와 ‘오케스트레이션’ 버튼을 제거했습니다.
- 빌드 스냅샷(`out-<hash>`)과 네이티브 바이너리를 `.cache/`에 모았습니다. 이제 이 파일들이 작업공간 자동 정리를 막지 않으며, 로컬 사용자 파일은 계속 보호됩니다.

<!-- en -->

You can now chat with bots through Antigravity CLI and choose a model’s reasoning effort on a phone while the keyboard is open.

- When you chat with a bot using an Antigravity CLI model such as Gemini 4 Neon, ACP delivers its standing instructions (`SOUL.md`, `MEMORY.md`, tools and rules) when it creates, resumes or loads the session. Edits to those instructions take effect in the same conversation.
- Opening the model picker on phones and touch devices no longer brings up the virtual keyboard automatically. At widths of 499px or less, Auto and all fixed reasoning levels stay visible even with the keyboard open. The redundant Manage accounts and Orchestration buttons are gone from the picker footer on all screens.
- Build snapshots (`out-<hash>`) and staged native binaries now live under `.cache/`, so automatic workspace cleanup can proceed while preserving local user files.

## [0.7.6] - 2026-12-05

모든 백엔드에서 턴마다 추론 강도를 자동으로 고르고, 이미지로 질문하고, Git 워크트리를 만들고 정리할 수 있습니다.

- 새 봇은 `~/.momo/bots`에, 봇의 스킬은 `<bot>/skills`에, 채팅은 `~/momo/chats`에 저장합니다. 새 워크트리는 `~/momo/workspaces/<repo>/<name>`에 만들고, 기본 브랜치 접두사로 직접 시작한 작업에는 `momo/`, 에이전트 작업에는 `momo/agent/`를 씁니다. 기존 `~/.omp/bots`의 봇과 `~/.omp/wt/gui-*` 워크트리도 계속 사용할 수 있습니다.
- omp가 설치되지 않은 컴퓨터에서도 Claude Code, Codex, Antigravity, 직접 API 탭에서 워크트리를 만들고 Git 상태와 diff를 확인하고 변경을 스테이징하거나 커밋할 수 있습니다. 새 워크트리와 예전 워크트리 모두 탭을 닫을 때 보관하거나 삭제할 수 있고, 삭제할 변경 사항이 있으면 먼저 보여 줍니다.
- OMP와 마찬가지로 제공자 CLI와 직접 API에서도 추론 강도의 기본값이 ‘자동’입니다. 입력창과 설정 › 오케스트레이션에서 ‘자동’ 또는 모델이 지원하는 고정 단계를 고를 수 있고, 중복되던 ‘기본값’ 항목을 없앴습니다.
- 이미지를 지원하는 모델을 쓰면 Antigravity, Claude Code, Codex, 직접 API, OMP에 그림 한 장이나 여러 장을 글과 함께 또는 그림만 보낼 수 있습니다. 요청이 전달되기 전에 거절되면 오류와 함께 초안이 바로 복원돼 수정하고 다시 보낼 수 있습니다.
- CLI에서 `momo agent-context`로 사용 가능한 명령을 확인하고, `momo skills get`으로 스킬을 읽고, `momo worktree ps`와 `momo worktree show`로 작업공간을 조회할 수 있습니다. `momo request show ID`는 요청 처리 결과를 보여 주고, `momo read SESSION --cursor CURSOR`는 지난번에 읽은 곳부터 대화를 이어 읽습니다. `momo terminal list|read|wait`로 터미널 목록과 출력을 보거나 종료를 기다릴 수 있습니다.
- 봇의 ‘둘러보기’는 읽기 전용으로 실행되고, 백엔드가 필요한 기능을 지원하지 않으면 시작 전에 이유를 알려 줍니다. CLI 세션의 JSONL 기록에는 입력 접수와 턴 종료를 확인할 수 있는 체크포인트가 남습니다.

<!-- en -->

Every backend can now choose reasoning effort per turn, take questions with images, and create and clean up Git worktrees.

- New bots live in `~/.momo/bots`, their skills in `<bot>/skills`, and chats in `~/momo/chats`. New worktrees use `~/momo/workspaces/<repo>/<name>`. Branches default to `momo/` for tasks you start and `momo/agent/` for agent tasks. Existing bots in `~/.omp/bots` and worktrees in `~/.omp/wt/gui-*` remain accessible.
- Claude Code, Codex, Antigravity and direct API tabs can create worktrees, inspect Git status and diffs, stage changes and commit even without omp installed. When closing a tab, you can keep or delete either a new or a legacy worktree. Momo shows changes that deletion would discard.
- Provider CLIs and direct APIs now default to Auto reasoning effort, as OMP does. In the composer and Settings › Orchestration, choose Auto or a fixed level supported by the model. The duplicate Default option is gone.
- With an image-capable model, send one or more images with text or on their own through Antigravity, Claude Code, Codex, direct APIs or OMP. If a request is rejected before dispatch, the composer shows the error and restores the draft immediately so you can edit and resend.
- In the CLI, use `momo agent-context` to see the available commands, `momo skills get` to read a skill, and `momo worktree ps` or `momo worktree show` to inspect workspaces. `momo request show ID` reports the outcome of a request. `momo read SESSION --cursor CURSOR` reads forward from where you left off. Use `momo terminal list|read|wait` to list terminals, read their output or wait for an exit.
- Bot Look Around runs read-only. If a backend lacks a required capability, Momo gives the reason before starting. CLI session journals now include JSONL checkpoints for input acceptance and turn completion.

## [0.7.5] - 2026-12-05

Claude 모델 선택기가 실제 버전 이름을 보여 주고, 연결한 컴퓨터에서 다른 백엔드 탭을 열 때 나던 오류와 omp 19.4.1 호환성 문제를 고쳤습니다.

- Claude 모델 선택기에 Opus 5.5, Fable 5.2, Sonnet 5.5, Haiku 5.5처럼 버전이 붙은 이름이 표시되고, 사라졌던 이전 버전 모델이 다시 나타납니다. 내장 목록으로 대신 표시할 때는 계정의 모델 목록으로 빠진 모델을 채웁니다.
- 연결한 컴퓨터에서 Claude, Codex, Antigravity, 직접 API 탭이나 하위 세션의 새 창을 열 때 `.jsonl` 세션 오류가 나던 문제를 수정했습니다.
- OMP가 아닌 세션도 로컬과 연결한 컴퓨터에서 이름을 바꿀 수 있습니다. 이동하거나 넘길 수 없는 세션은 메뉴에 그 이유가 표시됩니다.
- omp 19.4.1과 다시 호환됩니다. 프롬프트 템플릿과 CI 결과 감시가 다시 동작하고, 새 설정 항목에 한국어·영어 이름이 붙으며, 실행할 때 뜨던 경고 알림이 사라졌습니다.
- 휴대폰과 좁은 화면에서 서랍의 세션 목록이 눌려 보이던 문제, 모델 칩이 잘리던 문제, 실행 시트와 오케스트레이션 화면이 가로로 넘치던 문제, 답변 아래 버튼이 겹치던 문제를 고쳤고 툴팁이 화면 밖으로 나가지 않습니다.
- 심볼릭 링크로 연 프로젝트가 목록에 두 그룹으로 나뉘지 않고, 프로필 소유권 정리가 정확해졌습니다. 계정 없이 처음 열 때의 배너·폴링·Esc 동작과 OMP 계정 추가·재추가가 개선되었습니다.
- 모델 선택기에 날짜가 붙은 스냅샷 모델 배지가 표시되고, 열어 둔 보관 세션을 보관 해제할 수 있으며, 보고 있지 않은 탭의 첫 메시지가 제대로 표시됩니다.
- 웹 터미널 입력이 항상 보낸 순서대로 들어가고, 하단 리소스 팝오버가 첫 조회부터 실제 CPU 사용량을 보여 줍니다. Windows에서 업데이트 뒤 남은 파일을 다시 시도해 정리하고, 종료할 때 미리보기 프로세스와 리스너 경고가 남지 않습니다.

<!-- en -->

The Claude model picker shows real version names, and opening other backends' tabs on a paired computer and omp 19.4.1 compatibility are fixed.

- The Claude model picker shows versioned names such as Opus 5.5, Fable 5.2, Sonnet 5.5 and Haiku 5.5, and older models that had disappeared are back. When the built-in list stands in, the account's model list fills in the missing models.
- Opening a Claude, Codex, Antigravity or direct API tab, or a new window for a child session, on a paired computer no longer fails with a `.jsonl` session error.
- Non-OMP sessions can be renamed locally and on a paired computer. Sessions that cannot be moved or handed over say why in the menu.
- Compatibility with omp 19.4.1 is restored: prompt templates and CI result watching work again, new settings have Korean and English labels, and the warning notice shown at startup is gone.
- On phones and narrow windows, the drawer's session list is no longer squeezed, model chips are no longer cut off, the run sheet and orchestration view no longer overflow sideways, buttons under an answer no longer overlap, and tooltips stay on screen.
- A project opened through a symbolic link no longer splits into two groups in the list, and profile ownership is cleaned up correctly. The banner, polling and Esc behavior on a first load without an account, and adding or re-adding OMP accounts, are improved.
- The model picker marks dated snapshot models with a badge, an open archived session can be unarchived, and a background tab shows its first message.
- Web terminal input always arrives in the order it was sent, and the bottom resources popover shows actual CPU usage from its first read. On Windows, files left after an update are cleaned up with retries, and quitting no longer leaves Preview processes or listener warnings behind.

## [0.7.4] - 2026-12-04

모델 선택기에 공급자 탭이 돌아오고, Claude Code·Codex·Antigravity·직접 API 탭에서도 진행 상황, 자동 세션 제목, 다음 프롬프트 추천이 다시 동작합니다.

- 모델 선택기 위쪽에 공급자 탭이 다시 표시되고, Claude는 "Default (recommended)" 대신 실제 모델 이름으로 표시됩니다. 입력창이 좁아도 공간이 남아 있는 한 모델 이름과 추론 강도가 보입니다.
- 사용량을 간략 보기로 바꾸면 하단 상태 표시줄도 간략하게 표시되고, Antigravity 간략 보기에 Gemini와 Claude/GPT의 주간 사용량이 함께 표시됩니다.
- 왼쪽 프로젝트·세션 목록의 우클릭 메뉴가 돌아왔습니다. 연결한 컴퓨터의 하위 세션이 실행 중일 때는 정리하거나 닫을 수 없습니다.
- Claude Code, Codex, Antigravity, 직접 API 탭에서도 작업 중 진행 상황과 도구 호출이 작업 박스에 실시간으로 표시됩니다.
- 하단 리소스 팝오버의 메모리 막대가 Momo, 다른 앱, 여유 공간으로 나뉘고, macOS 웹 화면과 Claude·Antigravity가 실행한 프로세스도 해당 채팅에 합산됩니다. 터미널을 누르면 같은 창의 해당 터미널로 바로 이동합니다.
- Claude Code, Codex, Antigravity, 직접 API, OMP 탭과 연결한 컴퓨터의 탭에서 세션 제목이 자동으로 만들어지고 ✨ 버튼으로 다시 만들 수 있습니다.
- 모든 백엔드의 탭에서 다음 프롬프트 추천이 다시 표시됩니다.
- 연결한 컴퓨터의 계정에 대신 로그인할 때 그 컴퓨터에서 브라우저가 자동으로 열리지 않습니다.

<!-- en -->

The model picker has its provider tabs back, and Claude Code, Codex, Antigravity and direct API tabs again show live progress, automatic session titles and next-prompt suggestions.

- Provider tabs are back at the top of the model picker, and Claude shows the actual model name instead of "Default (recommended)". A narrow composer keeps the model name and reasoning effort visible as long as there is room.
- Switching usage to the compact view also makes the bottom status bar compact, and Antigravity's compact view shows the weekly usage of Gemini and Claude/GPT together.
- Right-click menus are back in the project and session list on the left. A child session on a paired computer cannot be cleaned up or closed while it runs.
- Claude Code, Codex, Antigravity and direct API tabs show progress and tool calls live in the work box while they work.
- The memory bar in the bottom resources popover splits into Momo, other apps and free memory, and processes started by the macOS web view, Claude and Antigravity count toward their chat. Clicking a terminal jumps straight to it in the same window.
- Claude Code, Codex, Antigravity, direct API and OMP tabs, including those on a paired computer, name their session automatically, and ✨ names it again.
- Next-prompt suggestions are back on tabs of every backend.
- Signing in to an account on a paired computer no longer opens a browser on that computer.

## [0.7.3] - 2026-12-04

Momo가 Claude Code, Codex, Antigravity CLI를 직접 설치하고 업데이트하며, 사용량 표시줄에서 계정별 실제 사용량을 확인할 수 있습니다.

- Claude Code, Codex, Antigravity CLI가 없으면 로그인하거나 세션을 시작할 때 공식 빌드를 내려받아 설치하고 이후 자동으로 업데이트합니다. 설정 › 계정의 CLI 도구에서 상태를 확인하고 직접 설치하거나 업데이트할 수 있습니다.
- 사용량 표시줄과 팝오버에 Claude, Codex, Antigravity 계정의 실제 사용량과 초기화 시간이 표시되고, 공급자별 상세와 기록을 열 수 있습니다. 계정별로 사용량 표시를 끌 수 있으며 연결한 컴퓨터의 사용량도 새로 고칠 수 있습니다.
- 모델 선택기에서 추론 강도별로 나뉘어 있던 모델을 하나로 묶고, 추론 강도는 모델 옆에서 고릅니다. 오케스트레이션 역할마다 추론 강도를 저장할 수 있고 Codex의 xhigh, max, ultra를 구분합니다.
- Antigravity 탭이 도구 승인 모드를 따르고 실행 전에 승인을 요청합니다. CLI 탭의 알림 제목에 공급자 이름이 표시됩니다.
- CLI 탭에서도 설정, 스킬, 새 세션(⌘N), `momo open`, 사용량 명령이 동작하고, 입력 기록(↑, ⌃R)이 재시작 후에도 유지됩니다.
- CLI 세션 삭제, 닫히지 않던 로컬 탭, 봇 삭제 뒤 남던 탭, 원격 모델 전환 뒤의 잘못된 실패 알림을 수정했습니다.
- 기본 스킬 팩 다섯 개가 모두 자동 업데이트 목록에 표시되고 업데이트됩니다. 메모리 동기화는 이름이 겹치는 이전 프로젝트를 격리해 나머지 프로젝트의 동기화를 마칩니다.
- Windows에서 알림이 Momo 이름으로 표시되고 CLI를 실행할 때 콘솔 창이 뜨지 않습니다. 설치가 끝난 업데이트 파일을 정리하고, 디스크 정리 미리보기 기록이 20번째 실행 뒤에도 유지됩니다.

<!-- en -->

Momo now installs and updates the Claude Code, Codex and Antigravity CLIs itself, and the usage bar shows each account’s actual usage.

- When the Claude Code, Codex or Antigravity CLI is missing, signing in or starting a session downloads and installs the official build, which then updates automatically. Check status, install or update from CLI Tools in Settings › Accounts.
- The usage bar and popover show actual usage and reset times for Claude, Codex and Antigravity accounts, with per-provider details and history. Hide usage per account, and refresh usage on a paired computer.
- The model picker groups each model’s reasoning-effort variants into one row, with effort chosen beside the model. Orchestration roles save their own effort, and Codex distinguishes xhigh, max and ultra.
- Antigravity tabs follow the tool approval mode and ask before running actions. Notices from CLI tabs name their provider in the title.
- Settings, skills, New session (⌘N), `momo open` and usage commands now work in CLI tabs, and their prompt history (↑, ⌃R) survives a restart.
- Fixed CLI session deletion, local tabs that would not close, tabs left behind after deleting a bot, and a false failure notice after switching models on a paired computer.
- All five built-in skill packs now appear in the automatic update list and stay updated. Memory sync isolates legacy projects with clashing names so the rest of your projects finish syncing.
- On Windows, notifications show Momo’s name and CLIs start without a console window. Installed update files are cleaned up, and the disk cleanup preview record survives past the 20th run.

## [0.7.2] - 2026-12-03

대화에서 답변이 사용자 메시지보다 위에 표시되던 순서 역전을 수정하고, 설정의 업데이트 및 정보 페이지를 정리했습니다.

- Claude, Codex, Antigravity CLI와 Direct API 탭에서 답변이 질문 위에 표시되던 문제를 수정했습니다. 진행 중 메시지를 보내 턴이 바뀌거나, 공유 탭에서 보거나, 그림만 보낸 경우에도 메시지가 보낸 순서대로 한 번만 표시됩니다.
- 설정 › 업데이트 및 정보 페이지를 카드 단위로 묶어 앱 업데이트, 런타임과 도구, 저장 공간과 자동 정리, 진단과 정보를 한눈에 볼 수 있습니다.
- 메모리 서비스의 응답이 늦을 때 "실행 중 아님"으로 잘못 표시하지 않습니다. 설정 › 메모리는 목록을 읽지 못하면 빈 상태 대신 오류와 다시 시도 버튼을 표시합니다.
- 릴리스 검증이 이미 통과한 CI 결과를 재사용해 업데이트가 더 빨리 배포됩니다.

<!-- en -->

Replies no longer appear above the message that prompted them, and Settings › Updates & About is reorganized.

- Fixed replies showing above your message in Claude, Codex and Antigravity CLI and Direct API tabs. Messages also stay in order, once each, when you steer a running turn, watch a shared tab or send only an image.
- Settings › Updates & About now groups app updates, runtime and tools, storage and automatic cleanup, and diagnostics into cards.
- A slow memory service is no longer reported as not running. Settings › Memory shows an error with Retry instead of an empty state when the list cannot be read.
- Releases reuse already-passed CI checks, so updates ship sooner.

## [0.7.1] - 2026-12-03

입력창에서 현재 세션을 실행하는 컴퓨터의 모델과 오케스트레이션 역할을 설정할 수 있습니다.

- 입력창의 오케스트레이션 버튼을 열면 워커, 리뷰, 빠른 보조 역할이 모두 펼쳐집니다. 설정에서도 세 역할을 한눈에 볼 수 있습니다. 로컬 탭에서 선택한 모델은 다음 세션의 기본 모델로 저장됩니다.
- 페어링한 컴퓨터와 CLI 전용 세션에서도 등록 계정별로 모델을 선택할 수 있습니다. 연결한 컴퓨터의 모델 목록을 갱신하고 계정, 추론 강도, 속도를 바꿀 수 있습니다.
- 봇을 삭제하면 봇 전용 대화와 프로젝트 등록도 정리됩니다. 다른 프로젝트로 옮긴 대화와 사용자 지정 폴더 안의 일반 프로젝트는 보존됩니다.

<!-- en -->

Choose models and orchestration roles from the composer on the computer running the session.

- Open Orchestration in the composer or Settings to see the worker, review and fast helper roles together. Choosing a model in a local tab also sets the default for new sessions.
- Paired and CLI-only sessions now list models by registered account. Refresh the host’s model list, manage its accounts, and switch models, reasoning effort or speed from the picker.
- Deleting a bot removes its remaining chats and project registrations. Chats moved to another project and ordinary projects inside a custom bot folder are preserved.

## [0.7.0] - 2026-12-03

연결한 컴퓨터의 AI 계정을 설정에서 관리하고, 사용 한도에 도달하면 잔여 한도가 있는 계정으로 전환할 수 있습니다.

- 설정 상단에서 컴퓨터를 선택해 해당 기기의 계정을 추가하거나 다시 로그인하세요. 계정 카드에는 공급자가 제공한 이메일과 구독 등급, 사용 한도와 초기화 시간이 표시됩니다.
- CLI와 API 계정의 모델 목록을 직접 갱신할 수 있습니다. 같은 공급자의 계정을 여러 개 등록하면 사용 한도에 따른 자동 전환을 설정할 수 있습니다.
- 새 봇은 코디네이터의 계정을 상속합니다. 세션 파일이 사라졌거나 원격 워커가 오프라인인 경우에도 봇 삭제를 마칠 수 있습니다.
- 왼쪽 탐색 레일의 더보기 메뉴에서 사이드바를 맞춤 설정하세요. 하단 리소스 창에서 프로세스별 실제 사용량을 확인하고 PTY 터미널을 관리할 수 있습니다. 작업 병렬도는 컴퓨터의 가용 메모리에 맞춰 조정됩니다.
- 메모리 서비스가 이전 V84 마이그레이션 이력을 복구하고 시작 실패 원인을 표시합니다. 계정 연결 대기 표시, 모델 속도 전환, 시작 시 콘텐츠 보안 정책 오류, 페어링 세션 모델 선택기의 컴퓨터 이름 표시도 수정했습니다.

<!-- en -->

Manage AI accounts on a paired computer and switch to an account with available quota when a usage limit is reached.

- Select a computer in Settings to add an account or sign in again on that device. Account cards show the email, subscription tier, usage limits and reset times supplied by the provider.
- Refresh the model catalog for CLI and API accounts. When several accounts share a backend, you can enable automatic switching on usage limits.
- New bots inherit the coordinator’s account. Bot deletion now completes when a session file is missing or a remote worker is offline.
- Customize the sidebar from the left rail’s More menu. The Resources popover shows measured process usage and lets you manage PTY terminals. Task concurrency adapts to available memory.
- The memory service repairs legacy V84 migration records and reports startup failures. This release also fixes the account connection waiting state, model speed switching, a startup content security policy violation and the computer name in paired model pickers.

## [0.6.0] - 2026-12-02

봇 아이템 질문에 오른쪽 패널에서 답하고, 지원되는 모델과 계정의 응답 속도를 선택할 수 있습니다.

- 채팅의 한 줄 질문을 누르면 오른쪽 패널의 ‘확인 필요’에서 답할 수 있습니다. 진행 중인 도구 요청과 권한 승인은 입력창에서 처리합니다.
- 계정 저장소를 v2로 올리고 기존 ompdesk 호스트 계정의 자동 가져오기를 제거했습니다. 계정 목록에는 직접 추가한 계정만 표시됩니다.
- 모델 선택기에서 Claude, Codex, OpenAI, Anthropic, OpenRouter, OMP 어댑터가 지원하는 모델과 계정에 ‘빠름’과 ‘초고속’을 선택할 수 있습니다. 사용 중에는 번개 배지가 표시되며, 오케스트레이션 역할별로도 속도를 지정할 수 있습니다.
- Codex CLI가 로그인 셸의 PATH와 CLI 폴더를 사용해 실행됩니다. Claude CLI의 로그인과 상태 확인을 고쳤고 만료된 인증 정보 가져오기를 차단했습니다. Antigravity(`agy`)의 ACP 로그인과 인증 정보는 계정별로 분리됩니다.
- 봇 탭과 복원한 탭이 등록된 활성 CLI, API 또는 OMP 계정을 사용합니다. 계정이 없으면 계정 설정으로 안내합니다.

<!-- en -->

You can answer bot item questions in the right sidebar and choose a response speed for supported models and accounts.

- Click the one-line question in chat to answer it under **Needs you** in the right sidebar. Live tool and permission prompts stay in the composer.
- The v2 account store lists only accounts you explicitly add. Automatic migration of legacy ompdesk host accounts has been removed.
- Choose Fast or Ultrafast in the model selector for models and accounts that support them across the Claude, Codex, OpenAI, Anthropic, OpenRouter and OMP adapters. A lightning badge shows when a speed mode is active. You can also choose a speed for each orchestration role.
- Codex CLI now uses your login shell’s PATH and the CLI’s own directory. Claude CLI now uses `auth login` and `auth status` and rejects expired credentials on import. Antigravity (`agy`) keeps ACP login and credentials separate for each account.
- Bot and restored tabs use the active registered CLI, API or OMP account. When no account is available, a message in your language guides you to Account Settings.

## [0.5.0] - 2026-12-02

이번 업데이트는 미리보기 DevTools 도크·검색 엔진·영속 프로필과 확장, 받아쓰기 서비스 선택, Markdown 서식 보기, 기기 화면 스트림, 로컬 프로필과 프로젝트 이전, 플러그인 화면, 임시 VM, 로컬 빌드 전환, 터미널 GPU 렌더링, 여러 계정의 사용량 표시를 담습니다.

### 추가

- **미리보기 DevTools와 검색**: 미리보기 페이지마다 그 페이지에만 붙는 DevTools 도크를 열 수 있습니다. 새 탭의 홈 페이지와 주소창 검색 엔진(Google, DuckDuckGo, Bing, 직접 입력한 주소)을 설정에서 고릅니다.
- **영속 미리보기 프로필과 확장**: 이름 붙인 프로필을 만들면 그 프로필의 탭은 다시 시작해도 로그인을 유지합니다. 프로필마다 쿠키·저장소·확장이 따로이며, 다른 프로필이나 기본 임시 탭과 섞이지 않습니다. 프로필을 지우면 그 탭을 닫고 남긴 것을 모두 지웁니다. 이 컴퓨터의 Momo 창에서만 관리할 수 있습니다.
- **받아쓰기 처리 위치**: 받아쓰기를 이 컴퓨터에서 처리할지, 직접 설정한 OpenAI 호환 서비스로 보낼지 고를 수 있습니다. API 키는 이 컴퓨터에 암호화해 저장하고 다시 보여 주지 않습니다. 서비스 요청은 시간 제한이 있고 취소·다시 시도할 수 있습니다.
- **Markdown 서식 보기와 서식 정리**: 파일 편집기에서 Markdown을 서식이 적용된 모습으로 보고 고친 뒤 원문 그대로 저장할 수 있습니다. 저장소의 서식 정리 명령은 작업 공간을 신뢰한 뒤에만 실행합니다.
- **기기 화면 스트림**: 미리보기가 iOS 시뮬레이터와 Android 에뮬레이터 화면을 연속 스트림으로 보여 주고, iOS 시뮬레이터에 글자를 입력할 수 있습니다.
- **로컬 프로필과 프로젝트 이전**: 한 컴퓨터 안에서 프로필마다 프로젝트·세션을 따로 두고, 프로젝트를 다른 프로필로 안전하게 옮길 수 있습니다. 작업 공간 선택과 작업 보드도 활성 프로필의 프로젝트만 보여 줍니다.
- **플러그인 화면**: 플러그인이 더하는 패널과 파일 편집기는 소유자가 승인한 뒤에만 뜨고, 업데이트로 권한이 늘면 다시 승인받습니다. 플러그인 편집기는 격리된 틀에서 돕니다.
- **임시 VM 작업 공간**: 설정에서 이 컴퓨터의 레시피로 임시 VM을 만들고, 멈추고, 다시 켜고, 지울 수 있습니다. 클라우드 계정 연결은 필요 없습니다.
- **로컬 빌드 전환**: 설정 › 업데이트에서 직접 만든 Momo 빌드를 골라 호환성을 확인한 뒤 전환하고, 첫 실행이 실패하면 이전 판으로 되돌아갑니다.
- **터미널 GPU 렌더링**: 하드웨어 GPU가 있으면 터미널을 WebGL로 그려 더 매끄럽게 표시합니다.
- **사용량 표시**: 상태 표시줄의 사용량 막대가 등록한 여러 계정의 한도를 함께 보여 줍니다. 팝오버에서 자세히·간단히 보기, 정렬, 초기화까지 남은 시간, 오류와 만료 상태를 보고, Insights › 사용량에서 활성 계정의 최근 30일 기록과 차트를 볼 수 있습니다.

### 수정

- **봇 채팅 위치**: 봇 채팅이 그 봇이 있는 기기의 프로젝트·채팅 목록에 섞이지 않고 봇 섹션에만 보입니다.
- **업데이트 및 정보의 omp 상태**: omp 업데이트 상태를 기기별로 나눠 보여 주고, 같은 주 버전의 새 omp를 "다른 주 버전"이라고 잘못 말하지 않습니다. 업데이트 버튼이 없는 행에서는 버튼을 누르라는 안내를 하지 않습니다.
- **데스크톱 알림**: 알림 팝업이 Momo를 열지 않아도 6초 뒤 사라집니다.
- **안정성**: 첫 실행 연결 단계가 OMP 계정의 제공자 로그인을 보여 주고, 계정 모델 칩 툴팁이 대체 모델의 응답을 알려 줍니다. 응답 동작 줄이 본문과 겹치지 않고, 세션 이름을 Enter로 마치면 메뉴가 다시 열리지 않으며, Windows에서 미디어 채널이 올바르게 연결됩니다.

<!-- en -->

This update brings a Preview DevTools dock, search engine and persistent profiles with extensions, a choice of dictation service, a formatted Markdown view, device screen streams, local profiles with project transfer, plugin panels, ephemeral VMs, a local build switch, GPU terminal rendering and usage across several accounts.

### Added

- **Preview DevTools and search**: open a DevTools dock attached to just one Preview page. Choose the new-tab home page and the address bar's search engine (Google, DuckDuckGo, Bing or your own address) in Settings.
- **Persistent Preview profiles and extensions**: tabs in a named profile keep their sign-ins across restarts. Each profile has its own cookies, storage and extensions, shared with no other profile and no default ephemeral tab. Deleting a profile closes its tabs and removes everything it kept. Only this computer's Momo window manages them.
- **Dictation target**: transcribe dictation on this computer or send it to an OpenAI-compatible service you set up. The API key is stored encrypted on this computer and never shown again. Service requests have a deadline and can be cancelled and retried.
- **Formatted Markdown view and formatter**: view and edit Markdown formatted in the file editor and save it back as source. A repository's format command runs only once you trust the workspace.
- **Device screen streams**: the Preview shows iOS Simulator and Android emulator screens as a live stream and can type into the iOS Simulator.
- **Local profiles and project transfer**: keep separate projects and sessions per profile on one computer and move a project to another profile safely. The workspace picker and the work board show only the active profile's projects.
- **Plugin panels**: panels and file editors a plugin adds appear only after the owner approves them, and an update that widens a plugin's permissions asks again. Plugin editors run in an isolated frame.
- **Ephemeral VM workspaces**: create, stop, resume and destroy ephemeral VMs from this computer's recipes in Settings. No cloud account is needed.
- **Local build switch**: in Settings › Updates, pick a Momo build you made, switch to it after a compatibility check, and fall back to the previous version if its first launch fails.
- **GPU terminal rendering**: with a hardware GPU, terminals draw with WebGL for smoother output.
- **Usage display**: the status bar's usage strip shows the limits of several registered accounts together. Its popover offers detailed and compact views, sorting, time to reset, and error and expired states, and Insights › Usage shows the last 30 days of history and charts for active accounts.

### Fixed

- **Bot chats**: a bot's chats no longer mix into its computer's project and chat lists; they appear only in the Bots section.
- **omp status in Updates & info**: omp update status is shown per device, a newer omp in the same major is no longer called "another major", and rows without an Update button no longer ask you to press one.
- **Desktop notifications**: notification popups disappear after 6 seconds even when Momo is not opened.
- **Stability**: first-run setup shows the provider sign-in of an OMP account, the account model chip's tooltip says when a fallback model answered, the reply action row no longer overlaps the message, finishing a session rename with Enter no longer reopens its menu, and media channels connect correctly on Windows.

## [0.4.0] - 2026-12-02

이번 업데이트는 노트북 셀 실행, GitLab·Gitea·Bitbucket·Azure DevOps PR 읽기와 서브모듈 변경 펼치기, 제한 없는 데스크톱 분할 레이아웃, 봇별 MCP 범위와 GitHub Actions 실행 대기 같은 에이전트 하네스 개선을 담습니다.

### 추가

- **노트북 셀 실행**: 파일 편집기에서 노트북 셀을 고치고, 셀 하나(Shift+Enter)나 모두를 실행하고, 중단하거나 커널을 다시 시작할 수 있습니다. 커널은 노트북 폴더의 Python으로 돌고 탭을 닫으면 함께 끝납니다. 출력은 Jupyter 형식 그대로 저장되며, 저장 한도를 넘는 출력은 그 실행의 끝부분만 잘라 냅니다. HTML 출력은 외부 리소스를 불러오지 않는 격리된 틀에서만 보입니다.
- **다른 Git 호스트의 PR 읽기**: PR 센터가 GitLab, Gitea·Forgejo, Bitbucket Cloud, Azure DevOps 저장소의 PR 목록·상세·파일 diff를 GitHub과 같은 화면으로 보여 줍니다. 토큰은 정확히 그 호스트와 포트에만 보냅니다. 만들기·병합·리뷰처럼 GitHub 전용인 동작은 다른 호스트에서 안내와 함께 막습니다.
- **서브모듈 변경 펼치기**: 변경 목록이 서브모듈의 포인터 이동, 내부 수정, 초기화되지 않은 상태를 구분해 보여 주고, 서브모듈 행을 펼치면 그 안의 변경 파일과 diff를 볼 수 있습니다.
- **데스크톱 작업공간 레이아웃**: 세션 분할의 4개 제한이 없어지고 원하는 만큼 가로·세로로 나눌 수 있습니다. 파일·터미널·미리보기도 채팅 옆 칸으로 배치하고, 칸 헤더를 끌어 옮기거나 메뉴로 닫을 수 있습니다. 칸을 옮기거나 접어도 터미널은 계속 돌고 편집 초안은 남습니다.
- **봇별 MCP 서버 범위**: 봇 설정 › 접근에서 봇마다 쓸 수 있는 MCP 서버를 고르고, 철회하면 그 봇의 호출을 바로 거절합니다. 새 봇 채팅도 첫 메시지 전부터 이 범위를 따릅니다.
- **GitHub Actions 실행 대기**: 설정 › 일정에서 "GitHub Actions 실행이 끝날 때" 시작하는 일정을 만들 수 있습니다. 대기는 한 번만 시작하고, 이벤트가 왔는지 마감이 지났는지를 영수증으로 남깁니다.
- **다른 컴퓨터 작업자의 결과물**: 페어링된 다른 컴퓨터에서 일한 작업자의 결과물을 item 화면에서 가져와 SHA-256과 출처를 확인하고, 미리 보고, 공유하거나 회수할 수 있습니다. 회수한 결과물은 바로 읽을 수 없습니다.

### 수정

- **봇 채팅 계정**: 봇 채팅이 자기 백엔드의 기본 계정을 받아, 계정이 있는데도 보내기 버튼이 꺼져 있던 문제를 고쳤습니다.
- **봇 아이템 답 재전송**: 답장을 잃어 같은 요청 ID로 다시 보낸 아이템 답이 중복으로 거절되지 않고, 빈 요청 ID로 하루 요청 한도를 피해 갈 수 없습니다.
- **일정 대기 마감**: 테스트 실행 중에 온 대기 마감을 건너뛰지 않고, 앱을 막 연 직후의 마감도 확인을 다시 시도합니다. Slack 이벤트는 재시작을 넘어서도 한 번만 처리합니다.
- **스킬팩 되돌리기**: 스킬팩 업데이트가 중간에 실패하면 쓴 파일을 모두 원래대로 돌리고, 링크를 따라 저장소 밖 파일을 건드리지 않습니다.
- **첫 화면**: 앱을 열 때 입력창이 첫 프레임에서 몇 픽셀 밀려 보이던 문제를 고쳤습니다.

<!-- en -->

This update brings notebook cell execution, pull requests from GitLab, Gitea, Bitbucket and Azure DevOps with expandable submodule changes, an unlimited desktop split layout, and agent harness improvements such as per-bot MCP scopes and GitHub Actions run waits.

### Added

- **Notebook cell execution**: edit notebook cells in the file editor, run one cell (Shift+Enter) or all of them, interrupt, or restart the kernel. The kernel runs on the notebook folder's Python and ends with its tab. Outputs are saved in Jupyter format, and output past the save limit trims only the end of that run. HTML output is shown only in an isolated frame that loads nothing from outside.
- **Pull requests from other Git hosts**: the PR Center shows the list, details and file diffs of pull requests from GitLab, Gitea and Forgejo, Bitbucket Cloud and Azure DevOps in the same view as GitHub. Tokens are sent only to their exact host and port. GitHub-only actions such as create, merge and review are blocked with a notice on other hosts.
- **Expandable submodule changes**: the changes list tells a submodule's pointer move, inner edits and uninitialized state apart, and expanding a submodule row shows the changed files inside with their diffs.
- **Desktop workspace layout**: the four-pane limit on session splits is gone, so you can split across and down as far as you like. Files, terminals and previews can sit in panes beside a chat, and a pane can be moved by its header or closed from its menu. Moving or collapsing a pane keeps its terminal running and its edit drafts.
- **Per-bot MCP server scope**: in a bot's settings › Access, choose which MCP servers each bot may use; revoking one refuses that bot's calls at once. A new bot chat follows its scope from before its first message.
- **GitHub Actions run waits**: Settings › Schedules can start a schedule "when a GitHub Actions run finishes". A wait fires once and leaves a receipt saying whether the event arrived or the deadline passed.
- **Results from workers on other computers**: from the item view, bring in what a worker on a paired computer produced, check its SHA-256 and origin, preview it, share it or recall it. A recalled result can no longer be read.

### Fixed

- **Bot chat accounts**: a bot chat now gets its backend's default account, so Send is no longer disabled while an account exists.
- **Resent bot item replies**: an item reply resent with the same request ID after a lost answer is no longer refused as a duplicate, and an empty request ID can no longer get around the daily request limit.
- **Schedule wait deadlines**: a wait deadline that arrives during a test run is no longer skipped, and a deadline right after the app opens is checked again. Slack events are handled once even across restarts.
- **Skill pack rollback**: a skill pack update that fails partway restores every file it wrote and never follows a link to touch files outside the repository.
- **First frame**: the composer no longer shifts a few pixels on the first frame when the app opens.

## [0.3.0] - 2026-12-02

이번 업데이트는 파일 트리의 다중 선택·이동과 충돌에도 안전한 자동 저장, 저장공간·리소스 관리, 봇 하네스 개선, 터미널 설정·키맵, 집중 모드 알림과 시각 효과 줄이기를 담습니다.

### 추가

- **파일 트리 다중 선택과 이동**: 여러 파일과 폴더를 함께 골라 다른 폴더로 옮기고, 토스트의 되돌리기로 그 이동만 되돌릴 수 있습니다. 되돌리기는 옮긴 항목만 제자리로 돌리고, 그 이름을 차지한 다른 파일은 건드리지 않습니다.
- **충돌에도 안전한 자동 저장**: 편집 중 자동 저장이 다른 프로그램의 동시 쓰기와 부딪히면 양쪽 내용을 모두 지킵니다. 저장하지 못한 초안은 창을 닫거나 새로고침해도 돌아오며, 저장은 파일 속성·인코딩·줄바꿈을 조용히 바꾸지 않습니다.
- **setup 스크립트 승인**: 워크트리의 setup 스크립트가 승인한 내용과 다르면 실행하지 않고 다시 묻습니다. 승인은 호스트 컴퓨터의 사람만 할 수 있고, 승인 창에 보여 준 바로 그 내용만 실행합니다.
- **저장공간·리소스 관리**: 상태 표시줄의 리소스 팝오버에서 작업공간별 메모리와 디스크 사용량을 보고, 정리 목록에서 오래된 작업공간 제거, 작업공간 재우기, 남은 프로세스 끝내기를 할 수 있습니다. 자동 정리 규칙과 터미널 기록·임시 파일 정리도 더했습니다.
- **봇 메모리 관리**: 봇 메모리의 각 줄이 어디서 왔는지 기록하고, 정리는 기록만 남기며 되돌릴 수 있습니다. 비밀값은 이력에서 가립니다.
- **터미널 설정과 키맵**: 터미널 글자 크기와 색을 정하고 Ghostty·Kitty·Warp 설정을 가져올 수 있으며, 키맵 파일로 단축키를 바꿀 수 있습니다. 분할한 터미널은 어느 칸이든 다시 나눌 수 있습니다.
- **집중 모드 알림과 시각 효과 줄이기**: 집중 모드 중에는 앱 알림음을 건너뛰고, 알림음으로 내 소리 파일을 고를 수 있으며, 시각 효과 줄이기로 애니메이션을 줄일 수 있습니다.

### 변경

- **작업공간 삭제는 실제 삭제**: 작업공간을 지우면 백업 사본을 만들지 않고 실제로 지웁니다. 대신 저장하지 않은 변경, 기본 브랜치에 들어가지 않은 커밋, 실행 중인 프로세스가 있으면 작업공간을 남기고, 지우기 전에 두 번째 확인을 받습니다.
- **모든 백엔드에서 유휴 탭 재우기**: 오래 쓰지 않은 탭을 재워 메모리를 아끼는 동작이 모든 에이전트 백엔드에서 같게 동작합니다.

### 수정

- **봇 지침 전달**: omp가 아닌 백엔드와 Windows에서도 봇 지침이 그대로 전달되고, 재시작 뒤 다시 온 워커 보고가 결과를 두 번 쓰지 않습니다.
- **사용 한도 대기**: 한도에 걸린 턴은 리셋 시각을 기억해 재시작 뒤에도 그 시각까지 재시도를 미루고, 일찍 풀리면 바로 이어 갑니다.
- **원격 탭의 설정 파일**: 키맵·터미널 설정·알림음 파일을 원격 탭이 아닌 이 컴퓨터에서 읽고, 파일이 바뀌면 알아챕니다.

<!-- en -->

This update brings multi-select and move in the file tree, conflict-safe autosave, storage and resource management, bot harness improvements, terminal settings and keymaps, and focus-mode notifications with reduced visual effects.

### Added

- **Multi-select and move in the file tree**: select several files and folders, move them into another folder, and undo exactly that move from its toast. Undo puts back only what was moved and never moves another file that took its name.
- **Conflict-safe autosave**: when autosave meets a concurrent write from another program, both versions are kept. A draft that could not be saved comes back after closing the window or reloading, and saving never silently changes file attributes, encoding or line endings.
- **Setup script approval**: a worktree setup script that differs from what you approved is not run until you are asked again. Only a person on the host computer can approve, and exactly the content shown in the approval dialog is run.
- **Storage and resource management**: the status bar's resource popover shows memory and disk use per workspace, and its cleanup list removes old workspaces, puts workspaces to sleep and ends leftover processes. Automatic cleanup rules and cleanup of terminal history and temporary files are new too.
- **Bot memory management**: each line of a bot's memory records where it came from, cleanup only leaves a record and can be undone, and secrets are masked in its history.
- **Terminal settings and keymaps**: set the terminal font size and colors, import Ghostty, Kitty or Warp settings, and change shortcuts with a keymap file. Any pane of a split terminal can be split again.
- **Focus-mode notifications and reduced visual effects**: app notification sounds are skipped during focus mode, you can choose your own sound file, and Reduce visual effects tones down animations.

### Changed

- **Deleting a workspace really deletes it**: deleting a workspace no longer makes a backup copy. Instead a workspace with unsaved changes, commits not in the default branch or running processes is kept, and a second confirmation comes before deletion.
- **Idle tab sleep on every backend**: putting long-unused tabs to sleep to save memory now works the same on every agent backend.

### Fixed

- **Bot instructions**: bot instructions now reach non-omp backends and Windows intact, and a worker report that arrives again after a restart no longer writes its result twice.
- **Usage limit waits**: a turn held by a usage limit remembers its reset time, keeps waiting until then after a restart, and resumes as soon as the limit lifts early.
- **Settings files with remote tabs**: keymap, terminal settings and notification sound files are read from this computer rather than a remote tab, and changes to them are picked up.

## [0.2.0] - 2026-12-02

이번 업데이트는 여러 계정을 직접 추가해 나눠 쓰는 계정 관리, 역할별 모델을 정하는 설정 → 오케스트레이션 메뉴, 그리고 Orca 방식으로 새로 만든 채팅 화면을 담습니다.

### 추가

- **여러 계정 관리(1:N)**: 설정 → 계정에서 Claude Code, Codex, Antigravity, OMP, 직접 LLM API 계정을 여러 개 추가하고 이름 바꾸기, 확인, 사용 중지, 제거를 할 수 있습니다. 자동 로그인은 없어서 사용자가 추가한 계정만 보이며, 각 계정은 따로 격리된 CLI 홈·OMP 프로필·암호화된 API 키로 저장됩니다.
- **설정 → 오케스트레이션**: 조율(Coordinator), 워커, 리뷰, 빠른 보조 역할마다 쓸 계정과 모델을 정하고, 속도 제한·한도 소진·인증 오류·과부하·사용 불가 때 차례로 넘어갈 자동 폴백 순서를 만들 수 있습니다. 정하지 않은 역할은 조율 모델을 따릅니다.
- **채팅 입력란의 조율 모델 선택**: 입력란의 모델 선택 하나로 조율 계정과 모델을 바꿉니다. 계정을 바꾸거나 계정이 중지·제거되어도 이전 대화를 그대로 이어받고, 재시작 뒤에도 유지됩니다.
- **Orca 방식 채팅 화면**: 작업 카드와 구분선, 접고 펼치는 추론·도구 행(종료 코드, MCP 서버/도구 표시), 재시작·CI·컴퓨터 사용 안내를 담은 이벤트 행, 새 코드 블록, 대화의 이미지를 넘겨 보는 갤러리, 스트리밍 답변의 단어가 제자리에서 떠오르는 표시를 더했습니다.
- **승인·질문 카드와 입력란 메뉴**: 승인 카드는 첫 Tab으로 기본 답을 고르고 긴 인수를 세 줄과 "자세히"로 보여 줍니다. 질문 카드는 접을 수 있고 단계를 알려 주며, ↑/↓로 답을 고르고 ←/→로 질문을 넘깁니다. `/`와 `@` 메뉴는 그룹 제목과 두 줄 행으로, 컨텍스트 링은 고리 모양으로 바뀌었습니다.

### 변경

- **대화 찾기**: 찾기가 화면에 보이는 글 그대로를 세고, 접힌 프롬프트·닫힌 상세·코드 블록 안의 일치도 펼쳐 보여 줍니다. 색인은 조금씩 나눠 읽어 5만 개 메시지에서도 입력이 막히지 않습니다.
- **읽던 자리 유지**: 탭 전환, 메시지 도착, 화면 분할에도 읽던 행이 제자리에 남고, 돌아오면 첫 새 행으로 이동합니다. 최신 출력이 가까우면 "최신으로" 버튼을 띄우지 않습니다.
- **더 가벼운 첫 화면**: 열 때만 그리는 도구 본문과 단어 페이드를 나중에 불러와 첫 화면 번들을 약 33 KB 줄였습니다.

### 수정

- **계정 전환과 대화 이어받기**: 진행 중인 턴, 저장된 대화, 폴더로 연 창, 슬래시 입력, WSL 탭에서 계정을 바꿔도 이전 대화가 끊기지 않습니다.
- **채팅 표시**: 높이가 정해진 카드가 동작 줄을 가리지 않고, 터치에서도 메시지 시각이 보이며, 답변 목록이 입력한 번호를 지킵니다.

<!-- en -->

This update brings multi-account management where you add each account yourself, a Settings → Orchestration menu for per-role models, and a chat view rebuilt in the Orca style.

### Added

- **Multiple accounts (1:N)**: in Settings → Accounts you can add several Claude Code, Codex, Antigravity, OMP and direct LLM API accounts, and rename, verify, disable or remove them. There is no automatic sign-in: only accounts you add appear, and each is kept in its own isolated CLI home, OMP profile or encrypted API key.
- **Settings → Orchestration**: choose the account and model for the Coordinator, Worker, Review and Fast helper roles, and build an automatic failover order that steps through backups on rate limits, exhausted quota, auth errors, overload or unavailability. A role left unset follows the Coordinator.
- **Coordinator model in the chat composer**: one model picker in the composer switches the Coordinator account and model. Switching accounts, or an account being disabled or removed, carries the earlier conversation over, and it survives a restart.
- **Orca-style chat view**: work cards and dividers, collapsible reasoning and tool rows (with exit codes and MCP server / tool), event rows for restart, CI and computer-use notices, new code blocks, an image gallery to page through a conversation's pictures, and new words of a streaming reply fading in where they land.
- **Approval and question cards, composer menus**: the approval card picks its default answer on the first Tab and shows long arguments as three lines with "Details". The question card folds, shows its step, moves between answers with ↑/↓ and between questions with ←/→. The `/` and `@` menus use group titles and two-line rows, and the context ring is drawn as a ring.

### Changed

- **Find in conversation**: Find counts the text as it appears on screen and opens folded prompts, closed details and code blocks to show a match. The index is read in small slices, so typing stays responsive even with 50,000 messages.
- **Keeping your place**: the row you were reading stays put across tab switches, new messages and splits, and coming back takes you to the first new row. "Jump to latest" stays hidden while the latest output is close.
- **Lighter first screen**: tool bodies drawn only when opened and the word fade now load later, cutting about 33 KB from the first-screen bundle.

### Fixed

- **Account switching and conversation carryover**: switching accounts during a running turn, in a saved conversation, a window opened on a folder, a slash command or a WSL tab no longer drops the earlier conversation.
- **Chat display**: fixed-height cards no longer hide their action row, message times show on touch, and reply lists keep the numbers you typed.

## [0.1.3] - 2026-12-01

이번 업데이트는 왼쪽 사이드바를 레일과 목록 2단으로 나누고, 분할한 터미널이 원래 셸의 현재 폴더에서 시작하게 하며, Codex 탭의 Ask·승인 모드와 Antigravity 1.5.20 연동을 고칩니다.

### 추가

- **2단 왼쪽 사이드바**: 왼쪽에 좁은 레일이 생겨 세션, 모든 세션, 질문함, 에이전트, 예약, 통계, 휴대폰, 설정, 도움말로 바로 이동합니다. 목록을 숨겨도 레일은 남고, 질문함의 답하지 않은 질문 수와 확인이 필요한 세션 수를 배지로 보여 줍니다. 좁은 창과 860px보다 좁은 터치 태블릿에서는 기존처럼 목록을 드로어로 엽니다.
- **터미널 분할 폴더 이어받기**: 터미널을 오른쪽이나 아래로 나누면 새 터미널이 원래 셸의 지금 폴더에서 시작합니다. 셸이 끝났거나 그 폴더가 사라지거나 바뀌었으면, 그리고 Windows에서는 탭의 폴더에서 시작합니다.

### 수정

- **Codex 탭 승인 모드**: Codex CLI 0.171·0.172에서 Ask, 자동 승인, 읽기 전용 모드가 첫 메시지나 재개에서 실패하던 문제를 고쳤습니다. Ask는 모든 명령과 파일 변경을 승인 카드로 묻고, 쓰기는 작업 폴더 안으로 한정합니다. Stop, 재시작, "이 세션 동안" 승인도 바르게 동작하며, Windows에서는 세션 승인을 지원하지 않으면 이번 1회 승인으로 보냅니다.
- **Antigravity 1.5.20 연동**: agy 1.5.20에서 Antigravity 탭의 모든 턴이 실패하던 문제를 고쳤습니다. Ask와 읽기 전용은 agy가 엄격한 권한을 확인한 뒤에만 메시지를 보내고, 도구 실행을 카드로 보여 주며, 보내지 못한 첫 메시지는 재시작 뒤에도 남습니다.
- **닫은 탭 다시 열기**: 닫은 Antigravity, Claude, Codex 탭을 다시 열면 "Invalid session path" 없이 원래 백엔드와 대화로 이어집니다.
- **좁은 창 레이아웃**: 800px 창의 PR 페이지에서 목록이 상세를 좁히지 않고, 넓힌 창의 임시 패널이 채팅 폭을 지킵니다.

<!-- en -->

This update splits the left sidebar into a rail and a list, starts a split terminal in the original shell's current folder, and fixes Codex tab Ask/approval modes and Antigravity 1.5.20 support.

### Added

- **Two-column left sidebar**: a narrow rail on the left takes you straight to Sessions, All sessions, Questions, Agents, Schedules, Stats, Phone, Settings and Help. It stays when you hide the list, and badges show unanswered questions and sessions that need your attention. Narrow windows and touch tablets under 860px still open the list as a drawer.
- **Split terminal keeps its folder**: splitting a terminal right or down starts the new terminal in the original shell's current folder. If the shell has ended or its folder is gone or replaced, and on Windows, it starts in the tab's folder.

### Fixed

- **Codex tab approval modes**: Ask, auto-approve and read-only no longer fail on the first message or on resume with Codex CLI 0.171 and 0.172. Ask now asks about every command and file change with an approval card and keeps writes inside the working folder. Stop, restart and "for this session" approvals work, and on Windows a session approval that Codex does not offer is sent as a one-time approval.
- **Antigravity 1.5.20**: every turn in an Antigravity tab no longer fails with agy 1.5.20. Ask and read-only send your message only after agy confirms strict permissions, tool runs show as cards, and an unsent first message survives a restart.
- **Reopening closed tabs**: reopening a closed Antigravity, Claude or Codex tab resumes its original backend and conversation instead of failing with "Invalid session path".
- **Narrow window layout**: on an 800px window the PR page list no longer squeezes the details, and a temporary panel in a widened window keeps the chat's width.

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
