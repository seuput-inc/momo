<#
Checks the packaged Windows setup (electron-builder.win.yml: one click, per
user). ci.yml runs each mode on its own windows-latest runner
(`gh workflow run ci.yml -f installer_check=true`).

  -Mode silent  `setup /S`: per-user install in %LOCALAPPDATA%\Programs\momo,
                Start-menu and desktop shortcuts to it, one HKCU uninstall
                entry and none in HKLM; the installed app opens its window
                (renderer page over CDP); the installed app, started the way a user
                starts it, stages the bundled ai-memory.exe into
                %LOCALAPPDATA%\momo\tools, sets its logon entry and server
                up and writes nothing to ~\.omp (Assert-AiMemoryService).
                A failed startup proof restores the installed folder and its
                uninstall entry before uninstalling while that server runs.
  -Mode ui      What a double-click runs (no arguments): it must finish on its
                own with no page or question (a one-click window with a
                progress bar, no Next/Install/Browse button), install the same
                way, and start Momo with a window by itself.
  -Mode legacy  -LegacySetup (an assisted-installer release) installed for all
                users first; `setup /S` must remove that copy (HKLM entry,
                Program Files folder, all-users shortcuts) and install per user.

Each mode needs a machine without an existing install and uninstalls what it installed.
#>
param(
	[Parameter(Mandatory)] [string] $Setup,
	[Parameter(Mandatory)] [ValidateSet('silent', 'ui', 'legacy')] [string] $Mode,
	[string] $LegacySetup = '',
	[string] $Captures = ''
)
$ErrorActionPreference = 'Stop'
$Setup = (Resolve-Path -LiteralPath $Setup).Path
$installDir = Join-Path $env:LOCALAPPDATA 'Programs\momo'
$exe = Join-Path $installDir 'Momo.exe'
$startMenuLink = Join-Path ([Environment]::GetFolderPath('Programs')) 'Momo.lnk'
$desktopLink = Join-Path ([Environment]::GetFolderPath('Desktop')) 'Momo.lnk'
$uninstallKeys = @{
	HKCU = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall'
	HKLM = 'HKLM:\Software\Microsoft\Windows\CurrentVersion\Uninstall'
}

function Fail([string] $Message) {
	# What main logged last: a launch that never opened its window says why here.
	$runtime = Join-Path $env:APPDATA 'momo\logs\gui-runtime.jsonl'
	if (Test-Path -LiteralPath $runtime) {
		Get-Content -LiteralPath $runtime -Tail 15 | ForEach-Object { Write-Host "     runtime: $($_.Substring(0, [Math]::Min(700, $_.Length)))" }
	}
	throw "FAIL ($Mode): $Message"
}
function Ok([string] $Message) { Write-Host "ok   $Message" }

function Get-UninstallEntries([string] $Hive) {
	@(Get-ChildItem $uninstallKeys[$Hive] -ErrorAction SilentlyContinue |
			ForEach-Object { Get-ItemProperty $_.PSPath } |
			Where-Object { $_.DisplayName -like 'Momo*' })
}

function Wait-Until([scriptblock] $Condition, [int] $Seconds, [string] $What) {
	$deadline = (Get-Date).AddSeconds($Seconds)
	while ((Get-Date) -lt $deadline) {
		if (& $Condition) { return }
		Start-Sleep -Milliseconds 250
	}
	Fail "timed out after $Seconds s waiting for $What"
}

function Get-ShortcutTarget([string] $Link) {
	(New-Object -ComObject WScript.Shell).CreateShortcut($Link).TargetPath
}

function Save-Screen([string] $Name) {
	if (-not $Captures) { return }
	try {
		Add-Type -AssemblyName System.Windows.Forms, System.Drawing
		New-Item -ItemType Directory -Force -Path $Captures | Out-Null
		$bounds = [System.Windows.Forms.Screen]::PrimaryScreen.Bounds
		$bitmap = New-Object System.Drawing.Bitmap $bounds.Width, $bounds.Height
		$graphics = [System.Drawing.Graphics]::FromImage($bitmap)
		$graphics.CopyFromScreen($bounds.Location, [System.Drawing.Point]::Empty, $bounds.Size)
		$bitmap.Save((Join-Path $Captures "$Name.png"), [System.Drawing.Imaging.ImageFormat]::Png)
		$graphics.Dispose()
		$bitmap.Dispose()
	} catch {
		Write-Host "note: no screen capture ($($_.Exception.Message))"
	}
}

# The one-click setup's window, read through Win32 rather than UI Automation: electron-builder's one-click
# template (SpiderBanner /MODERN) hides the NSIS page, shrinks the setup window and draws its own child dialog
# with a msctls_progress32 on a second thread. Every window the setup process owns is recorded, so a failure
# prints what the setup did show.
$setupWindowsSource = @'
using System;
using System.Collections.Generic;
using System.Runtime.InteropServices;
using System.Text;

public static class SetupWindows {
	delegate bool EnumProc(IntPtr hwnd, IntPtr data);
	[StructLayout(LayoutKind.Sequential)] struct Rect { public int Left, Top, Right, Bottom; }
	[DllImport("user32.dll")] static extern bool EnumWindows(EnumProc proc, IntPtr data);
	[DllImport("user32.dll")] static extern bool EnumChildWindows(IntPtr parent, EnumProc proc, IntPtr data);
	[DllImport("user32.dll")] static extern uint GetWindowThreadProcessId(IntPtr hwnd, out uint pid);
	[DllImport("user32.dll")] static extern bool IsWindowVisible(IntPtr hwnd);
	[DllImport("user32.dll")] static extern bool GetWindowRect(IntPtr hwnd, out Rect rect);
	[DllImport("user32.dll")] static extern int GetDlgCtrlID(IntPtr hwnd);
	[DllImport("user32.dll", CharSet = CharSet.Unicode)] static extern int GetClassName(IntPtr hwnd, StringBuilder text, int max);
	// No WM_GETTEXT round trip into the busy setup.
	[DllImport("user32.dll", CharSet = CharSet.Unicode)] static extern int InternalGetWindowText(IntPtr hwnd, StringBuilder text, int max);
	[DllImport("user32.dll")] static extern IntPtr SendMessageTimeout(IntPtr hwnd, uint msg, IntPtr wParam, IntPtr lParam, uint flags, uint timeoutMs, out IntPtr result);
	const uint PBM_GETPOS = 0x0408;
	const uint SMTO_ABORTIFHUNG = 0x0002;

