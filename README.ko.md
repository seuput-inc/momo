<div align="center">

[English](README.md) · **한국어**

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="resources/brand/wordmark-dark.svg">
  <img src="resources/brand/wordmark-light.svg" alt="Momo" height="64">
</picture>

**macOS와 Windows를 위한 Rust 기반 멀티 에이전트 데스크톱 스튜디오.**

<a href="https://github.com/seuput-inc/momo/releases/latest/download/momo-mac-arm64.dmg"><img src="resources/brand/download-macos.svg" alt="macOS(Apple Silicon)용 다운로드" width="280" height="64"></a>
<a href="https://github.com/seuput-inc/momo/releases/latest/download/momo-windows-setup.exe"><img src="resources/brand/download-windows.svg" alt="Windows(x64)용 다운로드" width="280" height="64"></a>

[![최신 릴리스](https://img.shields.io/github/v/release/seuput-inc/momo?style=flat-square&color=F5654D)](https://github.com/seuput-inc/momo/releases/latest)
![macOS와 Windows](https://img.shields.io/badge/platform-macOS%20%C2%B7%20Windows-F5654D?style=flat-square)
[![Apache-2.0 라이선스](https://img.shields.io/badge/license-Apache--2.0-F5654D?style=flat-square)](LICENSE)

<sub>한국어 · 영어 UI 지원 · Rust 코어(`momo-core` + Tauri 2) · Apache-2.0 오픈소스</sub>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/media/hero-dark.webp">
  <img src="docs/media/hero.webp" alt="Peach-Orb 타이틀바, 입력창 런타임 선택기, 접이식 도구·diff 카드, 인라인 비주얼, 실시간 작업 보드가 함께 보이는 Momo 데스크톱 워크스페이스" width="880">
</picture>

<sub>예제 프로젝트 데이터로 클린 Momo 빌드에서 캡처했습니다. 실제 계정이나 저장소 데이터가 아닙니다.</sub>

</div>

## 세 가지 에이전트 런타임, 벤더 종속 없음

Momo의 Rust 코어(`trait AgentAdapter`)는 세 가지 런타임 계열을 한 화면에서 실행합니다. 탭마다 입력창에서 바로 전환할 수 있습니다:

- **프로바이더 CLI** — 로컬에 설치된 Claude Code, Codex, Antigravity CLI와 기존 인증을 그대로 사용합니다.
- **직접 LLM API** — 래퍼 CLI 없이 OpenAI, Anthropic, Gemini, OpenRouter 및 사용자 정의 OpenAI 호환 엔드포인트에 직접 연결합니다.
- **선택적 `omp` 어댑터** — 스톡 [`omp`](https://github.com/can1357/oh-my-pi)의 확장·세션 생태계가 필요할 때 포크나 수정 없이 그대로 구동합니다.

## 병렬 에이전트 워크플로에 맞춘 설계

<table>
<tr>
<td width="50%" valign="top"><b>Orca 스타일 네이티브 UX &amp; 분할 화면</b><br>Windows와 macOS 모두 통합 단일 커스텀 타이틀바를 제공하며, 최대 4개 세션을 나란히 열고 Git 워크트리와 실시간 작업 보드에서 서브에이전트·할 일·검사·diff를 추적합니다. 멀티 세션 유휴 최대 절전(hibernation)과 Rust 프로세스 트리 메모리 가드가 긴 세션도 가볍게 유지합니다.<br><a href="docs/media/split-board.webp"><img src="docs/media/split-board.webp" alt="여러 에이전트 세션을 나란히 띄운 Momo 분할 화면과 실시간 작업 보드" width="100%"></a></td>
<td width="50%" valign="top"><b>리치 네이티브 채팅 UI &amp; 워크스페이스 패널</b><br>인라인 HTML 비주얼, 접이식 도구·diff 카드, 승인 카드, 뷰포트 점프 레일, 읽지 않음 표시기, 링크 미리보기 카드를 지원하며, 대화 옆에서 파일·변경 사항·미리보기·터미널을 바로 엽니다.<br><picture><source media="(prefers-color-scheme: dark)" srcset="docs/media/files-dark.webp"><img src="docs/media/files.webp" alt="접이식 도구·diff 카드와 오른쪽 파일 패널이 함께 열린 Momo 채팅 화면" width="100%"></picture></td>
</tr>
<tr>
<td width="50%" valign="top"><b>오토파일럿 &amp; 리빙 페이스 봇</b><br>오토파일럿은 프로젝트의 <code>AUTOPILOT.md</code>를 기준으로 전용 Git 워크트리에서 감사 → 구현 → 검증 → 커밋을 반복합니다(<a href="docs/autopilot.ko.md">작동 방식</a>). 내장 리빙 페이스(Living-Face) 봇은 예약·백그라운드 어시스턴트에 애니메이션 표정을 제공합니다(<a href="LICENSES/MIT-momobot.txt"><code>momobot</code></a> MIT 라이선스 적용).<br><a href="docs/media/autopilot.webp"><img src="docs/media/autopilot.webp" alt="작업 보드의 오토파일럿 사이클과 리빙 페이스 봇 카드가 표시된 Momo 화면" width="100%"></a></td>
<td width="50%" valign="top"><b>모델, 런타임 및 계정</b><br>프로바이더 CLI, 직접 LLM API 키, 여러 구독 계정의 실시간 사용량 한도를 한곳에서 관리하고 용도별 모델 역할을 빠르게 구성합니다.<br><picture><source media="(prefers-color-scheme: dark)" srcset="docs/media/models-dark.webp"><img src="docs/media/models.webp" alt="에이전트 런타임, 프로바이더 계정 및 사용량 한도를 관리하는 Momo 설정 화면" width="100%"></picture></td>
</tr>
<tr>
<td width="50%" valign="top"><b>Windows WSL 실행 호스트 &amp; 원격 기기</b><br>Windows에서는 이미 등록된 기존 WSL 배포판 안에서 세션을 실행할 수 있습니다. Momo는 기존 WSL 배포판이나 설정을 수정하지 않으며 컨테이너를 사용하지 않습니다. 또한 내 Tailscale 네트워크로 다른 컴퓨터의 세션도 제어합니다(<a href="docs/remote-devices.ko.md">연결 방법</a>).<br><picture><source media="(prefers-color-scheme: dark)" srcset="docs/media/devices-dark.webp"><img src="docs/media/devices.webp" alt="Windows WSL 실행 호스트, Tailscale 원격 기기, SSH, 모바일 웹을 설정하는 Momo 화면" width="100%"></picture></td>
<td width="50%" valign="top"><b>모바일 웹 (베타, 기본값 꺼짐)</b><br>내 Tailscale 네트워크를 통해 휴대폰에서 실행 중인 작업을 지시하고 선택적 푸시 알림을 받습니다(<a href="docs/mobile-web.ko.md">설정 방법</a>).<br><a href="docs/media/phone.webp"><img src="docs/media/phone.webp" alt="폭 390px 모바일 뷰포트에서 실행 중인 Momo 세션을 제어하는 화면" width="45%"></a></td>
</tr>
</table>

### 그 밖에 포함된 기능

- **재시작 복구 및 유휴 절전.** 종료·충돌·업데이트 후에도 실행 중이던 작업을 이어가고, 유휴 탭은 Rust 프로세스 트리 메모리 가드 아래 안전하게 절전합니다.
- **로컬 메모리 및 내장 스킬.** 프로젝트별 결정과 맥락을 로컬에 저장·회상하며, [Ponytail](https://github.com/DietrichGebert/ponytail), [pstack](https://github.com/cursor/plugins/tree/main/pstack), [ECC](https://github.com/affaan-m/ECC) 스킬 팩을 포함합니다.
- **로컬 우선 개인정보 보호.** 세션·설정·인증 정보·메모리는 내 기기에만 보관되며 텔레메트리를 수집하지 않습니다. 모바일 웹과 원격 기기는 내 Tailscale 네트워크 안에서만 동작합니다.

## 설치 및 데이터 경로

1. 위 버튼으로 설치 파일을 **다운로드**하세요. macOS는 **Momo**를 응용 프로그램 폴더로 옮기고, Windows는 `momo-windows-setup.exe`를 실행합니다.
2. **실행** 후 원하는 런타임을 고르세요 — 프로바이더 CLI 로그인, 직접 API 키 입력, 또는 필요 시 스톡 `omp` 자동 설치를 지원합니다.

**첫 실행.** Momo는 자체 인증서로 서명했지만 Apple 공증은 받지 않았고 Windows 설치 파일은 서명되지 않아, 처음 한 번 경고가 뜹니다([이유와 다운로드 확인 방법](SECURITY.md#signing-and-first-launch)):

- **macOS:** Momo를 열고 경고를 닫은 뒤(휴지통으로 이동은 누르지 마세요), 약 1시간 안에 **시스템 설정 → 개인정보 보호 및 보안**에서 **그래도 열기**를 누르고 암호를 입력한 다음 **열기**를 선택하세요. macOS 15부터는 우클릭 → 열기로 넘어갈 수 없습니다.
- **Windows:** 브라우저가 자주 다운로드되지 않는 파일이라고 경고하면 파일을 유지하세요. **Windows의 PC 보호** 창에서 **추가 정보 → 실행**을 누르세요. **스마트 앱 컨트롤**이 켜져 있으면 서명되지 않은 설치 파일은 차단되고 앱별 예외가 없습니다.

**macOS 14+**(Apple Silicon) 또는 **Windows 10/11 x64**가 필요합니다.

**클린 스타트 데이터 경로:** Momo는 스톡 `omp`(`~/.omp`)와 완전히 분리된 독립 경로를 사용합니다:

| 플랫폼 | 사용자 데이터 | 로컬 설정 / 저장소 훅 |
|---|---|---|
| macOS | `~/Library/Application Support/momo` | `~/.momo` · 저장소 `.momo/` |
| Windows | `%APPDATA%\momo` | `%USERPROFILE%\.momo` · 저장소 `.momo/` |

## 소스에서 빌드하기

Bun, Git, 그리고 `native/momo/rust-toolchain.toml`에 지정된 Rust 툴체인이 필요합니다:

```bash
git clone https://github.com/seuput-inc/momo.git
cd momo
bun install
bun run dev
```

`bun run dev`는 첫 실행 시 Rust 워크스페이스(`momo-core`, `momo-tauri-shell`, `momo-cli`)를 빌드하고 독립된 `momo-dev` 프로필을 사용해 설치된 Momo와 충돌 없이 동작합니다.

## 문서

- [오토파일럿](docs/autopilot.ko.md) · [모바일 웹](docs/mobile-web.ko.md) · [원격 기기](docs/remote-devices.ko.md) · [업데이트](docs/updates.ko.md) · [문제 해결](docs/troubleshooting.ko.md) · [Windows 개발 환경](docs/windows-dev.md)
- 아키텍처 및 설계: [AGENTS.md](AGENTS.md) · [작업 보드 설계](docs/work-board-design.md) · [작업 카드 설계](docs/work-card-design.md) · [CHANGELOG.md](CHANGELOG.md)

## 코드 서명

Free code signing provided by SignPath.io, certificate by SignPath Foundation. Windows 릴리스는 이 저장소의 릴리스 워크플로에서만 빌드·서명됩니다. 서명 승인자, 서명 대상, 개인정보 정책은 [코드 서명 정책](CODE_SIGNING_POLICY.md)을 참고하세요.

## 기여 · 보안 · 라이선스

[기여하기](CONTRIBUTING.md) · [보안](SECURITY.md) · [Apache License 2.0](LICENSE) · [고지(NOTICE)](NOTICE) · [서드파티 고지](THIRD_PARTY_NOTICES.txt) · [`momobot` MIT 라이선스](LICENSES/MIT-momobot.txt)

만든 사람: [@SeuPut0705](https://github.com/SeuPut0705)
