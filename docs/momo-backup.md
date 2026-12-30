# 봇을 옮기기 전 Momo 복원본 만들기

**두 기기 모두 복사에 성공한 뒤에만 봇을 옮기세요. 되돌릴 때도 두 기기를 반드시 함께 복원하세요.** 한쪽만 되돌리면 봇 소유권과 작업 기록이 어긋날 수 있습니다. 두 복원본을 만드는 동안 양쪽에서 작업과 동기화를 멈춰 두세요.

1. 맥에서는 [momo-backup.command](../scripts/momo-backup.command), Windows에서는 [momo-backup.cmd](../scripts/momo-backup.cmd) 하나만 두 번 클릭하세요. 관리자 권한은 필요 없습니다. 먼저 **2**를 입력하고 Enter를 누르면 앱을 켠 채로 예상 용량만 볼 수 있습니다. 복원본이나 임시 목록을 만들지 않습니다.
2. 양쪽에서 작업을 저장하고 Momo를 완전히 종료하세요. 백그라운드에 남은 프로그램이 있으면 도구가 이름을 표시하고 중단합니다. 도구가 프로그램을 끄지는 않습니다.
3. 다시 두 번 클릭하고 **1**을 입력한 뒤 Enter를 누르세요. 공간이 충분한 외장 드라이브의 폴더를 고르세요. 맥은 소유권을 사용하는 APFS 또는 Mac OS 확장, Windows는 NTFS가 필요합니다. **맥의 BACKUP은 아래 별도 절차를 따르세요.** exFAT, 공유 폴더, 클라우드 동기화 폴더는 피하세요. Windows는 경로가 짧은 드라이브 최상위가 좋습니다.
4. 두 기기에서 마지막 줄에 **성공**이 나오면 각각의 저장 위치를 기록하세요. 실패했을 때 남은 `.partial` 폴더는 사용하지 마세요. 다시 실행하면 새 폴더가 생깁니다.

기본 복원본에는 기기 키와 로그인 정보도 들어 있습니다. 도구는 현재 사용자만 접근하도록 권한을 설정합니다. 복원본 자체를 암호화하지 않으므로 드라이브를 안전하게 보관하세요.

### 맥에서 소유권이 꺼진 BACKUP에 저장하기

**드라이브를 연결할 수 있는 사람은 복원본을 읽거나 바꿀 수 있습니다.** 소유자가 직접 정한 APFS 드라이브를 계속 안전하게 보관할 수 있을 때만 사용하세요. 인증 전용 파일을 빼도 일부 키와 토큰이 남을 수 있습니다.

1. 위 2단계까지 마친 뒤 터미널에서 `/usr/bin/perl `을 입력하고 공백 뒤에 `momo-backup.command` 파일을 끌어다 놓으세요.
2. 한 칸 띄고 `--backup "/Volumes/BACKUP" --allow-unowned`를 붙여 Enter를 누르세요. 저장할 폴더의 전체 경로와 이 옵션을 함께 지정해야 합니다. 일반 실행은 계속 거부합니다.
3. 성공 줄에 나온 `/Volumes/BACKUP/Momo-Mac-날짜-시각-고유번호`가 복원본입니다. 매번 새 폴더에만 쓰며 같은 이름이 있으면 중단합니다. 드라이브 설정은 바꾸지 않습니다. 폴더 안의 `excluded-login-files.txt`에 실제로 뺀 파일의 상대 경로가 한 줄씩 있습니다.

**무엇을 빼고, 복원 후 무엇을 다시 해야 하나요?**

| 제외하는 파일 | 복원 후 할 일 |
| --- | --- |
| 계정별 Codex `auth.json`, Claude Code `.credentials.json`, Antigravity `antigravity-oauth-token`, `profile/accounts/.vault`의 `master.key`와 `.enc` 파일 | 설정의 계정에서 해당 계정으로 다시 로그인하고 Direct API 키를 다시 입력하세요. 같은 맥의 키체인에 Claude 로그인이 남아 있을 수 있습니다. |
| OMP 계정과 `omp-agent`의 이전 `auth.json`, `dot-momo/mcp-auth.json`, `profile/update-token.bin` | 필요한 OMP 제공자와 MCP 서버에 다시 로그인하세요. 업데이트용 토큰을 쓰던 경우 다시 등록하세요. |
| `profile`의 `remote-identity.json`, `web-serve-secret.json`, `control/token`, `safe-storage.key` | **앱 실행 전** 아래 복원 5단계에서 같은 맥의 기기 키를 확인하세요. 제어 토큰과 웹 공유용 비밀값은 다시 만들어집니다. 웹 접속을 확인하세요. |
| `ai-memory`의 `auth-tokens` 안의 토큰, `auth-token`, `auth-header`, `auth.json` | 5단계에서 같은 맥의 서비스 인증 파일을 되돌리세요. 필요하면 연결한 서버와 제공자의 인증을 갱신하세요. |