	public static bool SawProgress;
	public static int MaxProgress = -1;
	public static readonly HashSet<string> Buttons = new HashSet<string>();
	public static readonly List<string> Seen = new List<string>();
	static readonly HashSet<string> seenKeys = new HashSet<string>();

	static string ClassOf(IntPtr hwnd) { var text = new StringBuilder(256); GetClassName(hwnd, text, text.Capacity); return text.ToString(); }
	static string TextOf(IntPtr hwnd) { var text = new StringBuilder(512); InternalGetWindowText(hwnd, text, text.Capacity); return text.ToString(); }
	static bool Overlaps(Rect a, Rect b) { return a.Left < b.Right && b.Left < a.Right && a.Top < b.Bottom && b.Top < a.Bottom; }

	static void Note(string line) {
		if (Seen.Count < 300 && seenKeys.Add(line)) Seen.Add(line);
	}

	static string Describe(IntPtr hwnd, Rect rect, bool visible) {
		return string.Format("{0} id={1} '{2}' {3} {4}x{5} at {6},{7}", ClassOf(hwnd), GetDlgCtrlID(hwnd), TextOf(hwnd),
			visible ? "visible" : "hidden", rect.Right - rect.Left, rect.Bottom - rect.Top, rect.Left, rect.Top);
	}

	// Returns how many top-level windows of the process are visible now. A progress bar or button counts only
	// while it and its window are visible and it lies inside that window (the shrunken setup window leaves the
	// NSIS buttons outside it).
	public static int Poll(int pid) {
		int visibleWindows = 0;
		EnumWindows((top, unusedTop) => {
			uint owner;
			GetWindowThreadProcessId(top, out owner);
			if (owner != (uint)pid) return true;
			Rect topRect;
			GetWindowRect(top, out topRect);
			bool topVisible = IsWindowVisible(top) && topRect.Right > topRect.Left && topRect.Bottom > topRect.Top;
			if (topVisible) visibleWindows++;
			Note("window " + Describe(top, topRect, topVisible));
			EnumChildWindows(top, (child, unusedChild) => {
				Rect rect;
				GetWindowRect(child, out rect);
				bool visible = topVisible && IsWindowVisible(child) && rect.Right > rect.Left && rect.Bottom > rect.Top && Overlaps(rect, topRect);
				string cls = ClassOf(child);
				// Static/edit text changes with every file; the class, id and state are what matter.
				Note("  " + (cls == "msctls_progress32" || cls == "Button" ? Describe(child, rect, visible) : string.Format("{0} id={1} {2}", cls, GetDlgCtrlID(child), visible ? "visible" : "hidden")));
				if (!visible) return true;
				if (cls == "msctls_progress32") {
					SawProgress = true;
					IntPtr pos;
					if (SendMessageTimeout(child, PBM_GETPOS, IntPtr.Zero, IntPtr.Zero, SMTO_ABORTIFHUNG, 200, out pos) != IntPtr.Zero)
						MaxProgress = Math.Max(MaxProgress, pos.ToInt32());
				} else if (cls == "Button") {
					Buttons.Add(TextOf(child).Replace("&", ""));
				}
				return true;
			}, IntPtr.Zero);
			return true;
		}, IntPtr.Zero);
		return visibleWindows;
	}
}
'@

function Assert-PerUserInstall {
	if (-not (Test-Path -LiteralPath $exe)) { Fail "$exe is missing" }
	Ok "installed in $installDir"
	$memory = Join-Path $installDir 'resources\ai-memory-bin\ai-memory.exe'
	if (-not (Test-Path -LiteralPath $memory)) { Fail "$memory is missing (the bundled ai-memory)" }
	$pinned = (Get-Content -Raw -LiteralPath (Join-Path $PSScriptRoot '..\native\memory\momo.json') | ConvertFrom-Json).version
	$memoryVersion = (& $memory --version | Out-String).Trim()
	if ($LASTEXITCODE -ne 0 -or $memoryVersion -notlike "*$pinned*") { Fail "$memory --version printed '$memoryVersion' (exit $LASTEXITCODE), expected $pinned" }
	Ok "bundled ai-memory runs: $memoryVersion"
	$desktopTool = Join-Path $installDir 'resources\agent-desktop-bin\agent-desktop.exe'
	if (-not (Test-Path -LiteralPath $desktopTool)) { Fail "$desktopTool is missing (the bundled agent-desktop)" }
	$pinnedDesktop = (Get-Content -Raw -LiteralPath (Join-Path $PSScriptRoot 'agent-desktop-pin.json') | ConvertFrom-Json).version
	$desktopVersion = (& $desktopTool --version | Out-String).Trim()
	if ($LASTEXITCODE -ne 0 -or $desktopVersion -ne "agent-desktop $pinnedDesktop") { Fail "$desktopTool --version printed '$desktopVersion' (exit $LASTEXITCODE), expected agent-desktop $pinnedDesktop" }
	Ok "bundled agent-desktop runs: $desktopVersion"
	$entries = Get-UninstallEntries HKCU
	if ($entries.Count -ne 1) { Fail "expected one per-user uninstall entry, found $($entries.Count)" }
	$entry = $entries[0]
	if ($entry.QuietUninstallString -notlike "*$installDir*") { Fail "the uninstall entry points elsewhere: $($entry.QuietUninstallString)" }
	Ok "uninstall entry '$($entry.DisplayName)' $($entry.DisplayVersion): $($entry.QuietUninstallString)"
	if ((Get-UninstallEntries HKLM).Count -ne 0) { Fail 'an all-users uninstall entry exists' }
	Ok 'no all-users uninstall entry'
	foreach ($link in @($startMenuLink, $desktopLink)) {
		if (-not (Test-Path -LiteralPath $link)) { Fail "$link is missing" }
		$target = Get-ShortcutTarget $link
		if ($target -ne $exe) { Fail "$link points to $target" }
		Ok "$link -> $target"
	}
	$entry
}

function Stop-App {
	Get-Process Momo -ErrorAction SilentlyContinue | Stop-Process -Force
	Wait-Until { -not (Get-Process Momo -ErrorAction SilentlyContinue) } 30 'Momo to exit'
}

