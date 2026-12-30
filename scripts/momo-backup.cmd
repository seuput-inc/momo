@echo off
setlocal DisableDelayedExpansion
set "MOMO_BACKUP_FILE=%~f0"
set "MOMO_BACKUP_MODE=%~1"
set "MOMO_BACKUP_PARENT=%~2"
"%SystemRoot%\System32\WindowsPowerShell\v1.0\powershell.exe" -NoLogo -NoProfile -STA -Command "$code = [IO.File]::ReadAllText($env:MOMO_BACKUP_FILE) -split '(?m)^# PowerShell begins here'; & ([scriptblock]::Create($code[1]))"
set "result=%errorlevel%"
if not defined MOMO_BACKUP_MODE pause
exit /b %result%
# PowerShell begins here
# This UTF-8 file runs directly from memory under Windows PowerShell 5.1.
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest

function Assert-Stopped {
    $names = @(Get-Process | Where-Object {
        $_.ProcessName -in 'Momo','momo-core','momo-shell','momo-tauri-shell','ai-memory'
    } | Select-Object -ExpandProperty ProcessName -Unique)
    if ($names.Count) { throw "실행 중인 프로그램을 종료해 주세요 ($($names -join ', '))." }
}

function Select-Parent {
    Add-Type -AssemblyName System.Windows.Forms
    $dialog = [Windows.Forms.FolderBrowserDialog]::new()
    try {
        $dialog.Description = 'Momo 복원본을 저장할 NTFS 드라이브 또는 폴더를 고르세요.'
        $dialog.ShowNewFolderButton = $false
        if ($dialog.ShowDialog() -ne 'OK') { throw '저장 폴더 선택을 취소했습니다.' }
        return $dialog.SelectedPath
    } finally { $dialog.Dispose() }
}