**남는 정보**도 있습니다. 대화, 기억, 보드, 첨부, 방 기록과 계정 목록을 보존합니다. OMP의 `agent.db`와 부속 파일에는 설정 외에 제공자 키와 MCP 로그인 토큰도 들어갈 수 있습니다. `models.yml`, `config.toml`, `.claude.json`, `mcp.json`, `.env`, 웹 쿠키와 저장소, 대화나 첨부에 직접 넣은 비밀값도 그대로 남을 수 있습니다. 도구는 정해진 경로만 제외하며 파일 내용을 검사하거나 편집하지 않습니다. 이 정보까지 보호해야 하면 사용자 전용 권한을 적용할 수 있는 안전한 위치에 저장하세요.

### 종료 후에도 ai-memory가 표시될 때

Momo와 별도로 실행되는 서비스입니다. 본인 계정의 기본 설치에서만 아래 방법을 사용하세요. 다른 설치이거나 다시 실행되면 복사를 진행하지 마세요.

- 맥에서는 터미널에서 `launchctl bootout "gui/$(id -u)/com.github.akitaonrails.ai-memory"`를 실행합니다.
- Windows에서는 작업 관리자의 본인 `ai-memory.exe`에서 **파일 위치 열기**를 선택합니다. 해당 폴더에서 PowerShell을 열고 `.\ai-memory.exe service-host --stop`을 실행합니다.

두 기기에서 작업을 마친 뒤 다시 로그인하면 등록된 서비스가 시작됩니다.

### 두 기기 함께 복원하기