# The desktop shell (or Electron main): no `--type=` and no other Momo.exe parent.
# The Rust shell owns momo-core.exe under resources\momo-bin.
function Get-MainPids {
	$all = @(Get-CimInstance Win32_Process -Filter "Name = 'Momo.exe'" -ErrorAction SilentlyContinue)
	$ids = @($all | ForEach-Object { $_.ProcessId })
	@($all | Where-Object { $_.CommandLine -notmatch '--type=' -and $ids -notcontains $_.ParentProcessId } |
			ForEach-Object { $_.ProcessId })
}

# Momo.exe and this app's WebView2 processes (their command lines carry its <userData>\tauri-webview folder).
function Show-AppProcesses {
	Get-CimInstance Win32_Process -Filter "Name = 'Momo.exe' or Name = 'msedgewebview2.exe'" -ErrorAction SilentlyContinue |
		Where-Object { $_.Name -eq 'Momo.exe' -or $_.CommandLine -match 'momo\\tauri-webview' } |
		ForEach-Object { Write-Host "     $($_.Name) pid $($_.ProcessId) parent $($_.ParentProcessId): $($_.CommandLine)" }
}

function Show-GpuEvidence {
	Show-AppProcesses
	$data = Join-Path $env:APPDATA 'momo'
	foreach ($spec in @(
		@{ Name = 'gpu-runtime.jsonl'; Path = 'logs\gui-runtime.jsonl'; Pattern = '"source":"(gpu-fallback|launch-guard|child-process)"' },
		@{ Name = 'gpu-shell.jsonl'; Path = 'shell-webview\shell.log.jsonl'; Pattern = '"event":"(child\.[^"]+|node\.[^"]+|app\.[^"]+|cef\.[^"]+)"' }
	)) {
		$file = Join-Path $data $spec.Path
		if (-not (Test-Path -LiteralPath $file)) { continue }
		$lines = @(Get-Content -LiteralPath $file -Tail 1000 | Where-Object { $_ -match $spec.Pattern })
		foreach ($line in $lines) { Write-Host "     $line" }
		if ($Captures) { $lines | Set-Content -LiteralPath (Join-Path $Captures $spec.Name) -Encoding utf8 }
	}
	$marker = Join-Path $data 'gpu-fallback.json'
	if (Test-Path -LiteralPath $marker) { Write-Host "     GPU marker: $(Get-Content -LiteralPath $marker -Raw)" }
}

# A fresh install must not open and close by itself (v0.44.0: a GPU-fallback relaunch loop on a laptop): the
# same single main process for 60 s, and no relaunch or safe mode in its runtime log.
function Assert-StaysUp([int] $Seconds = 60) {
	$first = Get-MainPids
	if ($first.Count -ne 1) { Fail "expected one Momo main process, found $($first.Count)" }
	$deadline = (Get-Date).AddSeconds($Seconds)
	while ((Get-Date) -lt $deadline) {
		Start-Sleep -Seconds 2
		$now = Get-MainPids
		if ($now.Count -ne 1 -or $now[0] -ne $first[0]) {
			Save-Screen 'app-restarted'
			Show-AppProcesses
			Fail "the Momo main process changed within $Seconds s (was $($first[0]), now $($now -join ', ')): it restarted itself"
		}
	}
	Ok "one Momo main process ($($first[0])) stayed up for $Seconds s"
	$log = Join-Path $env:APPDATA 'momo\logs\gui-runtime.jsonl'
	$lines = if (Test-Path -LiteralPath $log) { @(Get-Content -LiteralPath $log) } else { @() }
	$gpu = @($lines | Where-Object { $_ -match '"source":"(gpu-fallback|launch-guard|child-process)"' })
	foreach ($line in $gpu) { Write-Host "     $line" }
	if (@($lines | Where-Object { $_ -match 'relaunching with software rendering' }).Count -ne 0) { Fail 'the GPU fallback relaunched the app' }
	if (@($lines | Where-Object { $_ -match '"source":"launch-guard"' }).Count -ne 0) { Fail 'the app started in safe mode (crash loop)' }
	Ok "no GPU relaunch and no safe mode in gui-runtime.jsonl ($($lines.Count) lines)"
}

# This app's WebView2 GPU process: msedgewebview2.exe --type=gpu-process under the WebView2 browser process the main
# Momo.exe started (its --user-data-dir is <userData>\tauri-webview), never another app's WebView2 or Edge.
function Get-WebViewGpuPids([int] $MainId) {
	$all = @(Get-CimInstance Win32_Process -Filter "Name = 'msedgewebview2.exe'" -ErrorAction SilentlyContinue)
	$browsers = @($all | Where-Object { $_.ParentProcessId -eq $MainId -and $_.CommandLine -notmatch '--type=' } |
			ForEach-Object { $_.ProcessId })
	@($all | Where-Object { $browsers -contains $_.ParentProcessId -and $_.CommandLine -match '--type=gpu-process' } |
			ForEach-Object { $_.ProcessId })
}

# Ends a process the way a driver crash does (exit code 0xC0000005, which Chromium reports as "crashed";
# Stop-Process's exit code 1 reads as "killed"). Throws with the Win32 error when it cannot.
function Stop-ProcessAsCrash([int] $ProcessId) {
	if (-not ('GpuCrash' -as [type])) {
		Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
public static class GpuCrash {
	[DllImport("kernel32.dll", SetLastError = true)] static extern IntPtr OpenProcess(uint access, bool inherit, int pid);
	[DllImport("kernel32.dll", SetLastError = true)] static extern bool TerminateProcess(IntPtr process, uint code);
	[DllImport("kernel32.dll")] static extern bool CloseHandle(IntPtr handle);
	public static void Crash(int pid) {
		IntPtr handle = OpenProcess(0x0001, false, pid);
		if (handle == IntPtr.Zero) throw new System.ComponentModel.Win32Exception(Marshal.GetLastWin32Error());
		try {
			if (!TerminateProcess(handle, 0xC0000005))
				throw new System.ComponentModel.Win32Exception(Marshal.GetLastWin32Error());
		} finally { CloseHandle(handle); }
	}
}
'@
	}
	[GpuCrash]::Crash($ProcessId)
}

