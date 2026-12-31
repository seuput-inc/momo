<#
The update from the PUBLISHED Electron app (v0.131.0) to a candidate setup, on a clean windows-latest runner, under the
real identity (%LOCALAPPDATA%\Programs\momo, the real uninstall GUID, userData in %APPDATA%\momo). A runner VM is
throwaway, so nothing here protects a person's install: never run it on a machine that holds one.

  -Mode installer  The candidate setup runs with the arguments v0.131.0's electron-updater passes, nothing else of the
                   updater: OmpNsisUpdater.quitAndInstall() with no arguments is isSilent=false and the NSIS updater's
                   `install(false, autoRunAppAfterInstall=true)`, so doInstall builds `--updated --force-run
                   --package-file=<pending file>` (no /S, no /D=: electron-updater 6.8.12's NsisUpdater.js, pinned in shell-move.test.ts;
                   the same on a restart and at quit).
                   The file sits where the updater keeps it, %LOCALAPPDATA%\momo-updater\pending.
  -LiveBaseline    In installer mode keep a native release alive at setup launch. Use the shell's click or auto
                   arguments. The locked and incomplete cases exercise silent setup failures and require the old app.
  -Mode feed       The published baseline app runs its own updater, so the app's real code path checks, downloads,
                   verifies and starts the setup and quits. With -FeedScript it asks feed.ts (a stand-in for api.github.com
                   offering the candidate, reached through LocalMachine\Root certificate trust and hosts override on port 443
                   so Tauri's WinHTTP updater reaches it); without it, GitHub's real feed, whose latest release must then be the candidate.

Both: v0.131.0 is installed by its own setup with `/S` (silent, so the app does not start by itself), the candidate update runs, and the
outcome a person sees is asserted: the uninstall entry and the installed exe say the candidate's version, app-started.json
(written by the new app's shell once its first page loaded) names it, the setup log has no `incomplete` or
`start-failed` line, no update-start-failed.json, no rollback in the update log, and userData is kept. Everything the
setup and the apps left is copied into -Out (the job uploads it): the setup's %TEMP%\momo-setup.log, the setup's exit
code (installer mode), processes every 3 s while waiting, the shortcuts, the uninstall entry, the install folder, the
WebView2 runtime version, tauri-shell.jsonl, logs\gui-runtime.jsonl, Application-log errors.
#>
param(
	[Parameter(Mandatory)] [ValidateSet('installer', 'feed')] [string] $Mode,
	[Parameter(Mandatory)] [string] $OldSetup,
	[Parameter(Mandatory, ParameterSetName='Update')] [string] $NewSetup,
	[Parameter(Mandatory, ParameterSetName='Prepare')] [switch] $PrepareBaseline,
	[Parameter(ParameterSetName='Update')] [switch] $UsePreparedBaseline,
	[Parameter(Mandatory)] [string] $OldVersion,
	[Parameter(Mandatory)] [string] $Out,
	[Parameter(ParameterSetName='Update')] [ValidateSet('click', 'auto', 'locked', 'incomplete')] [string] $LiveBaseline,
	[string] $NewVersion = '',
	[string] $FeedScript = '',
	[int] $CpuLoad = 0
)
$ErrorActionPreference = 'Stop'
New-Item -ItemType Directory -Force -Path $Out | Out-Null
$Out = (Resolve-Path -LiteralPath $Out).Path
$OldSetup = (Resolve-Path -LiteralPath $OldSetup).Path
. (Join-Path $PSScriptRoot 'win-update-common.ps1')
$canary = Join-Path $userData 'win-update-real-canary.txt'

function Get-WebView2 {
	$guid = '{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}'
	foreach ($key in "HKLM:\SOFTWARE\WOW6432Node\Microsoft\EdgeUpdate\Clients\$guid", "HKLM:\SOFTWARE\Microsoft\EdgeUpdate\Clients\$guid", "HKCU:\Software\Microsoft\EdgeUpdate\Clients\$guid") {
		$version = (Get-ItemProperty -LiteralPath $key -ErrorAction SilentlyContinue).pv
		if ($version) { return "$version ($key)" }
	}
	'not installed'
}

function Get-Shortcuts {
	$shell = New-Object -ComObject WScript.Shell
	foreach ($folder in [Environment]::GetFolderPath('Programs'), [Environment]::GetFolderPath('Desktop')) {
		$link = Join-Path $folder 'Momo.lnk'
		if (-not (Test-Path -LiteralPath $link)) { continue }
		$shortcut = $shell.CreateShortcut($link)
		[ordered]@{ link = $link; target = $shortcut.TargetPath; arguments = $shortcut.Arguments; workingDirectory = $shortcut.WorkingDirectory; targetExists = (Test-Path -LiteralPath $shortcut.TargetPath) }
	}
}

# A crash of the setup (0xc0000005 in electron-builder's SpiderBanner plugin after its work, run 44019132915) and what
# Windows Error Reporting shows the person: its windows are watched while the setup runs and after, and pictured.
$script:errorSeen = ''
function Get-ErrorWindows {
	@(Get-Process -ErrorAction SilentlyContinue | Where-Object {
			$_.MainWindowHandle -ne 0 -and ($_.ProcessName -match '^WerFault' -or $_.MainWindowTitle -match 'stopped working|작동이 중지|momo-windows-setup')
		} | ForEach-Object { "$($_.ProcessName) '$($_.MainWindowTitle)'" })
}
function Save-Screen([string] $Name) {
	try {
		Add-Type -AssemblyName System.Windows.Forms, System.Drawing
		$bounds = [System.Windows.Forms.SystemInformation]::VirtualScreen
		$bitmap = New-Object System.Drawing.Bitmap $bounds.Width, $bounds.Height
		$graphics = [System.Drawing.Graphics]::FromImage($bitmap)
		$graphics.CopyFromScreen($bounds.Location, [System.Drawing.Point]::Empty, $bounds.Size)
		$bitmap.Save((Join-Path $Out $Name), [System.Drawing.Imaging.ImageFormat]::Png)
		$graphics.Dispose(); $bitmap.Dispose()
		Evidence "${Name}: $($bounds.Width)x$($bounds.Height)"
	} catch { Say "note: no screenshot $Name ($($_.Exception.Message))" }
}
# Polls $Done every 250 ms for at most $Seconds and returns as soon as it holds (the fixed waits it replaces always slept).
function Wait-Until([scriptblock] $Done, [int] $Seconds = 5) {
	$until = (Get-Date).AddSeconds($Seconds)
	while (-not (& $Done) -and (Get-Date) -lt $until) { Start-Sleep -Milliseconds 250 }
}
function Watch-ErrorWindows {
	$windows = Get-ErrorWindows
	if ($windows.Count -and -not $script:errorSeen) {
		$script:errorSeen = $windows -join '; '
		Evidence "an error window appeared: $($script:errorSeen)"
		Save-Screen 'screen-error.png'
	}
}

function Write-Facts([string] $Label) {
	$entry = Get-Entry
	$facts = [ordered]@{
		at = (Get-Date).ToString('o')
		exeVersion = Get-ExeVersion
		uninstallEntry = if ($entry) { $entry | Select-Object DisplayName, DisplayVersion, InstallLocation, UninstallString, QuietUninstallString, DisplayIcon, EstimatedSize } else { $null }
		installFolder = @(Get-ChildItem -LiteralPath $installDir -Force -ErrorAction SilentlyContinue | Select-Object -ExpandProperty Name)
		resources = @(Get-ChildItem -LiteralPath (Join-Path $installDir 'resources') -Force -ErrorAction SilentlyContinue | Select-Object -ExpandProperty Name)
		backupFolderExists = (Test-Path -LiteralPath "$installDir.move-backup")
		programsFolder = @(Get-ChildItem -LiteralPath (Join-Path $env:LOCALAPPDATA 'Programs') -Force -ErrorAction SilentlyContinue | Select-Object -ExpandProperty Name)
		shortcuts = @(Get-Shortcuts)
		appStarted = Read-Json (Join-Path $userData 'app-started.json')
		startFailed = Read-Json (Join-Path $userData 'update-start-failed.json')
		userDataTop = @(Get-ChildItem -LiteralPath $userData -Force -ErrorAction SilentlyContinue | Select-Object -ExpandProperty Name)
		webView2Runtime = Get-WebView2
	}
	$facts | ConvertTo-Json -Depth 5 | Set-Content -LiteralPath (Join-Path $Out "facts-$Label.json")
	$facts
}

# What the candidate setup carries, before anything is installed: its embedded app archive's file names.
function Show-Package {
	$seven = (Get-Command 7z -ErrorAction SilentlyContinue)?.Source
	if (-not $seven) { $seven = 'C:\Program Files\7-Zip\7z.exe' }
	if (-not (Test-Path -LiteralPath $seven)) { Evidence 'package listing skipped: 7z is not on the runner'; return }
	$tmp = Join-Path $env:TEMP 'win-update-real-package'
	Remove-Item -LiteralPath $tmp -Recurse -Force -ErrorAction SilentlyContinue
	& $seven e -y -r "-o$tmp" $NewSetup '*app-64.7z' | Out-Null
	$archive = Get-ChildItem -LiteralPath $tmp -Filter 'app-64.7z' -Recurse -ErrorAction SilentlyContinue | Select-Object -First 1
	if (-not $archive) { Evidence 'package listing skipped: no app-64.7z inside the setup'; return }
	$names = @(& $seven l -slt $archive.FullName | Where-Object { $_ -like 'Path = *' } | ForEach-Object { $_.Substring(7) })
	Remove-Item -LiteralPath $tmp -Recurse -Force -ErrorAction SilentlyContinue
	Set-Content -LiteralPath (Join-Path $Out 'package-files.txt') -Value $names
	foreach ($file in 'Momo.exe', 'libcef.dll', 'resources\momo-bin\momo-core.exe', 'resources\node\node.exe', 'resources\app\out\main\index.js', 'resources\app\out\preload\tauri.js', 'resources\app\out\renderer\index.html', 'resources\app.asar') {
		Evidence "the candidate package holds ${file}: $($names -contains $file)"
	}
}

# ---- the runner, and the candidate ------------------------------------------------------------------------------------
$principal = [Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()
if (-not $PrepareBaseline) {
	$NewSetup = (Resolve-Path -LiteralPath $NewSetup).Path
	if (-not $NewVersion) { $NewVersion = (Get-Item -LiteralPath $NewSetup).VersionInfo.ProductVersion }
	if ($NewVersion -notmatch '^\d+\.\d+\.\d+$') { throw "the candidate's version is '$NewVersion': pass -NewVersion" }
	Evidence "mode $Mode; old v$OldVersion; candidate v$NewVersion ($((Get-Item -LiteralPath $NewSetup).Length) bytes)"
	Evidence "runner: $([Environment]::OSVersion.VersionString); elevated $($principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)); session '$env:SESSIONNAME'; explorer.exe processes $(@(Get-Process explorer -ErrorAction SilentlyContinue).Count); WebView2 runtime $(Get-WebView2)"
	Show-Package
}
if (-not $UsePreparedBaseline) {
	# The runner image sets HKLM ...\Windows Error Reporting DontShowUI=1, so a crash never shows a window here; a person's
	# Windows does not have it. The throwaway VM gets the default back, so a crash shows what it would show them.
	$werKey = 'HKLM:\SOFTWARE\Microsoft\Windows\Windows Error Reporting'
	Evidence "WER DontShowUI before: $((Get-ItemProperty -LiteralPath $werKey -ErrorAction SilentlyContinue).DontShowUI)"
	Remove-ItemProperty -LiteralPath $werKey -Name DontShowUI -ErrorAction SilentlyContinue
	Evidence "WER DontShowUI now: $((Get-ItemProperty -LiteralPath $werKey -ErrorAction SilentlyContinue).DontShowUI) (unset is the Windows default)"

	Check (-not (Test-Path -LiteralPath $installDir) -and -not (Get-Entry)) 'the runner starts without a Momo install'
}
$noOmp = Join-Path $env:TEMP 'no-omp.cmd'
$noInstall = Join-Path $env:SystemRoot 'System32\whoami.exe'
# The released v0.1.0 updater accepts a shorter countdown even when packaged. In 52106119083 it
# spent 60.7 s here after verification. Leave its safe-point decision and the setup deadlines alone.
$releaseFeed = $UsePreparedBaseline -and $Mode -eq 'feed' -and $FeedScript -and $OldVersion -eq '0.1.0'
function Start-Old([string[]] $Arguments) {
	# Headless: no window, no momo:// registration. No omp and no machine setup installs on the runner.
	$appEnv = @{ MOMO_HEADLESS = '1'; MOMO_OMP = $noOmp; MOMO_TEST_INSTALLER = $noInstall }
	Add-ReleasedGuiEnv $appEnv
	if ($releaseFeed) { $appEnv.OMP_DEV_UPDATE_AUTO_COUNTDOWN_MS = '5000' }
	foreach ($name in $appEnv.Keys) { Set-Item -LiteralPath "Env:$name" -Value $appEnv[$name] }
	try {
		if ($Arguments) { Start-Process -FilePath $exe -ArgumentList $Arguments -PassThru } else { Start-Process -FilePath $exe -PassThru }
	} finally {
		foreach ($name in $appEnv.Keys) { Remove-Item -LiteralPath "Env:$name" -ErrorAction SilentlyContinue }
	}
}

function Get-CertThumbprint([string] $Path) {
	$certObj = New-Object System.Security.Cryptography.X509Certificates.X509Certificate2($Path)
	try { $certObj.Thumbprint } finally { $certObj.Dispose() }
}

function Quote-WinArg([string] $Value) {
	$escaped = ($Value -replace '(\\*)"', '$1$1\"') -replace '(\\+)$', '$1$1'
	'"' + $escaped + '"'
}

# One %TEMP% has two spellings: the 8.3 one (`C:\Users\RUNNER~1\...`, what the TEMP variable holds on the runners and so
# NSIS's $TEMP and the $PLUGINSDIR the setup records) and the long one (.NET's GetTempPath here). Paths under it are
# compared in the long spelling, as installer.nsh ompPinBanner compares them; a path the system cannot resolve (gone)
# stays as written.
function Get-LongPath([string] $Path) {
	if (-not $Path) { return $Path }
	if (-not ('WinUpdateReal.LongPath' -as [type])) {
		Add-Type -Namespace WinUpdateReal -Name LongPath -MemberDefinition '[DllImport("kernel32.dll", CharSet = CharSet.Unicode)] public static extern uint GetLongPathName(string shortPath, System.Text.StringBuilder longPath, uint size);'
	}
	$buffer = New-Object System.Text.StringBuilder 32768
	$length = [WinUpdateReal.LongPath]::GetLongPathName($Path, $buffer, [uint32] $buffer.Capacity)
	if ($length -gt 0 -and $length -lt $buffer.Capacity) { $buffer.ToString() } else { $Path }
}

$t0 = Get-Date
$setup = $null
$setupProc = $null
$setupExit = $null
$directoryLock = $null
$expectFailure = $LiveBaseline -in 'locked', 'incomplete'
$expectedVersion = if ($expectFailure) { $OldVersion } else { $NewVersion }
$feed = $null
$load = @()
$hostsPath = Join-Path $env:SystemRoot 'System32\drivers\etc\hosts'
$hostsOriginalBytes = $null
$hostsModified = $false
$certPath = ''
$certThumbprint = ''
$certImported = $false
$bodySucceeded = $false

try {
	# ---- Baseline, as published ---------------------------------------------------------------------------------------------
	if (-not $UsePreparedBaseline) {
		$old = Start-Process -FilePath $OldSetup -ArgumentList '/S' -Wait -PassThru
		Evidence "v$OldVersion setup /S exit code $($old.ExitCode)"
		Check ($old.ExitCode -eq 0) "v$OldVersion setup succeeded"
	}
	$entry = Get-Entry
	Check (Test-Path -LiteralPath $exe) "v$OldVersion is installed in $installDir"
	Check ($entry -and $entry.DisplayVersion -eq $OldVersion) "the uninstall entry says $OldVersion"
	if ($PrepareBaseline) {
		if ($script:failures.Count) { throw "Baseline installation failed: $script:failures" }
		if ($Mode -eq 'feed') {
			$bodySucceeded = $true
			return
		}
	}
	$oldVersionInfo = Get-ExeVersion
	Evidence "installed exe version $($oldVersionInfo | ConvertTo-Json -Compress)"
	$fileVersionTracks = [bool]($oldVersionInfo -and ($oldVersionInfo.file -like "$OldVersion*" -or $oldVersionInfo.product -like "$OldVersion*"))
	if (-not $UsePreparedBaseline -or $Mode -eq 'feed') {
		Write-Facts 'before' | Out-Null
		New-Item -ItemType Directory -Force -Path $userData | Out-Null
		Set-Content -LiteralPath $canary -Value 'userData before the update'
	}

	# A busy computer (a virus scan, a build) slows every thread of the setup, its banner's included; -CpuLoad keeps that many
	# busy loops per logical processor running from the update to the end of the checks.
	if ($CpuLoad -gt 0) {
		foreach ($n in 1..([Environment]::ProcessorCount * $CpuLoad)) {
			$load += Start-Process -FilePath pwsh -ArgumentList '-NoProfile', '-Command', 'while ($true) {}' -WindowStyle Hidden -PassThru
		}
		Evidence "CPU load: $($load.Count) busy loops on $([Environment]::ProcessorCount) logical processors"
	}
	$nsTempBefore = @(Get-ChildItem -LiteralPath $env:TEMP -Directory -Filter 'ns*.tmp' -ErrorAction SilentlyContinue | ForEach-Object Name)

	# Release 179 spent 51 s launching and stopping the old app after the candidate was
	# available. Installer mode can prove that startup while packaging is still running.
	# Feed mode must launch only after its candidate and feed are ready.
	if ($Mode -eq 'installer' -and -not $UsePreparedBaseline) {
		$first = Start-Old @()
		$mark = $null
		for ($i = 0; $i -lt 45 -and $mark.version -ne $OldVersion; $i++) { Start-Sleep -Seconds 2; $mark = Read-Json (Join-Path $userData 'app-started.json') }
		Check ($mark.version -eq $OldVersion) "v$OldVersion started once and wrote app-started.json"
		if (-not $LiveBaseline) {
			Stop-Installed
			Start-Sleep -Seconds 3
		}
	}
	if ($PrepareBaseline) {
		if ($script:failures.Count) { throw "Baseline launch failed: $script:failures" }
		$bodySucceeded = $true
		return
	}

	if ($Mode -eq 'installer') {
		if ($UsePreparedBaseline) {
			$mark = Read-Json (Join-Path $userData 'app-started.json')
			Check ($mark.version -eq $OldVersion) "the prepared start mark still says $OldVersion"
		}
		$pending = Join-Path $env:LOCALAPPDATA 'momo-updater\pending'
		New-Item -ItemType Directory -Force -Path $pending | Out-Null
		$package = Join-Path $pending 'momo-windows-setup.exe'
		Copy-Item -LiteralPath $NewSetup -Destination $package -Force
		# A native Restart & install click (update_setup.rs) has no Electron package argument.
		if ($LiveBaseline -eq 'auto' -or $expectFailure) {
			$updaterArgs = @('--updated', '/S', '--force-run')
		} elseif ($LiveBaseline) {
			$updaterArgs = @('--updated', '--force-run')
		} else {
			$updaterArgs = @('--updated', '--force-run', "--package-file=$package")
		}
		# The pinned banner plugin keeps each setup's %TEMP%\ns*.tmp, and the next setup removes exactly the folder recorded
		# in userData (installer.nsh ompPinBanner). Rather than a second 300 MB install to see that, the record is seeded with
		# what an earlier setup leaves (a %TEMP%\ns<random>.tmp holding only SpiderBanner.dll), in %TEMP%'s long spelling:
		# where NSIS's $TEMP is the 8.3 one (the runners' TEMP is C:\Users\RUNNER~1\...) the setup must still see it under
		# $TEMP\ns (run 48214403867 refused it). This one update must remove it and record its own folder in its place.
		$bannerRecord = Join-Path $userData 'setup-banner-dir.txt'
		$tempLong = Get-LongPath ([System.IO.Path]::GetTempPath().TrimEnd('\'))
		$seededBanner = Join-Path $tempLong ('ns{0}.tmp' -f [Guid]::NewGuid().ToString('N').Substring(0, 8))
		New-Item -ItemType Directory -Force -Path $seededBanner | Out-Null
		[System.IO.File]::WriteAllBytes((Join-Path $seededBanner 'SpiderBanner.dll'), [byte[]](0x4D, 0x5A))
		[System.IO.File]::WriteAllText($bannerRecord, $seededBanner)
		Evidence "banner folder an earlier setup left, seeded in setup-banner-dir.txt: '$seededBanner'"
		Evidence "setup command: $package $($updaterArgs -join ' ')"
		Add-Snapshot 'before'
		$t0 = Get-Date
		if ($LiveBaseline) {
			$oldCore = @(Get-Process -Name momo-core | Where-Object Path -eq "$installDir\resources\momo-bin\momo-core.exe")
			if ($first.HasExited -or !$oldCore.Count) { throw 'Baseline shell or core exited before setup' }
			Evidence "running at setup launch: shell $($first.Id), core $($oldCore.Id)"
		}
		if ($expectFailure) {
			$oldHashes = Get-FileHash $exe, "$installDir\resources\app\out\preload\tauri.js", "$installDir\resources\momo-bin\momo-core.exe"
		}
		if ($LiveBaseline -eq 'locked') {
			# FILE_LIST_DIRECTORY participates in share checks, unlike FILE_READ_ATTRIBUTES alone.
			# Require an actual sharing violation on a DELETE open (the access needed by rename).
			Add-Type -Namespace WinUpdateReal -Name DirectoryLock -MemberDefinition @'
[DllImport("kernel32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
static extern Microsoft.Win32.SafeHandles.SafeFileHandle CreateFile(string path, uint access, uint share,
    IntPtr security, uint disposition, uint flags, IntPtr template);
public static Microsoft.Win32.SafeHandles.SafeFileHandle Hold(string path) {
    var handle = CreateFile(path, 1, 3, IntPtr.Zero, 3, 0x02000000, IntPtr.Zero);
    if (handle.IsInvalid) throw new System.ComponentModel.Win32Exception(Marshal.GetLastWin32Error());
    using (var probe = CreateFile(path, 0x10000, 7, IntPtr.Zero, 3, 0x02000000, IntPtr.Zero)) {
        if (!probe.IsInvalid || Marshal.GetLastWin32Error() != 32) {
            handle.Dispose();
            throw new InvalidOperationException("Expected ERROR_SHARING_VIOLATION on the installation directory");
        }
    }
    return handle;
}
'@
			$directoryLock = [WinUpdateReal.DirectoryLock]::Hold($installDir)
			Evidence 'installed directory denies rename with ERROR_SHARING_VIOLATION'
		}
		$setup = Start-Process -FilePath $package -ArgumentList $updaterArgs -PassThru
		$null = $setup.Handle
		if ($LiveBaseline) {
			# Simulate a slow teardown. The setup must wait for the live installation.
			if ($setup.WaitForExit(13000)) { throw "Setup exited during teardown ($($setup.ExitCode))" }
			if ($first.HasExited) { throw 'Setup killed the app during the grace period' }
			@($first) + $oldCore | ForEach-Object { $_ | Stop-Process -Force -ErrorAction SilentlyContinue }
		}
		$deadline = (Get-Date).AddMinutes(10)
		while (-not $setup.HasExited -and (Get-Date) -lt $deadline) { Add-Snapshot 'setup running'; Watch-ErrorWindows; Start-Sleep -Seconds 3 }
		if (-not $setup.HasExited) { Say 'FAILED the setup was still running after 10 minutes'; $script:failures += 'the setup finished in 10 minutes'; Stop-Process -Id $setup.Id -Force -ErrorAction SilentlyContinue }
		else { $setupExit = $setup.ExitCode }
		Evidence "setup exit code $setupExit after $([int]((Get-Date) - $t0).TotalSeconds) s"
	}
	else {
		Add-Snapshot 'before'
		if ($FeedScript) {
			$env:PATH = "$env:PATH;C:\Program Files\Git\usr\bin"
			$certDir = Join-Path $env:TEMP 'win-update-real-cert'
			$certPath = Join-Path $certDir 'feed-cert.pem'
			$feedLog = Join-Path $Out 'feed.log'
			$feedArgs = @(
				(Quote-WinArg $FeedScript),
				'--setup', (Quote-WinArg $NewSetup),
				'--version', $NewVersion,
				'--cert-dir', (Quote-WinArg $certDir),
				'--port', '443'
			)
			$feed = Start-Process -FilePath bun -ArgumentList $feedArgs -PassThru -RedirectStandardOutput $feedLog -RedirectStandardError (Join-Path $Out 'feed.err')
			for ($i = 0; $i -lt 30 -and -not (Test-Log $feedLog '"listening"'); $i++) { Start-Sleep -Seconds 1 }
			$feedReady = Test-Log $feedLog '"listening"'
			Check $feedReady 'the stand-in feed listens on 127.0.0.1:443'
			if (-not $feedReady) { throw 'the stand-in feed did not start listening on 127.0.0.1:443 within 30 s' }
			if (-not (Test-Path -LiteralPath $certPath)) { throw "the stand-in feed certificate was not created at $certPath" }
			$certThumbprint = Get-CertThumbprint $certPath
			if ([string]::IsNullOrWhiteSpace($certThumbprint)) { throw "the stand-in feed certificate at $certPath yielded an empty thumbprint" }
			$certImported = $true
			& certutil -addstore -f Root $certPath | Out-Null
			Check ($LASTEXITCODE -eq 0) "the stand-in's certificate is trusted in LocalMachine\Root"
			if (Test-Path -LiteralPath $hostsPath) {
				$hostsOriginalBytes = [System.IO.File]::ReadAllBytes($hostsPath)
			}
			$hostsModified = $true
			Add-Content -LiteralPath $hostsPath -Value "`r`n127.0.0.1 api.github.com"
			Clear-DnsClientCache
			# No -SkipCertificateCheck: the system's trust is what the Tauri app's WinHTTP updater uses too.
			$latest = try { Invoke-RestMethod -Uri 'https://api.github.com/repos/seuput-inc/momo/releases/latest' } catch { Evidence "probe failed: $($_.Exception.Message)"; $null }
			Check ($latest.tag_name -eq "v$NewVersion") "api.github.com answers from the stand-in through the system's name and trust (latest $($latest.tag_name))"
			$t0 = Get-Date
			$null = Start-Old @()
			Evidence "v$OldVersion launched with its real updater against the stand-in feed offering v$NewVersion"
		} else {
			$t0 = Get-Date
			$null = Start-Old @()
			Evidence "v$OldVersion launched with its real updater against GitHub's real feed, whose latest release must be v$NewVersion"
		}
		# The app's updater checks, downloads, counts down, starts the setup and quits; the setup then runs on its own.
		$seen = $false
		$deadline = (Get-Date).AddMinutes(25)
		$tick = 0
		while ((Get-Date) -lt $deadline) {
			$running = @(Get-Process -Name 'momo-windows-setup' -ErrorAction SilentlyContinue)
			if ($running.Count) {
				$seen = $true
				# A handle opened while it runs keeps the exit code readable after it ends (the updater started it, not this script).
				if (-not $setupProc) { $setupProc = $running[0]; $null = $setupProc.Handle }
			} elseif ($seen) { break }
			if ($seen -or $tick % 5 -eq 0) { Add-Snapshot $(if ($seen) { 'setup running' } else { 'waiting for the updater' }) }
			if ($seen) { Watch-ErrorWindows }
			$tick++
			Start-Sleep -Seconds 3
		}
		Check $seen "v$OldVersion's own updater started the setup within 25 minutes"
		Evidence "the setup ran from second $([int]((Get-Date) - $t0).TotalSeconds) of the wait"
		if ($setupProc -and $setupProc.HasExited) { $setupExit = $setupProc.ExitCode }
		Evidence "setup exit code $setupExit (started by v$OldVersion's updater, which does not read it)"
	}

	# ---- whether a crash of the setup shows the person anything ---------------------------------------------------------------
	# A crashing process starts WerFault before it ends, so with no setup and no WerFault left nothing more can appear; a
	# WerFault that is there gets up to 5 s to show its window.
	Wait-Until { -not @(Get-Process -Name 'momo-windows-setup', 'WerFault', 'WerFaultSecure' -ErrorAction SilentlyContinue).Count }
	Watch-ErrorWindows
	$errorWindows = Get-ErrorWindows
	Evidence "error windows on screen now: $(if ($errorWindows.Count) { $errorWindows -join '; ' } else { 'none' }); seen while the setup ran: $(if ($script:errorSeen) { $script:errorSeen } else { 'none' })"
	Check (-not $script:errorSeen -and $errorWindows.Count -eq 0) 'no Windows error window appeared during or after the update'
	Evidence "WerFault processes: $(@(Get-Process -Name WerFault, WerFaultSecure -ErrorAction SilentlyContinue | ForEach-Object { "$($_.ProcessName) pid $($_.Id) window '$($_.MainWindowTitle)'" }) -join '; ')"
	Evidence "interactive desktop: session $((Get-Process -Id $PID).SessionId), explorer $(@(Get-Process explorer -ErrorAction SilentlyContinue).Count)"
	foreach ($key in 'HKCU:\Software\Microsoft\Windows\Windows Error Reporting', 'HKLM:\SOFTWARE\Microsoft\Windows\Windows Error Reporting') {
		$wer = Get-ItemProperty -LiteralPath $key -ErrorAction SilentlyContinue
		Evidence "WER setting ${key}: DontShowUI=$($wer.DontShowUI) Disabled=$($wer.Disabled) DontSendAdditionalData=$($wer.DontSendAdditionalData)"
	}
	$werOut = Join-Path $Out 'wer'
	New-Item -ItemType Directory -Force -Path $werOut | Out-Null
	$werReports = @(foreach ($root in "$env:LOCALAPPDATA\Microsoft\Windows\WER", "$env:ProgramData\Microsoft\Windows\WER") {
			foreach ($kind in 'ReportArchive', 'ReportQueue') {
				Get-ChildItem -LiteralPath (Join-Path $root $kind) -Directory -ErrorAction SilentlyContinue | Where-Object { $_.Name -match 'momo|Momo' }
			}
		})
	foreach ($report in $werReports) {
		Copy-Item -LiteralPath (Join-Path $report.FullName 'Report.wer') -Destination (Join-Path $werOut "$($report.Parent.Name)-$($report.Name).wer") -ErrorAction SilentlyContinue
	}
	Evidence "WER reports: $(if ($werReports.Count) { ($werReports | ForEach-Object { "$($_.Parent.Name)\$($_.Name)" }) -join '; ' } else { 'none' })"
	$crashEvents = @(Get-WinEvent -FilterHashtable @{ LogName = 'Application'; StartTime = $t0; Id = 1000, 1001 } -ErrorAction SilentlyContinue |
			Where-Object { $_.Message -match 'momo-windows-setup' })
	$crashEvents | Select-Object TimeCreated, ProviderName, Id, Message | ConvertTo-Json -Depth 3 | Set-Content -LiteralPath (Join-Path $werOut 'events-1000-1001.json')
	Evidence "setup crash events: 1000 x$(@($crashEvents | Where-Object Id -eq 1000).Count), 1001 x$(@($crashEvents | Where-Object Id -eq 1001).Count)"
	Save-Screen 'screen-after.png'

	# ---- what the person would see -------------------------------------------------------------------------------------------
	# A setup that succeeded waited for app-started.json itself, so this is only a grace for the old app's restore path.
	$mark = $null
	for ($i = 0; $i -lt 30 -and ($mark.version -ne $expectedVersion -or ($expectFailure -and $mark.pid -eq $first.Id)); $i++) { Start-Sleep -Seconds 2; $mark = Read-Json (Join-Path $userData 'app-started.json') }
	if ($Mode -eq 'feed') {
		$updateLog = Join-Path $userData 'logs\gui-runtime.jsonl'
		for ($i = 0; $i -lt 30 -and -not (Test-Log $updateLog '"event":"result"'); $i++) { Start-Sleep -Seconds 2 }
	}
	Add-Snapshot 'after'
	# Up to 5 s for the installed app's Momo.exe and momo-core.exe the checks below look for; at once when both run.
	Wait-Until { $names = @(Get-Snapshot | Where-Object { $_.path -like "$installDir*" } | ForEach-Object { $_.name }); ($names -contains 'Momo.exe') -and ($names -contains 'momo-core.exe') }
	Add-Snapshot 'after settled'

	Write-Facts 'after' | Out-Null
	$entry = Get-Entry
	$setupText = if (Test-Path -LiteralPath $setupLog) { Get-Content -Raw -LiteralPath $setupLog } else { '' }
	$runningApp = @(Get-Snapshot | Where-Object { $_.name -eq 'Momo.exe' -and $_.path -eq $exe })
	$runningCore = @(Get-Snapshot | Where-Object { $_.name -eq 'momo-core.exe' -and $_.path -eq "$installDir\resources\momo-bin\momo-core.exe" })
	$runningNode = @(Get-Snapshot | Where-Object { $_.name -eq 'node.exe' -and $_.path -like "$installDir*" })
	$runningWebView = @(Get-Snapshot | Where-Object { $_.name -eq 'msedgewebview2.exe' })
	Evidence "after: Momo.exe processes $($runningApp.Count), momo-core.exe $($runningCore.Count), node.exe from the install $($runningNode.Count), msedgewebview2.exe $($runningWebView.Count)"
	Evidence "after: uninstall entry $($entry.DisplayVersion), exe $((Get-ExeVersion) | ConvertTo-Json -Compress), shortcuts $((Get-Shortcuts) | ConvertTo-Json -Compress -Depth 3)"
	Evidence "after: app-started.json $((Get-Content -Raw -LiteralPath (Join-Path $userData 'app-started.json') -ErrorAction SilentlyContinue))"
	Evidence "after: setup log: $($setupText.Trim() -replace '\s*\r?\n\s*', ' | ')"

	Check ($entry -and $entry.DisplayVersion -eq $expectedVersion) "the uninstall entry says $expectedVersion (Settings > Apps)"
	$newVersionInfo = Get-ExeVersion
	if ($fileVersionTracks) {
		Check ($newVersionInfo -and ($newVersionInfo.file -like "$expectedVersion*" -or $newVersionInfo.product -like "$expectedVersion*")) "Momo.exe's file version is $expectedVersion"
	} else { Evidence "Momo.exe's file version did not track the app version in v$OldVersion; not asserted" }
	foreach ($relative in 'Momo.exe', 'resources\app\out\preload\tauri.js', 'resources\app\out\renderer\index.html', 'resources\momo-bin\momo-core.exe', 'resources\momo-bin\momo.exe') {
		Check ((Get-Item -LiteralPath (Join-Path $installDir $relative)).Length -gt 0) "installed $relative"
	}
	Check ($mark.version -eq $expectedVersion) "app-started.json names $expectedVersion (the new app's first page loaded)"
	Check (-not (Test-Path -LiteralPath "$installDir.move-backup")) 'no .move-backup folder is left beside the install'
	Check (Test-Path -LiteralPath $canary) 'userData is kept (the canary file written before the update is there)'
	Check ($runningCore.Count -gt 0) 'momo-core.exe of the install is running after the update'
	Check ($runningNode.Count -eq 0) 'the installed app runs without a Node process'
	Check (-not (Test-Path -LiteralPath (Join-Path $installDir 'resources\node'))) 'the installed app carries no Node runtime'
	Check (-not (Test-Path -LiteralPath (Join-Path $installDir 'resources\app\out\main'))) 'the installed app carries no main bundle'
	if ($LiveBaseline) {
		$display = if ($LiveBaseline -eq 'click') { 'visible' } else { 'silent' }
		Check ($setupText.Contains("begin update ($display)") -and $setupText.Contains('wait-exit: no installed processes remain')) 'the setup confirmed exit in the requested mode'
		Check ($mark.pid -ne $first.Id) 'the previous shell was replaced'
		Check ($runningApp.pid -contains $mark.pid) 'the running shell wrote the start marker'
	}
	Check ($runningApp.Count -eq 1) 'one installed Momo.exe is running after the update'
	if ($expectFailure) {
		Check ($setupExit -eq 2) 'setup reported failure'
		Check ((Read-Json (Join-Path $userData 'update-start-failed.json')).version -eq $NewVersion) 'the failed version is held'
		foreach ($item in $oldHashes) {
			Check ((Get-FileHash -LiteralPath $item.Path).Hash -eq $item.Hash) "original bytes retained for $($item.Path)"
		}
		if ($LiveBaseline -eq 'locked') {
			Check ($setupText -match 'backup: rename refused, retrying.*' -and $setupText -match 'backup: rename still blocked' -and $setupText -notmatch 'previous installation set aside') 'the lock prevented replacement after retries'
		} else {
			Check ($setupText -match 'incomplete: .*tauri\.js' -and $setupText -match 'restored previous installation') 'missing preload caused a rollback'
		}
	} else {
		Check ($setupText -notmatch 'incomplete|start-failed|putting the old app back') 'the setup log has no incomplete, start-failed or rollback line'
		Check ($setupText -notmatch 'banner: SpiderBanner.dll was not pinned') "the setup pinned electron-builder's banner plugin (installer.nsh ompPinBanner)"
		Check (-not (Test-Path -LiteralPath (Join-Path $userData 'update-start-failed.json'))) 'no update-start-failed.json'
		if ($LiveBaseline) { Check ($setupText.Contains('verified installed files')) 'the setup verified the installation' }
		Test-SingleUpdateStart
	}
	if ($Mode -eq 'installer' -and -not $expectFailure) {
		Check ($setupExit -eq 0) 'the setup exited 0'
	}
	if ($Mode -eq 'installer' -and (!$LiveBaseline -or $LiveBaseline -eq 'click')) {
		# The banner contract in one update (see the seeding above): the folder an earlier setup left is gone, this setup
		# recorded its own, and that one is what the next setup removes (under %TEMP%\ns, only SpiderBanner.dll, which no
		# process holds once this setup ended).
		$first = if (Test-Path -LiteralPath $bannerRecord) { (Get-Content -Raw -LiteralPath $bannerRecord).Trim() } else { '' }
		$firstItems = @(if ($first) { Get-ChildItem -LiteralPath $first -Force -ErrorAction SilentlyContinue | ForEach-Object Name })
		Evidence "banner folder recorded by the update: '$first' ($($firstItems -join ', '))"
		Check (-not (Test-Path -LiteralPath $seededBanner)) "the update removed the banner folder recorded by the setup before it"
		$firstLong = Get-LongPath $first
		Check ($first -and $firstLong -ne $seededBanner) 'the update recorded its own banner folder'
		Check ($first -and (Test-Path -LiteralPath (Join-Path $first 'SpiderBanner.dll'))) 'the update recorded its banner folder, which holds SpiderBanner.dll'
		# The record is $PLUGINSDIR in NSIS's spelling of %TEMP% (8.3 on the runners): compared in the long one.
		$tempNs = Join-Path $tempLong 'ns'
		$bannerFree = $false
		if ($first) { try { ([System.IO.File]::Open((Join-Path $first 'SpiderBanner.dll'), 'Open', 'ReadWrite', 'None')).Dispose(); $bannerFree = $true } catch { Evidence "SpiderBanner.dll is held: $($_.Exception.Message)" } }
		Check ($firstLong.StartsWith($tempNs, [System.StringComparison]::OrdinalIgnoreCase) -and $firstItems.Count -eq 1 -and $bannerFree) "the recorded folder is one the next setup removes: under %TEMP%\ns, only SpiderBanner.dll, and no process holds it"
	}
	elseif ($Mode -eq 'feed') {
		$rows = Get-UpdateRows
		$events = @($rows | ForEach-Object { "$($_.message) $($_.details.event)".Trim() })
		foreach ($wanted in 'check found', 'download verified', 'swap helper', 'swap result') { Check ($events -contains $wanted) "the update log has `"$wanted`"" }
		$result = $rows | Where-Object { $_.message -eq 'swap' -and $_.details.event -eq 'result' } | Select-Object -Last 1
		if ($releaseFeed) {
			$scheduler = $rows | Where-Object { $_.appVersion -eq $OldVersion -and $_.message -eq 'scheduler' }
			Check ($scheduler.details.event -contains 'countdown') 'the baseline announced the automatic restart'
			Check ([bool]($scheduler | Where-Object { $_.details.event -eq 'install' -and $_.details.trigger -eq 'auto' })) 'the baseline scheduler started installation automatically'
			Check ($result.details.trigger -eq 'auto') 'the new app confirmed the automatic update'
		}
		Check ($result.details.outcome -eq 'installed') "the new app logged swap result outcome installed (got '$($result.details.outcome)')"
		Check (-not ($rows | Where-Object { $_.details.outcome -eq 'rolled back' })) 'no `swap result` says rolled back'
	}

	# ---- everything the run left ---------------------------------------------------------------------------------------------
	Save-Text $setupLog 'momo-setup.log'
	Save-Text (Join-Path $userData 'update-start-failed.json') 'update-start-failed.json'
	Save-Text (Join-Path $userData 'app-started.json') 'app-started.json'
	Save-Text (Join-Path $userData 'update-install.json') 'update-install.json'
	Save-UpdateLogs
	Save-Text (Join-Path $userData 'tauri-local-storage-import.json') 'tauri-local-storage-import.json'
	if ($feed) { Save-Text (Join-Path $Out 'feed.log') 'feed-requests.log' }
	Get-ChildItem -LiteralPath $userData -Recurse -Depth 2 -Force -ErrorAction SilentlyContinue | Select-Object -First 400 -ExpandProperty FullName |
		Set-Content -LiteralPath (Join-Path $Out 'userdata-tree.txt')
	try {
		Get-WinEvent -FilterHashtable @{ LogName = 'Application'; StartTime = $t0; Level = 1, 2, 3 } -ErrorAction Stop |
			Where-Object { $_.Message -match 'Momo|msedgewebview2|node\.exe|momo' } | Select-Object -First 30 TimeCreated, ProviderName, Id, Message |
			ConvertTo-Json -Depth 3 | Set-Content -LiteralPath (Join-Path $Out 'application-events.json')
	} catch { Say "note: no Application-log errors for the apps ($($_.Exception.Message))" }

	$nsTempLeft = @(Get-ChildItem -LiteralPath $env:TEMP -Directory -Filter 'ns*.tmp' -ErrorAction SilentlyContinue | Where-Object { $_.Name -notin $nsTempBefore })
	Evidence "setup temp folders left in %TEMP%: $(if ($nsTempLeft.Count) { ($nsTempLeft | ForEach-Object { "$($_.Name) [$((Get-ChildItem -LiteralPath $_.FullName -Recurse -File -ErrorAction SilentlyContinue | ForEach-Object Name) -join ', ')]" }) -join '; ' } else { 'none' })"
	$bodySucceeded = $true
} finally {
	$cleanupErrors = @()
	if ($directoryLock) { $directoryLock.Dispose() }
	foreach ($proc in @($load) + @($setup, $setupProc, $feed)) {
		if ($proc) {
			try {
				if (-not $proc.HasExited) { Stop-Process -Id $proc.Id -Force -ErrorAction Stop }
			} catch {
				try {
					if (-not $proc.HasExited) {
						$cleanupErrors += "could not stop process $($proc.Id): $($_.Exception.Message)"
					}
				} catch {
					$cleanupErrors += "could not verify process $($proc.Id) exit: $($_.Exception.Message)"
				}
			}
		}
	}
	try {
		Stop-Installed
		$surviving = @()
		$stopDeadline = (Get-Date).AddSeconds(3)
		do {
			$surviving = @(Get-Process -ErrorAction SilentlyContinue | Where-Object { $_.Path -and $_.Path -like "$installDir\*" })
			if ($surviving.Count -eq 0) { break }
			foreach ($proc in $surviving) {
				try {
					Stop-Process -Id $proc.Id -Force -ErrorAction Stop
				} catch {
					if (Get-Process -Id $proc.Id -ErrorAction SilentlyContinue) {
						$cleanupErrors += "could not stop installed process $($proc.ProcessName) ($($proc.Id)): $($_.Exception.Message)"
					}
				}
			}
			Start-Sleep -Milliseconds 250
		} while ((Get-Date) -lt $stopDeadline)
		$surviving = @(Get-Process -ErrorAction SilentlyContinue | Where-Object { $_.Path -and $_.Path -like "$installDir\*" })
		if ($surviving.Count -gt 0) {
			$names = ($surviving | ForEach-Object { "$($_.ProcessName) ($($_.Id))" }) -join ', '
			$cleanupErrors += "installed app processes still running after Stop-Installed: $names"
		}
	} catch {
		$cleanupErrors += "could not stop installed app processes: $($_.Exception.Message)"
	}
	if ($hostsModified) {
		try {
			if ($null -ne $hostsOriginalBytes) {
				[System.IO.File]::WriteAllBytes($hostsPath, $hostsOriginalBytes)
			} else {
				Remove-Item -LiteralPath $hostsPath -Force -ErrorAction Stop
			}
		} catch {
			$cleanupErrors += "could not restore hosts file: $($_.Exception.Message)"
		}
		try {
			Clear-DnsClientCache -ErrorAction Stop
		} catch {
			$cleanupErrors += "could not clear DNS client cache: $($_.Exception.Message)"
		}
		$hostsModified = $false
	}
	try {
		if (-not $certThumbprint -and $certPath -and (Test-Path -LiteralPath $certPath)) {
			$certThumbprint = Get-CertThumbprint $certPath
		}
		if ($certThumbprint) {
			$certStorePath = "Cert:\LocalMachine\Root\$certThumbprint"
			if (Test-Path -LiteralPath $certStorePath) {
				& certutil -delstore Root $certThumbprint | Out-Null
				if ($LASTEXITCODE -ne 0) {
					$cleanupErrors += "certutil -delstore Root $certThumbprint exited $LASTEXITCODE"
				} elseif (Test-Path -LiteralPath $certStorePath) {
					$cleanupErrors += "stand-in certificate $certThumbprint is still present in LocalMachine\Root after removal"
				}
			}
			$certImported = $false
		}
	} catch {
		$cleanupErrors += "could not clean up stand-in certificate: $($_.Exception.Message)"
		$certImported = $false
	}
	if ($cleanupErrors.Count -gt 0) {
		foreach ($err in $cleanupErrors) {
			try { Say "FAILED cleanup: $err" } catch {}
		}
		if ($bodySucceeded) {
			throw "Cleanup failed ($($cleanupErrors.Count)): $($cleanupErrors -join '; ')"
		}
	}
}
if ($script:failures.Count) { Say "RESULT: FAILED ($($script:failures.Count)): $($script:failures -join '; ')"; exit 1 }
Say 'RESULT: ok'