# Use extended paths at the legacy directory limit. All inputs to this helper
# are absolute local paths. Older .NET installations may still reject them.
function Get-IOPath([string]$path) {
    if ($path.Length -ge 248 -and !$path.StartsWith('\\?\')) { return "\\?\$path" }
    return $path
}

# Check every component, including the parents of .omp and chats. File.Exists
# and Directory.Exists hide access errors and would silently drop whole roots.
function Get-FolderState([string]$path) {
    if ($path -notmatch '^[A-Za-z]:\\') { throw "로컬 드라이브의 절대 경로가 필요합니다 ($path)." }
    $current = $path.Substring(0,3)
    foreach ($part in $path.Substring(3).Split('\')) {
        if (!$part) { continue }
        $current = [IO.Path]::Combine($current, $part)
        try { $attr = [IO.File]::GetAttributes((Get-IOPath $current)) }
        catch [IO.FileNotFoundException], [IO.DirectoryNotFoundException] { return 'missing' }
        if ($attr -band [IO.FileAttributes]::ReparsePoint) { return 'link' }
        if (!($attr -band [IO.FileAttributes]::Directory)) { throw "폴더가 아닙니다 ($current)." }
    }
    return 'folder'
}

function New-PrivateFolder([string]$path) {
    $sid = [Security.Principal.WindowsIdentity]::GetCurrent().User
    $acl = [Security.AccessControl.DirectorySecurity]::new()
    $acl.SetAccessRuleProtection($true, $false)
    $acl.SetOwner($sid)
    $acl.AddAccessRule([Security.AccessControl.FileSystemAccessRule]::new(
        $sid, 'FullControl', 'ContainerInherit, ObjectInherit', 'None', 'Allow'))
    if ((Get-FolderState $path) -ne 'missing') { throw "이미 있는 폴더입니다 ($path)." }
    $dir = [IO.Directory]::CreateDirectory((Get-IOPath $path), $acl)
    $actual = $dir.GetAccessControl()
    $rules = $actual.GetAccessRules($true, $true, [Security.Principal.SecurityIdentifier])
    if (!$actual.AreAccessRulesProtected -or !$actual.GetOwner($sid.GetType()).Equals($sid) -or
        $rules.Count -ne 1 -or !$rules[0].IdentityReference.Equals($sid) -or
        $rules[0].AccessControlType -ne 'Allow' -or $rules[0].InheritanceFlags -ne 'ContainerInherit, ObjectInherit') {
        throw '현재 사용자만 열 수 있는 폴더를 만들지 못했습니다.'
    }
}

# CreateNew inherits the private ACL, even if the original file was public.
function Copy-DataFile($file, [string]$to) {
    $from = Get-IOPath $file.FullName
    $to = Get-IOPath $to
    if ([IO.File]::GetAttributes($from) -band [IO.FileAttributes]::ReparsePoint) {
        throw "복사 중 파일이 링크로 바뀌었습니다 ($($file.FullName))."
    }
    $source = [IO.File]::OpenRead($from)
    try {
        $target = [IO.File]::Open($to, 'CreateNew', 'Write', 'None')
        try { $source.CopyTo($target) }
        finally { $target.Dispose() }
    } finally { $source.Dispose() }
    [IO.File]::SetLastWriteTimeUtc($to, $file.LastWriteTimeUtc)
}

# The same non-recursive walker measures, copies and independently re-reads.
# Every relative name is checked. Directories use -1 so empty ones count too.
function Read-Folders($folders, [string]$copyTo = '', [switch]$measure) {
    $entries = [Collections.Generic.Dictionary[string,long]]::new([StringComparer]::Ordinal)
    $links = 0
    $total = 0L
    foreach ($key in $folders.Keys) {
        $root = $folders[$key]
        $state = Get-FolderState $root
        if ($state -eq 'missing') { continue }
        if ($state -eq 'link') {
            if ($measure) { $links++; continue }
            throw "링크나 정션을 보존할 수 없습니다 ($root 또는 상위 폴더)."
        }
        $pending = [Collections.Generic.Stack[string]]::new()
        $pending.Push('')
        $count = 0
        $bytes = 0L
        while ($pending.Count) {
            $rel = $pending.Pop()
            $path = Get-IOPath ([IO.Path]::Combine($root, $rel))
            $name = [IO.Path]::Combine($key, $rel)
            # A DOS short name can hide a nested destination from the path prefix check.
            if ($copyTo -and [IO.Path]::GetFileName($path) -eq [IO.Path]::GetFileName($copyTo)) {
                throw '원본 폴더 밖에 저장해 주세요.'
            }
            if ([IO.File]::GetAttributes($path) -band [IO.FileAttributes]::ReparsePoint) {
                throw "검사 중 폴더가 링크로 바뀌었습니다 ($path)."
            }
            $entries.Add($name, -1)
            if ($copyTo) {
                $targetDir = Get-IOPath ([IO.Path]::Combine($copyTo, $name))
                [void][IO.Directory]::CreateDirectory($targetDir)
            }
            foreach ($item in [IO.DirectoryInfo]::new($path).EnumerateFileSystemInfos()) {
                if ($item.Attributes -band [IO.FileAttributes]::ReparsePoint) {
                    if ($measure) { $links++; continue }
                    throw "링크나 정션을 보존할 수 없습니다 ($($item.FullName))."
                }
                if ($item.Name -match '[. ]$') { throw "Windows에서 복사할 수 없는 이름입니다 ($($item.Name))." }
                if ($item.Attributes -band [IO.FileAttributes]::Directory) {
                    $pending.Push([IO.Path]::Combine($rel, $item.Name))
                } else {
                    $fileName = [IO.Path]::Combine($name, $item.Name)
                    $entries.Add($fileName, $item.Length)
                    $count++
                    $bytes += $item.Length
                    if ($copyTo) { Copy-DataFile $item ([IO.Path]::Combine($copyTo, $fileName)) }
                }
            }
        }
        if ($measure -or $copyTo) { Write-Host "$key  파일 $count 개  $bytes 바이트" }
        $total += $bytes
    }
    return @{Entries=$entries; Bytes=$total; Links=$links}
}

function Assert-Match($before, $after) {
    if ($before.Entries.Count -ne $after.Entries.Count) { throw '파일 또는 폴더 수가 달라졌습니다.' }
    foreach ($name in $before.Entries.Keys) {
        if (!$after.Entries.ContainsKey($name) -or $before.Entries[$name] -ne $after.Entries[$name]) {
            throw "파일이 빠졌거나 크기가 달라졌습니다 ($name)."
        }
    }
}

function Get-RequiredBytes($snapshot, [long]$cluster = 4096) {
    if (!$snapshot.Entries.Count -and !$snapshot.Links) { throw '복사할 Momo 폴더가 없습니다.' }
    # Round up for allocation units, MFT records and a small reserve.
    return $snapshot.Bytes + $snapshot.Entries.Count * ($cluster + 1024L) + 16MB
}

function Format-Space([long]$bytes) {
    return '{0:N2} GiB ({1} B)' -f ($bytes / 1GB), $bytes
}

try {
    $mode = $env:MOMO_BACKUP_MODE
    if (!$mode) {
        Write-Host '1  Momo 복원본 만들기 (프로그램 종료 후)'
        Write-Host '2  용량만 확인하기 (실행 중에도 가능)'
        switch (Read-Host '번호를 입력하고 Enter를 누르세요') {
            '1' { $mode = '--backup' }
            '2' { $mode = '--size' }
            default { throw '1 또는 2를 선택해 주세요.' }
        }
    }
    if (!$env:APPDATA -or !$env:USERPROFILE -or !$env:LOCALAPPDATA) { throw 'Windows 사용자 폴더를 찾을 수 없습니다.' }
    $roots = [ordered]@{
        'profile' = "$env:APPDATA\momo"
        'dot-momo' = "$env:USERPROFILE\.momo"
        'ai-memory' = "$env:LOCALAPPDATA\ai-memory"
        'chats' = "$env:USERPROFILE\momo\chats"
        'omp-agent' = "$env:USERPROFILE\.omp\agent"
        'omp-bots' = "$env:USERPROFILE\.omp\bots"
        'omp-work' = "$env:USERPROFILE\.omp\work"
    }
    if ($mode -eq '--size') {
        $size = Read-Folders $roots -measure
        $estimate = Get-RequiredBytes $size
        Write-Host "필요 공간 약 $(Format-Space $estimate) (4 KiB 할당 단위와 여유분 포함)"
        Write-Host "용량 확인 완료  합계 $(Format-Space $size.Bytes) (링크와 정션 $($size.Links)개 제외)"
        exit 0
    }
    if ($mode -ne '--backup') { throw '지원하는 옵션은 --size 또는 --backup 입니다.' }
    Assert-Stopped
    $parent = $env:MOMO_BACKUP_PARENT
    if (!$parent) { $parent = Select-Parent }
    $parent = [IO.Path]::GetFullPath($parent)
    if ((Get-FolderState $parent) -ne 'folder') { throw '링크나 정션이 없는 기존 저장 폴더를 고르세요.' }
    foreach ($root in $roots.Values) {
        if (($parent.TrimEnd('\') + '\').StartsWith("$root\", [StringComparison]::OrdinalIgnoreCase)) {
            throw '원본 폴더 밖에 저장해 주세요.'
        }
    }
    $drive = [IO.DriveInfo]::new($parent.Substring(0,3))
    if ($drive.DriveType -notin 'Fixed','Removable' -or $drive.DriveFormat -ne 'NTFS') {
        throw '현재 사용자만 열 수 있도록 NTFS 드라이브를 선택해 주세요. exFAT 등은 지원하지 않습니다.'
    }
    $cluster = [long](Get-Volume -DriveLetter $parent[0]).AllocationUnitSize
    if ($cluster -le 0) { throw '드라이브의 할당 단위 크기를 확인하지 못했습니다.' }
    Write-Host '복사할 파일과 저장 공간을 확인하고 있습니다.'
    $before = Read-Folders $roots
    $needed = Get-RequiredBytes $before $cluster
    $free = $drive.AvailableFreeSpace
    Write-Host "필요 공간 약 $(Format-Space $needed) (여유분 포함) / 사용 가능 $(Format-Space $free)"
    if ($free -lt $needed) { throw '공간이 부족합니다. 다른 드라이브를 선택해 주세요.' }
    $id = [guid]::NewGuid().ToString('N').Substring(0,8)
    $final = [IO.Path]::Combine($parent, "Momo-Windows-$(Get-Date -Format yyyyMMdd-HHmmss)-$id")
    $partial = "$final.partial"
    Assert-Stopped
    Write-Host '복사와 검증이 끝날 때까지 Momo를 실행하지 마세요.'
    New-PrivateFolder $partial
    Assert-Match $before (Read-Folders $roots -copyTo $partial)
    Assert-Stopped
    Assert-Match $before (Read-Folders $roots)
    $copies = [ordered]@{}
    foreach ($key in $roots.Keys) { $copies[$key] = [IO.Path]::Combine($partial, $key) }
    Assert-Match $before (Read-Folders $copies)
    Assert-Stopped
    [IO.Directory]::Move((Get-IOPath $partial), (Get-IOPath $final))
    Write-Host "성공  폴더별 파일 수와 크기가 모두 일치합니다.  $final"
    exit 0
} catch {
    $message = $_.Exception.Message -replace '[\r\n]+', ' '
    if ($_.Exception.GetBaseException() -is [IO.PathTooLongException]) {
        $message = 'Windows에서 경로가 너무 깁니다. 드라이브 바로 아래처럼 짧은 저장 경로를 사용해 주세요.'
    }
    Write-Host "실패  $message (.partial 폴더는 복원에 사용하지 마세요.)"
    exit 1
}