# How painted Momo's window is: PrintWindow with PW_RENDERFULLCONTENT (2) reads the composed window, WebView2's
# content included, even when another window covers it. A grid of 48 x 32 samples gives the distinct colors and the
# share of near-black ones; the picture is saved as a capture. The app's painted UI shows dozens of colors (text,
# borders, icons); a window WebView2 stopped drawing is one flat color (black or the background).
function Measure-WindowPaint([int] $ProcessId, [string] $Name) {
	if (-not ('WindowPaint' -as [type])) {
		Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
public static class WindowPaint {
	[StructLayout(LayoutKind.Sequential)] public struct Rect { public int Left, Top, Right, Bottom; }
	public delegate bool EnumProc(IntPtr window, IntPtr data);
	[DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr window, out Rect rect);
	[DllImport("user32.dll")] public static extern bool PrintWindow(IntPtr window, IntPtr dc, uint flags);
	[DllImport("user32.dll")] static extern bool EnumWindows(EnumProc callback, IntPtr data);
	[DllImport("user32.dll")] static extern bool IsWindowVisible(IntPtr window);
	[DllImport("user32.dll")] static extern uint GetWindowThreadProcessId(IntPtr window, out uint pid);
	[DllImport("user32.dll")] public static extern bool SetWindowPos(IntPtr window, IntPtr after, int x, int y, int width, int height, uint flags);
	// Grows (or shrinks) the window by dx, dy without moving or activating it: an area no earlier frame covered.
	public static void Grow(IntPtr window, int dx, int dy) {
		Rect rect;
		if (GetWindowRect(window, out rect))
			SetWindowPos(window, IntPtr.Zero, 0, 0, rect.Right - rect.Left + dx, rect.Bottom - rect.Top + dy, 0x0002 | 0x0004 | 0x0010);
	}
	// The process's largest visible top-level window: the Tauri host also owns small helper windows.
	public static IntPtr Largest(uint pid) {
		IntPtr best = IntPtr.Zero;
		long bestArea = 0;
		EnumWindows((window, data) => {
			uint owner;
			GetWindowThreadProcessId(window, out owner);
			Rect rect;
			if (owner == pid && IsWindowVisible(window) && GetWindowRect(window, out rect)) {
				long area = (long)(rect.Right - rect.Left) * (rect.Bottom - rect.Top);
				if (area > bestArea) { bestArea = area; best = window; }
			}
			return true;
		}, IntPtr.Zero);
		return best;
	}
}
'@
	}
	Add-Type -AssemblyName System.Drawing
	$window = [WindowPaint]::Largest([uint32] $ProcessId)
	if ($window -eq [IntPtr]::Zero) { return @{ Painted = $false; Text = 'no visible window' } }
	$rect = New-Object WindowPaint+Rect
	[void][WindowPaint]::GetWindowRect($window, [ref] $rect)
	$width = $rect.Right - $rect.Left
	$height = $rect.Bottom - $rect.Top
	if ($width -lt 48 -or $height -lt 32) { return @{ Painted = $false; Text = "window $width x $height" } }
	$bitmap = New-Object System.Drawing.Bitmap $width, $height
	$graphics = [System.Drawing.Graphics]::FromImage($bitmap)
	$dc = $graphics.GetHdc()
	$printed = [WindowPaint]::PrintWindow($window, $dc, 2)
	$graphics.ReleaseHdc($dc)
	$colors = @{}
	$black = 0
	$samples = 0
	for ($y = 0; $y -lt 32; $y++) {
		for ($x = 0; $x -lt 48; $x++) {
			$pixel = $bitmap.GetPixel([math]::Floor(($x + 0.5) * $width / 48), [math]::Floor(($y + 0.5) * $height / 32))
			$colors[$pixel.ToArgb()] = $true
			if ($pixel.R + $pixel.G + $pixel.B -lt 30) { $black++ }
			$samples++
		}
	}
	if ($Captures) {
		New-Item -ItemType Directory -Force -Path $Captures | Out-Null
		$bitmap.Save((Join-Path $Captures "$Name.png"), [System.Drawing.Imaging.ImageFormat]::Png)
	}
	$graphics.Dispose()
	$bitmap.Dispose()
	$share = [math]::Round(100 * $black / $samples)
	@{
		Painted = $printed -and $colors.Count -ge 8
		Colors = $colors.Count
		Text = "$width x $height, PrintWindow $printed, $($colors.Count) colors, $share% near-black"
	}
}

