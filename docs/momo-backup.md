# 봇을 옮기기 전 Momo 복원본 만들기

**두 기기 모두 복사에 성공한 뒤에만 봇을 옮기세요. 되돌릴 때도 두 기기를 반드시 함께 복원하세요.** 한쪽만 되돌리면 봇 소유권과 작업 기록이 어긋날 수 있습니다. 두 복원본을 만드는 동안 양쪽에서 작업과 동기화를 멈춰 두세요.

1. 맥에서는 [momo-backup.command](../scripts/momo-backup.command), Windows에서는 [momo-backup.cmd](../scripts/momo-backup.cmd) 하나만 두 번 클릭하세요. 관리자 권한은 필요 없습니다. 먼저 **2**를 입력하고 Enter를 누르면 앱을 켠 채로 예상 용량만 볼 수 있습니다. 복원본이나 임시 목록을 만들지 않습니다.
2. 양쪽에서 작업을 저장하고 Momo를 완전히 종료하세요. 백그라운드에 남은 프로그램이 있으면 도구가 이름을 표시하고 중단합니다. 도구가 프로그램을 끄지는 않습니다.
3. 다시 두 번 클릭하고 **1**을 입력한 뒤 Enter를 누르세요. 공간이 충분한 외장 드라이브의 폴더를 고르세요. 맥은 소유권을 사용하는 APFS 또는 Mac OS 확장, Windows는 NTFS가 필요합니다. exFAT, 공유 폴더, 클라우드 동기화 폴더는 피하세요. Windows는 경로가 짧은 드라이브 최상위가 좋습니다.
4. 두 기기에서 마지막 줄에 **성공**이 나오면 각각의 저장 위치를 기록하세요. 실패했을 때 남은 `.partial` 폴더는 사용하지 마세요. 다시 실행하면 새 폴더가 생깁니다.

복원본에 기기 키와 로그인 정보가 들어 있습니다. 현재 사용자만 접근할 수 있도록 권한을 설정합니다. 파일 자체를 암호화하지 않으므로 외장 드라이브도 안전하게 보관하세요.

### 종료 후에도 ai-memory가 표시될 때

Momo와 별도로 실행되는 서비스입니다. 본인 계정의 기본 설치에서만 아래 방법을 사용하세요. 다른 설치이거나 다시 실행되면 복사를 진행하지 마세요.

- 맥에서는 터미널에서 `launchctl bootout "gui/$(id -u)/com.github.akitaonrails.ai-memory"`를 실행합니다.
- Windows에서는 작업 관리자의 본인 `ai-memory.exe`에서 **파일 위치 열기**를 선택합니다. 해당 폴더에서 PowerShell을 열고 `.\ai-memory.exe service-host --stop`을 실행합니다.

두 기기에서 작업을 마친 뒤 다시 로그인하면 등록된 서비스가 시작됩니다.

### 두 기기 함께 복원하기

1. 양쪽 앱과 서비스를 다시 완전히 종료하세요. 각 기기에서 **그 기기의 같은 사용자 계정**으로 만든 이전 직전의 복원본을 선택하세요. 맥 키체인과 Windows 계정에 연결된 정보는 다른 컴퓨터에서 열리지 않을 수 있습니다.
2. 아래 표의 원래 위치에 현재 폴더가 있으면 각각 같은 자리에서 이름 끝에 `.복원전-날짜`를 붙여 보관하세요. 기존 이름과 겹치면 다른 이름을 쓰세요. 복사할 여유 공간이 없거나 원래 위치에 링크가 있으면 중단하세요.
3. 복원본 안에 있는 폴더만 **폴더째 복사**해 표의 원래 이름과 위치로 돌려놓으세요. 예를 들어 맥의 `dot-momo`는 홈 폴더에 복사한 뒤 `.momo`로 이름을 바꿉니다. 맥 Finder에서 ⌘⇧G로 원래 상위 폴더를 열고 ⌘⇧.으로 숨김 파일을 볼 수 있습니다. Windows는 탐색기 주소창에 상위 경로를 입력하세요. 병합이나 덮어쓰기 창이 뜨면 취소하세요.
4. 양쪽 모두 폴더별 파일 수와 크기를 확인한 뒤 Momo를 켜세요. 봇과 작업 기록을 확인할 때까지 옮겨 둔 폴더와 복원본을 보관하세요.

| 복원본 안의 이름 | 맥 원래 위치 | Windows 원래 위치 |
| --- | --- | --- |
| `profile` | `~/Library/Application Support/momo` | `%APPDATA%\momo` |
| `dot-momo` | `~/.momo` | `%USERPROFILE%\.momo` |
| `ai-memory` | `~/Library/Application Support/ai-memory` | `%LOCALAPPDATA%\ai-memory` |
| `chats` | `~/momo/chats` | `%USERPROFILE%\momo\chats` |
| `omp-agent` | `~/.omp/agent` | `%USERPROFILE%\.omp\agent` |
| `omp-bots` | `~/.omp/bots` | `%USERPROFILE%\.omp\bots` |
| `omp-work` | `~/.omp/work` | `%USERPROFILE%\.omp\work` |
| `webkit` | `~/Library/WebKit/com.seuput.momo/WebsiteDataStore` | 프로필에 포함 |
| `webkit-old` | `~/Library/WebKit/momo-shell/WebsiteDataStore` | 해당 없음 |

### 확인 범위

- 기본 경로 전체를 복사합니다. 숨김 파일, 빈 폴더와 DB 옆의 `-wal`, `-shm`, `-journal`도 포함합니다. 복사 전후 폴더별 파일 개수, 상대 경로와 크기를 대조합니다. 같은 크기로 바뀐 내용까지 검증하지는 않습니다.
- 맥은 폴더 내부 링크를 그대로 보존합니다. Windows는 링크와 정션을 만나면 경로를 알리고 복사를 중단합니다. 용량을 확인할 때는 링크 대상의 크기를 더하지 않습니다.
- 별도로 지정한 데이터 경로, OS 키체인, 외부 프로젝트와 Git 작업 폴더(`~/momo/workspaces`, `~/.omp/wt`)는 따로 보관하세요. Git 작업 폴더는 연결된 원본 저장소가 필요합니다.
- 터미널에서 실행할 때는 파일명 뒤에 `--size` 또는 `--backup "저장할 폴더의 전체 경로"`를 붙일 수 있습니다. 맥에서 실행 권한이 없으면 `/usr/bin/perl` 뒤에 공백을 넣고 파일을 터미널에 끌어다 놓은 후 Enter를 누르세요.