1. 양쪽 앱과 서비스를 다시 완전히 종료하세요. 각 기기에서 **그 기기의 같은 사용자 계정**으로 만든 이전 직전의 복원본을 선택하세요. 맥 키체인과 Windows 계정에 연결된 정보는 다른 컴퓨터에서 열리지 않을 수 있습니다.
2. 도구를 다시 실행해 **현재 상태의 복원본**을 하나 더 만드세요. 기본은 **1**, BACKUP은 위의 별도 절차를 사용하세요. 두 폴더 이름을 적어 두세요. **성공**이 나오지 않거나 원래 위치에 링크가 있으면 중단하세요.
3. `.momo`와 `.omp/bots`는 이름을 바꾸거나 지우지 마세요. BACKUP에서 복원할 때 맥에 `~/.momo/mcp-auth.json`이 있으면 본인만 읽을 수 있는 맥 내부의 다른 폴더에 먼저 보관하세요. 다음 명령이 이 파일도 지웁니다. 아래 [봇 폴더 되돌리기](#봇-폴더-되돌리기)의 명령으로 안의 내용만 맞추세요.
4. 표의 **나머지 폴더**가 원래 위치에 있으면 같은 자리에서 이름 끝에 `.복원전-날짜`를 붙여 보관하세요. 그다음 복원본 안에 있는 폴더를 **폴더째 복사**해 표의 원래 이름과 위치로 돌려놓으세요. 예를 들어 맥의 `profile`은 `~/Library/Application Support`에 복사한 뒤 `momo`로 이름을 바꿉니다. 맥 Finder에서 ⌘⇧G로 원래 상위 폴더를 열고 ⌘⇧.으로 숨김 파일을 볼 수 있습니다. Windows는 탐색기 주소창에 상위 경로를 입력하세요. 병합이나 덮어쓰기 창이 뜨면 취소하세요.
5. 양쪽 모두 복원본과 폴더별 파일 수와 크기를 확인하세요. **BACKUP에서 복원한 맥**은 `excluded-login-files.txt`를 확인하고 다음 두 가지를 마치세요. 다른 기기의 키는 쓰지 마세요.
   - 목록에 `profile/remote-identity.json`이 있으면 4단계에서 이름을 바꾼 **그 맥의** 기존 프로필에서 해당 파일을 복원한 프로필의 같은 위치에 복사하세요. 이 파일이 없으면 새 기기로 인식되어 연결이 끊기므로 원래 기기 연결이 필요하면 여기서 중단하세요.
   - 목록에 있는 `ai-memory` 인증 파일도 같은 방식으로 그 맥의 기존 폴더에서 가져오세요. 서비스 인증 파일이 없다면 서비스를 시작하기 전에 인증을 다시 설정하세요.
6. Momo를 켜고 위 표에 따라 필요한 계정과 서비스를 다시 연결하세요. 봇, 작업 기록과 기억을 확인할 때까지 이름을 바꾼 폴더와 두 복원본을 보관하세요.

| 복원본 안의 이름 | 맥 원래 위치 | Windows 원래 위치 |
| --- | --- | --- |
| `profile` | `~/Library/Application Support/momo` | `%APPDATA%\momo` |
| `dot-momo` (명령 사용) | `~/.momo` | `%USERPROFILE%\.momo` |
| `ai-memory` | `~/Library/Application Support/ai-memory` | `%LOCALAPPDATA%\ai-memory` |
| `chats` | `~/momo/chats` | `%USERPROFILE%\momo\chats` |
| `omp-agent` | `~/.omp/agent` | `%USERPROFILE%\.omp\agent` |
| `omp-bots` (명령 사용) | `~/.omp/bots` | `%USERPROFILE%\.omp\bots` |
| `omp-work` | `~/.omp/work` | `%USERPROFILE%\.omp\work` |
| `webkit` | `~/Library/WebKit/com.seuput.momo/WebsiteDataStore` | 프로필에 포함 |
| `webkit-old` | `~/Library/WebKit/momo-shell/WebsiteDataStore` | 해당 없음 |

### 봇 폴더 되돌리기

Momo는 봇 폴더를 이름과 함께 폴더 고유 번호와 생성 시각으로 확인합니다. 폴더를 새로 만들면 이름과 내용이 같아도 다른 폴더로 봅니다. 표의 나머지 폴더에는 이 확인이 없어 새로 복사해도 됩니다. 아래 명령은 기존 폴더를 그대로 둔 채 내용을 복원본과 똑같이 맞춥니다. **복원본을 만든 뒤 생긴 파일과 봇 폴더는 지워지므로** 2단계의 복원본이 있을 때만 실행하세요. 옵션을 바꾸거나 빼지 마세요.

복원본을 만든 뒤 봇 이름을 바꿨다면 `bots` 안의 폴더 이름을 먼저 예전 이름으로 되돌리세요.

**맥** 터미널에 `cd `를 입력하고 되돌릴 복원본 폴더를 끌어다 놓은 뒤 Enter를 누르세요. 이어서 아래 두 줄을 실행하세요. 오류가 표시되면 Momo를 켜지 마세요.

```sh
/usr/bin/rsync -acO --delete ./dot-momo/ "$HOME/.momo/"
[ ! -d omp-bots ] || /usr/bin/rsync -acO --delete ./omp-bots/ "$HOME/.omp/bots/"
```

**Windows** PowerShell이 아닌 명령 프롬프트에서 `cd /d "되돌릴 복원본 폴더의 전체 경로"`를 실행하세요. 이어서 아래 두 줄을 실행하세요. 결과 표의 **실패(FAILED)** 열이 모두 0이어야 합니다. 이 명령은 Microsoft 문서를 기준으로 작성했으며 실제 Windows에서는 아직 시험하지 않았습니다.

```bat
if exist dot-momo robocopy dot-momo "%USERPROFILE%\.momo" /E /PURGE /IS /COPY:DAT /DCOPY:DA /R:1 /W:1
if exist omp-bots robocopy omp-bots "%USERPROFILE%\.omp\bots" /E /PURGE /IS /COPY:DAT /DCOPY:DA /R:1 /W:1
```

백업 뒤에 봇 폴더가 없어졌다면 명령이 내용을 되살리지만 새 폴더가 됩니다. 작업 보드, 기억 파일과 홈 대화는 그대로 쓸 수 있습니다. 다만 작업을 마칠 때 봇 폴더의 `memory/journal`에 한 줄 기록이 더는 추가되지 않습니다. 봇 이름을 바꿔도 폴더 이름은 그대로이고, 봇을 삭제해도 폴더가 남습니다. Momo가 스스로 고치지는 않습니다.

### 확인 범위

- 위에서 설명한 제외 항목 외에는 기본 경로 전체를 복사합니다. 숨김 파일, 빈 폴더와 DB 옆의 `-wal`, `-shm`, `-journal`도 포함합니다. 복사 전후 폴더별 파일 개수, 상대 경로와 크기를 대조합니다. 같은 크기로 바뀐 내용까지 검증하지는 않습니다.
- 맥은 폴더 내부 링크를 그대로 보존합니다. Windows는 링크와 정션을 만나면 경로를 알리고 복사를 중단합니다. 용량을 확인할 때는 링크 대상의 크기를 더하지 않습니다.
- 맥에서 종료 후 남은 통신 소켓은 복사하지 않고 성공 줄에 제외 개수를 표시합니다. Momo가 다시 시작할 때 만들기 때문에 복원할 필요가 없습니다. 이름이 `.sock`으로 끝나는 일반 파일은 그대로 복사합니다.
- 별도로 지정한 데이터 경로, OS 키체인, 외부 프로젝트와 Git 작업 폴더(`~/momo/workspaces`, `~/.omp/wt`)는 따로 보관하세요. Git 작업 폴더는 연결된 원본 저장소가 필요합니다.
- 터미널에서 실행할 때는 파일명 뒤에 `--size` 또는 `--backup "저장할 폴더의 전체 경로"`를 붙일 수 있습니다. 맥에서 실행 권한이 없으면 `/usr/bin/perl` 뒤에 공백을 넣고 파일을 터미널에 끌어다 놓은 후 Enter를 누르세요.