# A WebView2 process of this app ending, on the Tauri host (open-work G12; installer-check run 44616509774 before the
# host reported it). The GPU process: WebView2 starts a new one and repaints, so one crash never relaunches the app
# (a second within 10 minutes is a GPU that keeps dying and relaunches once into software, the launch guard,
# tested in the native shell), and main's log names the crash the host reported. The renderer: WebView2
# shows its own error page until main reloads the app, which it does on the `render-process-gone` the host reports.
# Each failure says which went wrong: no process of this app found, the crash request failed, the app did not
# survive, the window was not repainted, or the host reported nothing.
function Assert-SurvivesWebViewCrashes {
	$main = Get-MainPids
	if ($main.Count -ne 1) { Fail "expected one Momo main process, found $($main.Count)" }
	$main = [int] $main[0]
	$crashed = @()
	$log = Join-Path $env:APPDATA 'momo\logs\gui-runtime.jsonl'
	$logLines = { if (Test-Path -LiteralPath $log) { @(Get-Content -LiteralPath $log) } else { @() } }
	$paint = {
		param($label)
		$seen = Measure-WindowPaint $main "paint-$label"
		Write-Host "     paint $label`: $($seen.Painted) ($($seen.Text))"
		$seen
	}
	# A repaint, not a kept frame: the grown area exists only if WebView2 draws again.
	$grown = {
		param($label)
		[WindowPaint]::Grow([WindowPaint]::Largest([uint32] $main), 200, 100)
		Start-Sleep -Seconds 2
		$seen = & $paint $label
		[WindowPaint]::Grow([WindowPaint]::Largest([uint32] $main), -200, -100)
		$seen
	}
	try {
		[void](& $paint 'before')
		if (-not (& $grown 'before-grown').Painted) { Fail 'the window was not painted when grown before any crash: the paint check proves nothing' }
		for ($i = 0; $i -lt 1; $i++) {
			$gpu = @()
			$deadline = (Get-Date).AddSeconds(30)
			while ((Get-Date) -lt $deadline) {
				$gpu = @(Get-WebViewGpuPids $main | Where-Object { $crashed -notcontains $_ })
				if ($gpu.Count -gt 0) { break }
				Start-Sleep -Milliseconds 500
			}
			if ($gpu.Count -eq 0) {
				$previous = if ($crashed.Count -gt 0) { " after crashing $($crashed -join ', ') (WebView2 did not start a new one)" } else { '' }
				Fail "no WebView2 GPU process of Momo $main within 30 s$previous"
			}
			try { Stop-ProcessAsCrash $gpu[0] } catch { Fail "the crash request for GPU pid $($gpu[0]) failed: $($_.Exception.Message)" }
			Write-Host "     crashed WebView2 GPU pid $($gpu[0]) of Momo $main"
			$crashed += $gpu[0]
			Start-Sleep -Seconds 6
			if (-not (& $grown "crash$($i + 1)-grown").Painted) { Fail "the window was not repainted after GPU crash $($i + 1)" }
		}
		$deadline = (Get-Date).AddSeconds(30)
		while ((Get-Date) -lt $deadline) {
			$now = Get-MainPids
			if ($now.Count -ne 1 -or $now[0] -ne $main) {
				Save-Screen 'gpu-crash'
				Fail "the app did not survive the GPU crashes: main was $main, now $($now -join ', ')"
			}
			Start-Sleep -Seconds 2
		}
		$lines = & $logLines
		if (@($lines | Where-Object { $_ -match '"source":"launch-guard"' }).Count -ne 0) { Fail 'the app went into safe mode' }
		$reported = @($lines | Where-Object { $_ -match '"source":"child-process"' -and $_ -match '"type":"GPU"' })
		foreach ($line in @($lines | Where-Object { $_ -match '"source":"(child-process|gpu-fallback)"' })) { Write-Host "     log: $line" }
		if ($reported.Count -lt $crashed.Count) { Fail "main heard of $($reported.Count) of $($crashed.Count) GPU crashes: the host did not report WebView2's ProcessFailed" }
	} catch {
		Show-GpuEvidence
		throw
	}
	$now = @(Get-WebViewGpuPids $main)
	Ok "Momo $main stayed up and repainted through $($crashed.Count) WebView2 GPU crashes ($($crashed -join ', ')), each reported to main; GPU now: $(if ($now.Count) { $now -join ', ' } else { 'none running' })"

	$all = @(Get-CimInstance Win32_Process -Filter "Name = 'msedgewebview2.exe'" -ErrorAction SilentlyContinue)
	$browsers = @($all | Where-Object { $_.ParentProcessId -eq $main -and $_.CommandLine -notmatch '--type=' } | ForEach-Object { $_.ProcessId })
	$renderers = @($all | Where-Object { $browsers -contains $_.ParentProcessId -and $_.CommandLine -match '--type=renderer' -and $_.CommandLine -notmatch '--extension-process' } |
			ForEach-Object { $_.ProcessId })
	if ($renderers.Count -eq 0) { Fail "no WebView2 renderer of Momo $main" }
	foreach ($renderer in $renderers) {
		try { Stop-ProcessAsCrash $renderer } catch { Fail "the crash request for renderer pid $renderer failed: $($_.Exception.Message)" }
		Write-Host "     crashed WebView2 renderer pid $renderer of Momo $main"
	}
	# The app's own UI shows dozens of colors (41 to 48 on this window); WebView2's error page about 10.
	$recovered = $null
	$deadline = (Get-Date).AddSeconds(30)
	while ((Get-Date) -lt $deadline -and -not $recovered) {
		Start-Sleep -Seconds 2
		if (@(Get-MainPids) -notcontains $main) { Fail "the app exited after its renderer crashed (main was $main)" }
		$seen = & $paint 'renderer'
		if ($seen.Colors -ge 30) { $recovered = $seen }
	}
	$reloads = @(& $logLines | Where-Object { $_ -match '"source":"renderer-process"' })
	foreach ($line in $reloads) { Write-Host "     log: $line" }
	if ($reloads.Count -eq 0) { Fail 'main never heard the renderer crash: the host did not report render-process-gone' }
	if (-not $recovered) { Save-Screen 'renderer-crash'; Fail 'the window still shows no app 30 s after its renderer crashed' }
	Ok "a renderer crash was reported to main and the app reloaded ($($recovered.Text))"
	Stop-App
	foreach ($file in 'gpu-fallback.json', 'launch-history.json') {
		Remove-Item -LiteralPath (Join-Path $env:APPDATA "momo\$file") -Force -ErrorAction SilentlyContinue
	}
}

