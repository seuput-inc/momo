<#
What win-update-real.ps1 and win-update-gate.ps1 share: the real identity's paths (%LOCALAPPDATA%\Programs\momo, the
uninstall entry, %APPDATA%\momo) and the run log's helpers. Dot-source it after setting $Out; `Check` collects failures
in $script:failures of the caller.
#>
$runLog = Join-Path $Out 'run.log'
$script:failures = @()

# Starting a pre-rename release or its rollback requires its compiled-in namespace.
function Add-ReleasedGuiEnv([hashtable] $Values) {
	foreach ($name in @($Values.Keys)) {
		$Values[($name -replace '^MOMO(?=_)', 'OMP_GUI')] = $Values[$name]
	}
}

function Say([string] $Line) { Write-Host $Line; Add-Content -LiteralPath $runLog -Value $Line }
function Evidence([string] $Text) { Say "EVIDENCE $Text" }
function Check([bool] $Ok, [string] $What) {
	if ($Ok) { Say "ok   $What" } else { Say "FAILED $What"; $script:failures += $What }
}

$installDir = Join-Path $env:LOCALAPPDATA 'Programs\momo'
$exe = Join-Path $installDir 'Momo.exe'
$userData = Join-Path $env:APPDATA 'momo'
$setupLog = Join-Path $env:TEMP 'momo-setup.log'
$uninstallRoot = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall'

function Get-Entry {
	@(Get-ChildItem $uninstallRoot -ErrorAction SilentlyContinue |
		ForEach-Object { Get-ItemProperty $_.PSPath } |
		Where-Object { $_.DisplayName -like 'Momo*' }) | Select-Object -First 1
}

function Get-ExeVersion {
	if (-not (Test-Path -LiteralPath $exe)) { return $null }
	$info = (Get-Item -LiteralPath $exe).VersionInfo
	[ordered]@{ file = $info.FileVersion; product = $info.ProductVersion }
}

function Read-Json([string] $File) {
	if (-not (Test-Path -LiteralPath $File)) { return $null }
	try { Get-Content -Raw -LiteralPath $File | ConvertFrom-Json } catch { $null }
}

# A file another process holds open (a log still being written) is read with Get-Content, which shares it.
function Test-Log([string] $File, [string] $Pattern) {
	if (-not (Test-Path -LiteralPath $File)) { return $false }
	$text = Get-Content -Raw -LiteralPath $File -ErrorAction SilentlyContinue
	[bool]($text -and $text -match $Pattern)
}

function Get-Snapshot {
	Get-CimInstance Win32_Process | Where-Object {
		$_.Name -in 'Momo.exe', 'momo-core.exe', 'node.exe', 'msedgewebview2.exe', 'momo-windows-setup.exe', 'Uninstall Momo.exe' -or
		($_.ExecutablePath -and $_.ExecutablePath -like "$installDir*")
	} | ForEach-Object {
		[ordered]@{ pid = $_.ProcessId; ppid = $_.ParentProcessId; name = $_.Name; path = $_.ExecutablePath }
	}
}

function Add-Snapshot([string] $Label) {
	$line = [ordered]@{ at = (Get-Date).ToString('o'); label = $Label; processes = @(Get-Snapshot) } |
		ConvertTo-Json -Compress -Depth 4
	Add-Content -LiteralPath (Join-Path $Out 'processes.jsonl') -Value $line
}

function Stop-Installed {
	Get-Process -ErrorAction SilentlyContinue |
		Where-Object { $_.Path -and $_.Path -like "$installDir\*" } |
		Stop-Process -Force -ErrorAction SilentlyContinue
}

function Save-Text([string] $Source, [string] $Name, [int] $Tail = 0) {
	if (-not (Test-Path -LiteralPath $Source)) { Say "note: $Source is not there"; return }
	try {
		$lines = if ($Tail -gt 0) { Get-Content -LiteralPath $Source -Tail $Tail } else { Get-Content -LiteralPath $Source }
		Set-Content -LiteralPath (Join-Path $Out $Name) -Value $lines
	} catch { Say "note: could not copy ${Source}: $($_.Exception.Message)" }
}

# Keep both generations. A log can rotate between an update and the final snapshot.
function Save-UpdateLogs {
	foreach ($suffix in '.1', '') {
		foreach ($name in 'tauri-shell.jsonl', 'logs\gui-runtime.jsonl') {
			$file = Join-Path $userData "$name$suffix"
			if (Test-Path -LiteralPath $file) {
				Save-Text $file (Split-Path -Leaf $file) 4000
			}
		}
	}
}

# A duplicate --updated launch can already have handed over and exited by the
# time the process snapshot runs. Count the starts in both logs as well.
function Test-SingleUpdateStart {
	$updated = @(foreach ($name in 'tauri-shell.jsonl.1', 'tauri-shell.jsonl') {
		$file = Join-Path $userData $name
		if (Test-Path -LiteralPath $file) {
			Get-Content -LiteralPath $file | Where-Object { $_ -match 'shell\.started' } |
				ForEach-Object { try { $_ | ConvertFrom-Json } catch { $null } } |
				Where-Object { $_.event -eq 'shell.started' -and $_.argv -contains '--updated' }
		}
	})
	Check ($updated.Count -eq 1) "the setup launched the updated shell once (saw $($updated.Count))"
}

# The update log's rows (source app-update, message = area, details.event = step).
function Get-UpdateRows {
	@(Get-Content -LiteralPath (Join-Path $userData 'logs\gui-runtime.jsonl') -ErrorAction SilentlyContinue |
		ForEach-Object { try { $_ | ConvertFrom-Json } catch { $null } } | Where-Object { $_.source -eq 'app-update' })
}
