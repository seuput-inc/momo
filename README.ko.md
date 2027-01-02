<div align="center">

[English](README.md) · **한국어**

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="resources/brand/wordmark-dark.svg">
  <img src="resources/brand/wordmark-light.svg" alt="Momo" height="64">
</picture>

**macOS와 Windows에서 여러 AI 에이전트에게 동시에 일을 맡기고 한곳에서 결과를 검토하세요.**

<a href="https://github.com/seuput-inc/momo/releases/latest/download/momo-mac-arm64.dmg"><img src="resources/brand/download-macos.svg" alt="macOS(Apple Silicon)용 다운로드" width="280" height="64"></a>
<a href="https://github.com/seuput-inc/momo/releases/latest/download/momo-windows-setup.exe"><img src="resources/brand/download-windows.svg" alt="Windows(x64)용 다운로드" width="280" height="64"></a>

[![최신 릴리스](https://img.shields.io/github/v/release/seuput-inc/momo?style=flat-square&color=F5654D)](https://github.com/seuput-inc/momo/releases/latest)
![macOS와 Windows](https://img.shields.io/badge/platform-macOS%20%C2%B7%20Windows-F5654D?style=flat-square)
[![Apache-2.0 라이선스](https://img.shields.io/badge/license-Apache--2.0-F5654D?style=flat-square)](LICENSE)

<sub>한국어 · 영어 UI 지원 · Rust 코어(<code>momo-core</code> + Tauri 2) · Apache-2.0 오픈소스</sub>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/media/hero-dark.webp">
  <img src="docs/media/hero.webp" alt="선택형 질문, 병렬 작업, 작업 보드가 보이는 Momo 세션" width="880">
</picture>

<sub>가상 프로젝트 데이터로 구성한 워크스페이스 예시입니다.</sub>

</div>

## 탭마다 런타임 선택

**Claude Code**, **Codex**, **Antigravity**, **Direct API**, 선택 사항인 [`omp`](https://github.com/can1357/oh-my-pi)를 나란히 실행하세요. 입력창에서 런타임과 모델을 고를 수 있습니다. Direct API로 OpenAI, Anthropic, Gemini, OpenRouter 또는 직접 설정한 OpenAI 호환 엔드포인트에 연결할 수 있습니다.

## 채팅에서 작업 확인

- **작업상자** — Manus 스타일의 세로 타임라인에서 단계별 상태를 확인하세요. 도구 이름과 작업 내용을 한 줄짜리 칩에 표시합니다. 편집 단계를 펼치면 그 자리에서 변경 내역(diff)을 볼 수 있습니다. 기본 접힘 상태에서는 최근 세 줄이 실시간으로 갱신되고 그 앞 단계는 반 줄만 흐리게 보입니다.
- **시각 자료** — 에이전트가 `Diagram`(Mermaid·SVG), `Media`, `File`, `Diff`, `Chart`, `Table`, `Stat`, `Model3D`, `ImageCompare`(전/후 비교 슬라이더) 등 [`momo_ui` 컴포넌트 34종](resources/gui-bridge/modes/a2ui-catalog.json)을 조합해 답변에 넣습니다. 전체를 감싸는 테두리 없이 각 자료가 대화 사이에 바로 표시됩니다.
- **질문과 봇 카드** — 대화에 표시된 질문에서 선택지를 고르거나 답을 입력하세요. 그룹 대화방에서는 이 컴퓨터나 페어링한 컴퓨터의 봇이 보낸 질문에 입력창 위에서 바로 답할 수 있습니다. 봇의 작업 메모, 다른 봇에 보낸 요청, 자동화 결과도 같은 형식으로 표시합니다. 권한 요청은 별도 카드에서 승인합니다. 봇이 그룹 이전을 요청하면 봇 관리 창을 열지 않아도 원래 컴퓨터의 데스크톱 앱에 승인 카드가 나타납니다.
- **첨부 파일** — 파일을 선택하거나 붙여넣거나 끌어 놓으면 지울 수 있는 파일명 칩이 생깁니다. 직접 입력한 경로만 글에 남습니다. 파일만 보내도 됩니다.

## 워크스페이스 구성

상단 탭을 끌어 순서를 정하세요. 봇 홈 탭과 봇 페이지 탭에는 프로필 사진이 보이고 작업 중에는 회전 아이콘이 함께 표시됩니다. 답변이 와도 탭 위치가 바뀌지 않고 재시작하거나 다시 연결해도 순서가 유지됩니다. 채팅, 파일, 터미널, 미리보기를 가로나 세로로 나누고, Git 워크트리를 분리해 여러 작업을 동시에 진행할 수 있습니다.

<table>
<tr>
<td width="50%" valign="top"><b>작업 보드</b><br>여러 세션에서 실행 중인 워커, 답변이 필요한 질문, 변경 사항을 한눈에 확인하세요.<br><a href="docs/media/split-board.webp"><img src="docs/media/split-board.webp" alt="여러 세션을 분할해 연 화면과 작업 보드" width="100%"></a></td>
<td width="50%" valign="top"><b>오른쪽 패널</b><br>프로젝트 채팅 옆에서 작업, 탐색기(파일), 에이전트, 소스 제어(변경 사항), 검사, 터미널, 미리보기를 열 수 있습니다.<br><picture><source media="(prefers-color-scheme: dark)" srcset="docs/media/files-dark.webp"><img src="docs/media/files.webp" alt="대화 옆에 열린 프로젝트 파일" width="100%"></picture></td>
</tr>
</table>

미리보기는 컴퓨터에 설치된 Chrome, Edge, Chromium을 순서대로 찾습니다. 유휴 탭은 절전 상태로 전환해 메모리를 확보하고, 재시작 후 중단된 작업을 이어갈 수 있습니다.

## 홈 레포에 프로젝트 기록 남기기

컴퓨터의 사이드바에서 **홈 레포**를 열고 쓰기 권한이 있는 비공개 GitHub 저장소를 연결하거나 새로 만드세요. 방화벽이 연결을 막으면 사서가 원본을 그대로 두고 안전하게 정리한 비공개 사본을 만들어 연결할 수 있습니다. 페어링한 컴퓨터는 각자 GitHub 권한을 확인한 뒤 연결됩니다.

프로젝트 결정, 작업 절차, 해결책을 Markdown으로 기록하세요. ⌘E(Windows에서는 Ctrl+E)로 읽기, 편집, 실시간 분할 미리 보기를 전환합니다. 제목과 태그를 자동 완성하고 언급된 문서를 링크로 연결하거나, 그래프에서 프로젝트나 문서를 중심으로 탐색하세요. ⌘K(Windows에서는 Ctrl+K)로 본문과 링크를 함께 반영한 검색 결과를 좁혀 미리 볼 수 있습니다.

문서가 바뀌면 수정한 부분만 다시 색인합니다. 에이전트는 이 색인에서 관련 문서를 찾습니다. 일반 채팅, 봇 채팅, 워커 세션에서 처음 검사를 통과한 작업부터 한국어와 영어 답변에서 해결책을 추립니다. 사서는 제안에 민감한 정보가 있는지 검사하고 제안이 3건 모이거나 10분이 지나면 정리합니다. 별도 작업에서 두 번 검증한 해결책은 스킬로 저장합니다.

**정리함**에서 다섯 가지 건강도 지표와 제안이 누락된 이유, 사서의 다음 실행 시각과 투표 현황을 확인하세요. **문서 자동 수정**을 누르거나 유휴 시간에 사서가 문서를 정리하도록 두세요. **되돌리기**로 이력을 유지하며 변경을 취소할 수 있습니다. 사서는 기본적으로 로컬 규칙을 따릅니다. AI를 쓰려면 **설정 › 오케스트레이션 › 홈 레포 사서**에서 모델을 선택하세요. 외부 에이전트를 읽기 전용으로 연결하려면 홈 레포 메뉴에서 **외부 MCP 복사**를 선택하세요.

## 봇에게 작업 맡기기

**Living-Face** 봇은 움직이는 표정으로 상태를 알립니다. 봇과 대화하면서 **할일목록**, **채팅**, **설정**을 열 수 있습니다. 채팅, 미리 보기, 음성에서 반복되거나 문장 부호가 붙은 `NO_REPLY` 표시를 숨기고 앞에 쓴 답변은 남깁니다.

- **병렬 작업** — 봇은 `momo_item`으로 작업 보드에서 할 일을 관리하고 독립된 작업을 여러 워커에게 동시에 맡깁니다. `momo_schedule`로 일회성·반복 작업을 예약할 수 있습니다. 예약한 기기에서 Momo가 실행 중이어야 합니다.
- **로컬 메모리** — `momo_memory`로 프로젝트 결정을 기록합니다. 봇은 `momo_recall`로 숨기거나 삭제한 대화를 제외하고 자신의 여러 세션에서 메시지와 링크를 찾습니다.
- **스킬과 MCP** — 봇은 반복해서 성공한 작업을 스킬로 만들고 버전과 실행 결과를 바탕으로 개선합니다(`momo_skill`). 모든 런타임이 Momo 자체 스킬 저장소와 MCP 서버 설정을 공유합니다.

[내장 스킬 팩 5종](resources/momo-builtin/builtin-packs.json)은 [pstack](resources/momo-builtin/pstack/), [ECC](resources/momo-builtin/ecc/), [Ponytail](resources/momo-builtin/ponytail/), [Interfaces](resources/momo-builtin/interfaces/), [Matt Pocock](resources/momo-builtin/matt/)입니다. [앱과 모바일 에뮬레이터](resources/momo-builtin/skills/), [정형 검증](resources/momo-builtin/formal/) 스킬도 제공합니다.

## 모델·계정·비용

- **모델 선택** — 공급자별로 모델을 찾아보세요. 여러 계정이나 런타임에서 제공하는 같은 모델은 한 줄로 표시합니다.
- **한도와 자동 전환** — 남은 한도와 초기화 시점에 따라 계정을 자동으로 순환합니다. 한 계정을 다 쓴 뒤 바꾸는 방식도 선택할 수 있습니다. 역할별 모델 풀은 여유 한도와 부하에 따라 작업을 나눕니다. 한도 소진이나 서비스 오류 시 다른 모델로 자동 전환하도록 역할별로 설정할 수 있습니다.
- **API 비용 환산** — 공급자가 보고한 비용은 0달러여도 우선 표시합니다. 금액이 없으면 [`pi-catalog`의 모델 129개 단가표](native/momo/crates/agent/src/agent/api-prices.json)를 바탕으로 구독·CLI 사용량을 모델별 공식 API 요금으로 환산합니다. 캐시 읽기·쓰기도 포함합니다. 일부만 계산되면 금액 앞에 `~`를 붙이고, 비용을 알 수 없으면 `—`로 표시합니다.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/media/models-dark.webp">
  <img src="docs/media/models.webp" alt="모델 설정과 계정별 사용 한도" width="680">
</picture>

## 여러 기기에서 작업하기

<table>
<tr>
<td width="65%" valign="top"><b>Windows와 원격 컴퓨터</b><br>Windows에서는 등록된 WSL 배포판에서 프로젝트를 실행할 수 있습니다. 내 Tailscale 네트워크를 통해 Momo가 실행 중인 <a href="docs/remote-devices.ko.md">다른 컴퓨터</a>에도 연결할 수 있습니다.<br><picture><source media="(prefers-color-scheme: dark)" srcset="docs/media/devices-dark.webp"><img src="docs/media/devices.webp" alt="기기 및 연결 설정" width="100%"></picture></td>
<td width="35%" valign="top"><b>모바일 웹(베타)</b><br><a href="docs/mobile-web.ko.md">모바일 웹을 켜고</a> 허용된 Tailscale 계정으로 휴대폰에서 세션을 제어하세요. 기본값은 꺼짐입니다.<br><a href="docs/media/phone.webp"><img src="docs/media/phone.webp" alt="휴대폰 브라우저에서 연 세션" width="65%"></a></td>
</tr>
</table>

## 설치와 첫 실행

위에서 설치 파일을 다운로드하고 실행 전에 [SHA-256 확인 방법](SECURITY.md#signing-and-first-launch)에 따라 릴리스의 값과 비교하세요.

- **macOS 14 이상(Apple Silicon)** — `momo-mac-arm64.dmg`를 열고 Momo를 응용 프로그램 폴더로 옮기세요. Momo는 자체 서명했으며 Apple 공증을 받지 않았습니다. 첫 실행이 차단되면 경고를 닫고 **시스템 설정 → 개인정보 보호 및 보안 → 그래도 열기**를 선택하세요.
- **Windows 10/11 x64** — `momo-windows-setup.exe`를 실행하세요. 설치 파일은 서명되지 않았습니다. SmartScreen 경고가 뜨면 검증한 파일에 한해 **추가 정보 → 실행**을 선택하세요. 스마트 앱 컨트롤이 설치를 차단할 경우 앱별 예외를 설정할 수 없습니다.

사용할 CLI에 로그인하거나 Direct API 키를 추가하세요. OMP 세션에는 [omp 19.9.0 이상](src/shared/omp-minimum.json)과 Bun 1.4.4 이상이 필요합니다. 필요한 경우 Momo가 [검증된 omp 버전](src/shared/omp-tested.json)을 설치합니다. 프로젝트를 열기 전에 도구 권한을 확인하세요. 선택한 런타임과 연결한 서비스에 프롬프트, 첨부 파일, 도구 실행 결과가 전달될 수 있습니다.

### 로컬 데이터

| 플랫폼 | 앱 데이터 | 사용자 설정 | Git 워크트리 |
|---|---|---|---|
| macOS | `~/Library/Application Support/momo` | `~/.momo` | `~/momo/workspaces` |
| Windows | `%APPDATA%\momo` | `%USERPROFILE%\.momo` | `%USERPROFILE%\momo\workspaces` |

사용자 설정 폴더의 `skills/`에 스킬을, `bots/`에 봇을, `mcp.json`에 MCP 서버 설정을 저장합니다. 프로젝트별로 `.momo/skills/`와 `.momo/mcp.json`도 사용할 수 있습니다.

## 소스에서 빌드하기

Git, Bun, [지정된 Rust 툴체인](native/momo/rust-toolchain.toml)을 설치하세요. Windows에서는 개발자 모드를 켜고 [Windows 개발 환경 안내](docs/windows-dev.md)에 따라 MSVC와 심볼릭 링크를 설정하세요.

```bash
git clone -c core.symlinks=true https://github.com/seuput-inc/momo.git
cd momo
bun install --frozen-lockfile
bun run dev
```

`bun run dev`는 필요에 따라 네이티브 실행 파일과 Tauri 호스트를 빌드하고, 변경 사항을 바로 반영하는 렌더러를 별도 `momo-dev` 프로필로 실행합니다.

릴리스 워크플로는 Windows `agentctl` 테스트 실행 파일을 한 번만 빌드하고 10개 그룹이 각각 SHA-256을 확인한 뒤 병렬로 테스트합니다. Windows 앱 테스트 여섯 그룹은 빌드 중에 준비하고 서비스 테스트는 실행 파일이 준비되는 즉시 시작합니다. macOS에서는 Clippy가 네이티브 빌드 대상과 테스트 코드를 병렬로 검사합니다. 빌드 대상 검사가 끝나면 패키지 앱의 실행을 확인하고, 테스트 코드 검사가 끝나면 서명된 앱의 업데이트를 확인합니다. 메모리 업그레이드 검사 후에는 Tauri 호스트와 미리보기 테스트를 병렬로 실행합니다. Windows `agentctl`과 macOS의 Rust 테스트 세 그룹은 정리 전에 증분 컴파일 결과를 따로 저장합니다.

- [Rust 워크스페이스](native/momo/Cargo.toml) (`bun run build:native`) — `momo-agent`, `momo-agentctl`, `momo-base`, `momo-checks`, `momo-cli`, `momo-core`, `momo-remote`, `momo-services`, `momo-shellenv`, `momo-sysproxy`.
- [별도 Tauri 빌드](native/momo/crates/tauri-shell/Cargo.toml) (`bun run build:tauri`) — `momo-tauri-shell`과 의존 크레이트 `momo-shell`, `momo-shell-preview`.

## 문서

- [모바일 웹](docs/mobile-web.ko.md) · [원격 기기](docs/remote-devices.ko.md) · [업데이트](docs/updates.ko.md) · [문제 해결](docs/troubleshooting.ko.md) · [Windows 개발 환경](docs/windows-dev.md)
- [작업 보드](docs/work-board-design.md) · [작업상자](docs/work-card-design.md) · [시각 자료](docs/design/a2ui.md) · [개발 규칙](AGENTS.md) · [변경 기록](CHANGELOG.md) · [v0.18.80](CHANGELOG.md#01880---2027-01-02)

## 기여 · 보안 · 라이선스

[기여하기](CONTRIBUTING.md) · [보안](SECURITY.md) · [Apache License 2.0](LICENSE) · [고지(NOTICE)](NOTICE) · [서드파티 고지](THIRD_PARTY_NOTICES.txt) · [`momobot` MIT 라이선스](LICENSES/MIT-momobot.txt)

만든 사람 [@SeuPut0705](https://github.com/SeuPut0705)