# Headless (no tray, no automatic machine setup). A release build of the Tauri shell opens no DevTools port (only the
# test-automation build does), so the launch is proven from what the app itself writes, in the order it happens:
# the process, <userData>\app-started.json with this version (main writes it at the first window's first
# did-finish-load, which can be the shell's /__profile/migrate page), then gui-runtime.jsonl's startup-timing
# `renderer-mounted` line of the same main pid (the app's React shell mounted, so past the migrate page). A failure
# names the last stage reached.
function Assert-Launches([string] $Version) {
	$mark = Join-Path $env:APPDATA 'momo\app-started.json'
	$log = Join-Path $env:APPDATA 'momo\logs\gui-runtime.jsonl'
	Remove-Item -LiteralPath $mark -Force -ErrorAction SilentlyContinue
	$launchedAt = Get-Date
	$env:MOMO_HEADLESS = '1'
	Start-Process -FilePath $exe | Out-Null
	Remove-Item Env:MOMO_HEADLESS
	$script:started = $null
	$script:stage = 'started Momo.exe'
	try {
		Wait-Until {
			if (@(Get-Process Momo -ErrorAction SilentlyContinue | Where-Object { $_.Path -eq $exe }).Count -gt 0) {
				$script:stage = 'Momo.exe running'
			}
			try {
				$item = Get-Item -LiteralPath $mark -ErrorAction Stop
				$read = Get-Content -LiteralPath $mark -Raw -ErrorAction Stop | ConvertFrom-Json
				if ($item.LastWriteTime -ge $launchedAt -and $read.version -eq $Version) {
					$script:started = $read
					$script:stage = "app-started.json written (version $Version, pid $($read.pid))"
				}
			} catch {}
			$null -ne $script:started -and (Test-Path -LiteralPath $log) -and
				@(Get-Content -LiteralPath $log -ErrorAction SilentlyContinue |
					Where-Object { $_ -match '"source":"startup-timing"' -and $_ -match '"message":"renderer-mounted"' -and $_ -match "`"pid`":$($script:started.pid)\b" }).Count -gt 0
		} 120 'the installed app to mount its renderer'
	} catch {
		Write-Host "last stage reached: $($script:stage)"
		throw
	}
	Ok "the installed app mounted its renderer: version $($script:started.version), pid $($script:started.pid)"
	Stop-App
}

$aiMemoryRun = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Run'

# Exercise the installed supervisor independently of the logon entry. A
# detached launcher reports success even when its child exits immediately.
function Assert-MemoryHost($Binary) {
	$data = (New-Item -ItemType Directory -Path (Join-Path ([IO.Path]::GetTempPath()) ([Guid]::NewGuid().ToString()))).FullName
	$record = Join-Path $data 'service-host.json'
	$arguments = @('--data-dir', $data, '--config', (Join-Path $data 'config.toml'))
	$listener = [Net.Sockets.TcpListener]::new([Net.IPAddress]::Loopback, 0)
	$listener.Start()
	try { $bind = "127.0.0.1:$($listener.LocalEndpoint.Port)" } finally { $listener.Stop() }
	$start = [Diagnostics.ProcessStartInfo]::new($Binary)
	$start.Environment['AI_MEMORY_BIND'] = $bind
	$start.Environment['AI_MEMORY_SERVER_URL'] = "http://$bind"
	$start.UseShellExecute = $false
	$start.RedirectStandardError = $true
	foreach ($arg in ($arguments + @('service-host', '--supervise'))) { $start.ArgumentList.Add($arg) }
	$service = $null
	try {
		& $Binary @arguments init *> $null
		if ($LASTEXITCODE -ne 0) { Fail 'isolated memory init failed' }
		$service = [Diagnostics.Process]::Start($start)
		$stderr = $service.StandardError.ReadToEndAsync()
		Wait-Until {
			if ($service.HasExited) {
				# Never print config, raw output or the bearer token minted by init.
				$reason = [regex]::Matches($stderr.Result, 'memory service process query failed|cannot verify memory service process|missing supervisor|memory service record changed|os error [0-9]+|panicked at [^ ]+|unexpected argument|unrecognized subcommand|the server failed [0-9]+ times')
				Fail "supervisor exited $($service.ExitCode), lock=$(Test-Path -LiteralPath (Join-Path $data 'service-host.lock')), record=$(Test-Path -LiteralPath $record), reasons=$($reason.Value -join ',')"
			}
			if (-not (Test-Path -LiteralPath $record)) { return $false }
			$state = Get-Content -Raw -LiteralPath $record | ConvertFrom-Json
			if ($state.supervisor_pid -ne $service.Id -or -not $state.supervisor_started -or -not $state.server_started) { return $false }
			try { (Invoke-WebRequest -Uri "http://$bind/healthz" -UseBasicParsing -TimeoutSec 2).StatusCode -eq 200 } catch { $false }
		} 60 'the isolated memory service and its two recorded start times'
		Ok 'the bundled supervisor recorded both process identities and started the server'
	} finally {
		if ($service -and -not $service.HasExited) {
			& $Binary @arguments service-host --stop
			if ($LASTEXITCODE -ne 0 -or -not $service.WaitForExit(20000)) {
				if (-not $service.HasExited) { $service.Kill($true) }
				Fail 'the isolated memory supervisor did not stop cooperatively'
			}
		}
		if ($service) { $service.Dispose() }
		Remove-Item -LiteralPath $data -Recurse -Force
	}
}

# The packaged app's own memory: the bundled ai-memory.exe is copied into the tools dir (never run from the install
# folder, which an update or the uninstaller replaces while the server runs), ai-memory's own `setup` writes its logon
# entry for THAT copy and starts the server, Momo's extension root is generated, and omp's own agent dir and the
# shared skills folder get nothing. Not headless: that is what turns the app's automatic memory on.
function Assert-AiMemoryService {
	if ((Get-ItemProperty -Path $aiMemoryRun -Name 'ai-memory' -ErrorAction SilentlyContinue).'ai-memory') {
		Fail 'a memory service is already registered on this runner'
	}
	$temp = if ($env:RUNNER_TEMP) { $env:RUNNER_TEMP } else { [IO.Path]::GetTempPath() }
	$data = Join-Path $temp ("momo-ai-memory-" + [guid]::NewGuid())
	$tools = Join-Path $env:LOCALAPPDATA 'momo\tools\ai-memory'
	$root = Join-Path $env:APPDATA 'momo\ai-memory\omp-ext'
	$pinned = (Get-Content -Raw -LiteralPath (Join-Path $PSScriptRoot '..\native\memory\momo.json') | ConvertFrom-Json).version
	$binary = Join-Path $installDir 'resources\ai-memory-bin\ai-memory.exe'
	$expected = (Get-FileHash -LiteralPath $binary -Algorithm SHA256).Hash.ToLowerInvariant()
	$staged = Join-Path $tools "$pinned-$($expected.Substring(0, 8))\ai-memory.exe"
	$script:memoryTest = @{
		Data = $data
		Binary = $staged
		Digest = $expected
		Entry = '"{0}" --data-dir "{1}" --config "{1}\config.toml" service-host' -f $staged,$data
	}
	$before = $env:AI_MEMORY_DATA_DIR
	try {
		$env:AI_MEMORY_DATA_DIR = $data
		Start-Process -FilePath $exe | Out-Null
	} finally {
		$env:AI_MEMORY_DATA_DIR = $before
	}
	try {
		Wait-Until { Test-Path -LiteralPath $staged } 240 "the bundled ai-memory.exe to be staged as $staged"
	} catch {
		$roaming = Join-Path $env:APPDATA 'momo\tools\ai-memory'
		Write-Host "Memory staging roots present: local=$(Test-Path -LiteralPath $tools), roaming=$(Test-Path -LiteralPath $roaming)"
		throw
	}
	if ((Get-FileHash -LiteralPath $staged -Algorithm SHA256).Hash -ne $expected) {
		Fail 'the staged memory executable differs from the installed binary'
	}
	Ok "staged: $staged"
	Wait-Until { (Get-ItemProperty -Path $aiMemoryRun -Name 'ai-memory' -ErrorAction SilentlyContinue).'ai-memory' -eq $script:memoryTest.Entry } 240 "the ai-memory logon entry to run the staged copy"
	Ok "the logon entry runs the staged binary on this test profile"
	Wait-Until { try { (Invoke-WebRequest -Uri 'http://127.0.0.1:49374/healthz' -UseBasicParsing -TimeoutSec 2).StatusCode -eq 200 } catch { $false } } 240 'the ai-memory server to answer'
	Ok 'the ai-memory server answers /healthz'
	Wait-Until { (Test-Path -LiteralPath (Join-Path $root 'index.ts')) -and (Test-Path -LiteralPath (Join-Path $root '.mcp.json')) -and (Test-Path -LiteralPath (Join-Path $root 'skills')) } 240 "Momo's extension root"
	Ok "extension root generated: $root"
	$omp = Join-Path $HOME '.omp\agent'
	if (Test-Path -LiteralPath (Join-Path $omp 'extensions\ai-memory-omp.ts')) { Fail "ai-memory's extension was written to $omp" }
	if ((Test-Path -LiteralPath (Join-Path $omp 'mcp.json')) -and ((Get-Content -Raw -LiteralPath (Join-Path $omp 'mcp.json')) -match 'ai-memory')) { Fail "ai-memory's MCP entry was written to $omp" }
	if (@(Get-ChildItem -LiteralPath (Join-Path $HOME '.agents\skills') -Filter 'ai-memory-*' -ErrorAction SilentlyContinue).Count -ne 0) { Fail 'the shared ~\.agents\skills holds ai-memory skills Momo should have taken back' }
	Ok 'nothing was written to ~\.omp or the shared skills folder'
	$hostState = Get-Content -Raw -LiteralPath (Join-Path $data 'service-host.json') | ConvertFrom-Json
	foreach ($phase in 'running', 'stopped') {
		if ($phase -eq 'stopped') { Stop-App }
		foreach ($role in 'supervisor_pid', 'server_pid') {
			$processId = $hostState.$role
			if (-not $processId) { Fail "memory host did not record $role" }
			$owned = Get-Process -Id $processId -ErrorAction SilentlyContinue
			if (-not $owned) { Fail "memory $role exited while Momo was $phase" }
			if ($owned.Path -ne $staged) { Fail "memory $role image differs while Momo is $phase" }
		}
		if ((Invoke-WebRequest -Uri 'http://127.0.0.1:49374/healthz' -UseBasicParsing -TimeoutSec 2).StatusCode -ne 200) {
			Fail "memory health failed while Momo is $phase"
		}
	}
	Ok 'the server keeps running without Momo (its own logon service)'
}

# Only the service and logon value created for this run may be removed.
function Remove-AiMemoryService {
	$test = $script:memoryTest
	if (-not $test) { return }
	Stop-App
	if (Test-Path -LiteralPath (Join-Path $test.Data 'service-host.json')) {
		if ((Get-FileHash -LiteralPath $test.Binary -Algorithm SHA256).Hash -ne $test.Digest) { Fail 'staged binary changed' }
		& $test.Binary --data-dir $test.Data service-host --stop
		if ($LASTEXITCODE -ne 0) { Fail 'could not stop the test memory service' }
	}
	if ((Get-ItemProperty -Path $aiMemoryRun -Name 'ai-memory' -ErrorAction SilentlyContinue).'ai-memory' -eq $test.Entry) {
		Remove-ItemProperty -Path $aiMemoryRun -Name 'ai-memory'
	}
	if (Test-Path -LiteralPath $test.Data) { Remove-Item -LiteralPath $test.Data -Recurse -Force }
}

function Uninstall-PerUser($Entry) {
	$parts = $Entry.QuietUninstallString -split '"', 3
	Start-Process -FilePath $parts[1] -ArgumentList $parts[2].Trim() | Out-Null
	# The uninstaller restarts itself from a temp copy, so wait for its effects, not its process.
	Wait-Until {
		-not (Test-Path -LiteralPath $exe) -and (Get-UninstallEntries HKCU).Count -eq 0 -and
		-not (Test-Path -LiteralPath $startMenuLink) -and -not (Test-Path -LiteralPath $desktopLink)
	} 120 'the uninstaller to remove the app, its entry and its shortcuts'
	Ok 'uninstalled: app, uninstall entry and shortcuts are gone'
}

function Invoke-SilentSetup([string] $File, [string[]] $Arguments) {
	$process = Start-Process -FilePath $File -ArgumentList $Arguments -Wait -PassThru
	if ($process.ExitCode -ne 0) { Fail "$File $Arguments exited with $($process.ExitCode)" }
	Ok "$([IO.Path]::GetFileName($File)) $Arguments exited 0"
}

# Exercise the packaged setup's real rollback path. The marker path is a
# directory in a temporary profile so no shell can prove a successful start.
function Assert-StartRollback($Before) {
	$profileDir = [IO.Directory]::CreateTempSubdirectory('momo-rollback-').FullName
	$oldProfile = $env:MOMO_TEST_USER_DATA_DIR
	$canary = Join-Path $installDir 'rollback-canary.txt'
	$token = [guid]::NewGuid().ToString()
	$hash = (Get-FileHash -LiteralPath $exe).Hash
	try {
		Set-Content -LiteralPath $canary -NoNewline -Value $token
		$backup = "$installDir.move-backup"
		New-Item -ItemType Directory -Path $backup | Out-Null
		$partial = Join-Path $backup 'partial.txt'
		try {
			Set-Content -LiteralPath $partial -NoNewline -Value $token
			$attempt = Start-Process -FilePath $Setup -ArgumentList @('/S', '--updated') -PassThru
			if (!$attempt.WaitForExit(120000)) {
				$attempt.Kill($true)
				Fail 'partial backup check did not finish'
			}
			if ($attempt.ExitCode -ne 2 -or (Get-Content -Raw -LiteralPath $canary) -ne $token -or
				(Get-FileHash -LiteralPath $exe).Hash -ne $hash -or (Get-Content -Raw -LiteralPath $partial) -ne $token) {
				Fail 'an incomplete earlier backup was allowed to replace the working app'
			}
			Ok 'a partial backup left the installed app intact'
		} finally {
			Remove-Item -LiteralPath $partial -ErrorAction SilentlyContinue
			if (Test-Path -LiteralPath $backup) { [IO.Directory]::Delete($backup, $false) }
		}
		New-Item -ItemType Directory -Path (Join-Path $profileDir 'app-started.json') | Out-Null
		$env:MOMO_TEST_USER_DATA_DIR = $profileDir
		$attempt = Start-Process -FilePath $Setup -ArgumentList @('/S', '--updated', '--force-run') -PassThru
		if (!$attempt.WaitForExit(300000)) {
			$attempt.Kill($true)
			Fail 'the failed start did not roll back in five minutes'
		}
		if ($attempt.ExitCode -ne 2) { Fail "rollback setup exit code $($attempt.ExitCode)" }
		if (-not (Select-String -LiteralPath (Join-Path $env:TEMP 'momo-setup.log') -SimpleMatch 'start-failed: putting the old app back' -Quiet)) {
			Fail 'the setup did not report a failed-start rollback'
		}
		Wait-Until { @(Get-Process Momo -ErrorAction SilentlyContinue | Where-Object { $_.Path -eq $exe }).Count -gt 0 } 60 'the restored app to start'
		$after = Assert-PerUserInstall
		if ((Get-Content -Raw -LiteralPath $canary) -ne $token -or (Get-FileHash -LiteralPath $exe).Hash -ne $hash -or
			$after.QuietUninstallString -ne $Before.QuietUninstallString -or $after.DisplayVersion -ne $Before.DisplayVersion) {
			Fail 'the original install folder or its uninstall entry was not restored'
		}
		Ok 'a missing startup marker restored the old app, its files and uninstall entry'
	} finally {
		$env:MOMO_TEST_USER_DATA_DIR = $oldProfile
		Stop-App
		Remove-Item -LiteralPath $canary -ErrorAction SilentlyContinue
		Remove-Item -LiteralPath $profileDir -Recurse -Force -ErrorAction SilentlyContinue
	}
}

if ((Get-UninstallEntries HKCU).Count + (Get-UninstallEntries HKLM).Count -ne 0) { Fail 'Momo is already installed' }

switch ($Mode) {
	'silent' {
		Invoke-SilentSetup $Setup @('/S')
		$entry = Assert-PerUserInstall
		Assert-MemoryHost (Join-Path $installDir 'resources\ai-memory-bin\ai-memory.exe')
		Assert-Launches $entry.DisplayVersion
		try {
			Assert-AiMemoryService
			Assert-StartRollback $entry
			# The staged ai-memory.exe is running from the tools dir, not the install folder: the uninstaller must not care.
			Uninstall-PerUser $entry
		} finally {
			Remove-AiMemoryService
		}
	}
	'ui' {
		Add-Type -TypeDefinition $setupWindowsSource
		$started = Get-Date
		# Exactly what a double-click runs.
		$setupProcess = Start-Process -FilePath $Setup -PassThru
		$shownAt = $null
		$progressAt = $null
		while (-not $setupProcess.HasExited) {
			$elapsed = ((Get-Date) - $started).TotalSeconds
			if ($elapsed -gt 180) {
				Save-Screen 'installer-stuck'
				Stop-Process -Id $setupProcess.Id -Force
				Fail 'the setup did not finish on its own within 3 minutes (a page or question waiting for input?)'
			}
			$visibleWindows = [SetupWindows]::Poll($setupProcess.Id)
			if ($visibleWindows -gt 0 -and $null -eq $shownAt) {
				$shownAt = $elapsed
				Save-Screen 'installer-window'
			}
			if ([SetupWindows]::SawProgress -and $null -eq $progressAt) {
				$progressAt = $elapsed
				Save-Screen 'installer-progress'
			}
			Start-Sleep -Milliseconds 50
		}
		$setupProcess.WaitForExit()
		Write-Host 'windows the setup showed (class, control id, text, state, size):'
		foreach ($line in [SetupWindows]::Seen) { Write-Host "     $line" }
		if ($setupProcess.ExitCode -ne 0) { Fail "the setup exited with $($setupProcess.ExitCode)" }
		Ok "the setup finished on its own in $([int]((Get-Date) - $started).TotalSeconds) s"
		if ($null -eq $shownAt) { Fail 'the setup never showed a window' }
		if (-not [SetupWindows]::SawProgress) { Fail "the setup window (shown at $([int]$shownAt) s) never showed a progress bar" }
		Ok "the setup window showed a progress bar from $([math]::Round($progressAt, 1)) s (highest position read: $([SetupWindows]::MaxProgress))"
		$buttons = @([SetupWindows]::Buttons)
		$asked = @($buttons | Where-Object { $_ -match '^(Next|Install|I Agree|Browse|Back|Yes|No)\b' })
		if ($asked.Count -ne 0) { Fail "the setup showed buttons that ask for input: $($asked -join ', ')" }
		Ok "no Next/Install/Browse button (buttons seen: $(if ($buttons.Count) { $buttons -join ', ' } else { 'none' }))"
		$entry = Assert-PerUserInstall
		Wait-Until {
			@(Get-Process Momo -ErrorAction SilentlyContinue |
					Where-Object { $_.Path -eq $exe -and $_.MainWindowHandle -ne 0 }).Count -gt 0
		} 120 'Momo to start on its own with a window'
		Ok 'Momo started on its own after the install'
		Save-Screen 'app-started'
		Assert-StaysUp 60
		Save-Screen 'app-after-60s'
		Assert-SurvivesWebViewCrashes
		Uninstall-PerUser $entry
	}
	'legacy' {
		if (-not $LegacySetup) { Fail '-LegacySetup is required' }
		$LegacySetup = (Resolve-Path -LiteralPath $LegacySetup).Path
		Invoke-SilentSetup $LegacySetup @('/S', '/allusers')
		$legacy = Get-UninstallEntries HKLM
		if ($legacy.Count -ne 1) { Fail "the assisted installer did not register an all-users install ($($legacy.Count) entries)" }
		$legacyDir = Split-Path -Parent ($legacy[0].UninstallString -split '"', 3)[1]
		$allUsersLinks = @(
			(Join-Path ([Environment]::GetFolderPath('CommonPrograms')) 'Momo.lnk'),
			(Join-Path ([Environment]::GetFolderPath('CommonDesktopDirectory')) 'Momo.lnk')
		)
		Ok "all-users install $($legacy[0].DisplayVersion) in $legacyDir"
		Invoke-SilentSetup $Setup @('/S')
		if ((Get-UninstallEntries HKLM).Count -ne 0) { Fail 'the all-users uninstall entry is still there' }
		if (Test-Path -LiteralPath (Join-Path $legacyDir 'Momo.exe')) { Fail "$legacyDir\Momo.exe is still there" }
		foreach ($link in $allUsersLinks) {
			if (Test-Path -LiteralPath $link) { Fail "$link is still there" }
		}
		Ok 'the all-users copy, its entry and its shortcuts are gone'
		$entry = Assert-PerUserInstall
		Uninstall-PerUser $entry
	}
}
Write-Host "PASS ($Mode)"
