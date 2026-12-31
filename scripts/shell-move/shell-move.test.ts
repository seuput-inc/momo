/**
 * The pure parts of the dry run of the update move (run-move.ts needs a Windows desktop, the released setup and a built
 * shell; its real run is the evidence in the batch's report). What is pinned here is what keeps the run off the
 * person's install and what the setups it builds have to carry.
 */
import { spawn, spawnSync } from "node:child_process";
import { once } from "node:events";
import * as fs from "node:fs";
import { mkdtemp, rm, writeFile } from "node:fs/promises";
import { get } from "node:https";
import { tmpdir } from "node:os";
import * as path from "node:path";
import { createInterface } from "node:readline";
import { describe, expect, it, vi } from "vitest";
import { findEmbedded7z } from "./build-setups";
import { DEFAULT_RELEASED_TAG, TEST_GUID, TEST_SHORTCUT } from "./constants";
import { diffOwner, type OwnerSnapshot, REAL_GUID } from "./guard";

const ROOT = path.join(__dirname, "..", "..");
const read = (name: string) => fs.readFileSync(path.join(ROOT, name), "utf8");

const owner = (): OwnerSnapshot => ({
	installFolder: { "Momo.exe": "100:1" },
	uninstallKey: "DisplayVersion REG_SZ 0.127.0",
	installKey: "InstallLocation REG_SZ C:\\x",
	classesOmp: "omp",
	appDataTop: ["logs", "prefs.json"],
	shortcuts: { "desktop/Momo.lnk": "5" },
	processes: { "10": "C:\\x\\Momo.exe" },
});

describe("the test identity", () => {
	it("is shaped like electron-builder's GUIDs (UUID v5) and is never the real one, the real folder or the real shortcut", () => {
		expect(TEST_GUID).toMatch(/^[0-9a-f]{8}-[0-9a-f]{4}-5[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/);
		expect(TEST_GUID).not.toBe(REAL_GUID);
		expect(REAL_GUID).toBe("e6f1f351-4346-5a64-a104-9a02672ef1bc");
		expect(TEST_SHORTCUT).not.toBe("Momo");
	});
});

describe("the released Electron selection", () => {
	it("keeps historical contracts and the pinned Electron release, rejecting an unrecognised source", async () => {
		// Import after changing the environment: this exercises the module-load selection, which a static import caches.
		try {
			for (const tag of [DEFAULT_RELEASED_TAG]) {
				vi.stubEnv("OMP_MOVE_RELEASED_TAG", tag);
				vi.resetModules();
				const released = await import("./constants");
				expect(released.RELEASED_TAG).toBe(tag);
				expect(released.RELEASED_VERSION).toBe(tag.slice(1));
				expect(released.TEST_GUID).toBe(TEST_GUID);
			}
			vi.stubEnv("OMP_MOVE_RELEASED_TAG", "../unreleased");
			vi.resetModules();
			await expect(import("./constants")).rejects.toThrow("Unsupported released baseline tag");
		} finally {
			vi.unstubAllEnvs();
			vi.resetModules();
		}
	});
});

describe("the person's-install guard", () => {
	it("is silent when nothing changed, and its install listing is not fooled by his app writing its own data", () => {
		expect(diffOwner(owner(), owner())).toEqual([]);
		const busy = owner();
		busy.appDataTop = ["logs", "prefs.json"];
		expect(diffOwner(owner(), busy)).toEqual([]);
	});

	it("names a changed file, a registry entry, a new name in %APPDATA%\\momo, a shortcut and a process that ended", () => {
		const changed = owner();
		changed.installFolder = { "Momo.exe": "100:2", "new.dll": "1:1" };
		changed.uninstallKey = "DisplayVersion REG_SZ 0.200.0";
		changed.appDataTop = ["logs", "prefs.json", "shell-webview"];
		changed.shortcuts = { "desktop/Momo.lnk": "6" };
		changed.processes = {};
		const problems = diffOwner(owner(), changed).join("\n");
		expect(problems).toContain("Momo.exe was 100:1, is 100:2");
		expect(problems).toContain("new.dll was absent");
		expect(problems).toContain("uninstallKey changed");
		expect(problems).toContain("added [shell-webview]");
		expect(problems).toContain("shortcut desktop/Momo.lnk changed");
		expect(problems).toContain("his running process 10");
	});
});

describe("the released setup's payload", () => {
	it("is found by the 7z signature and the length its start header states", () => {
		const header = Buffer.alloc(32);
		Buffer.from([0x37, 0x7a, 0xbc, 0xaf, 0x27, 0x1c, 0x00, 0x04]).copy(header);
		header.writeBigUInt64LE(100n, 12);
		header.writeBigUInt64LE(20n, 20);
		const archive = Buffer.concat([header, Buffer.alloc(120)]);
		const setup = Buffer.concat([Buffer.alloc(5000, 0x37), archive, Buffer.alloc(40)]);
		expect(findEmbedded7z(setup)).toEqual({ offset: 5000, length: 152 });
		expect(() => findEmbedded7z(Buffer.alloc(100))).toThrow(/no 7z archive/);
	});
});

describe("resources/installer.nsh and the test seams", () => {
	const shipping = read("resources/installer.nsh");
	const seams = read("scripts/shell-move/move-test.nsh");

	it("keeps the old folder until the new one is complete, and checks the shell, core and page", () => {
		expect(shipping).toContain("!macro customCheckAppRunning");
		// electron-builder includes getProcessInfo.nsh (and declares $pid) only while it has no such macro of ours to use.
		expect(shipping).toMatch(/^!include "getProcessInfo\.nsh"\nVar pid$/m);
		// Confirm shutdown before moving the old folder on both launch paths.
		expect(shipping).toMatch(
			/!insertmacro ompWaitForAppExit\n\s+!insertmacro ompSkipRepeatedFailure\n\s+!insertmacro ompKeepOldFolder/,
		);
		expect(shipping).toContain('!insertmacro ompRename "$INSTDIR" "$ompBackup" "backup"');
		expect(shipping).toContain("!macro customInstall");
		for (const needed of [
			"resources\\momo-bin\\momo-core.exe",
			"resources\\app\\out\\preload\\tauri.js",
			"resources\\app\\out\\renderer\\index.html",
		]) {
			expect(shipping, needed).toContain(`$INSTDIR\\${needed}`);
		}
		expect(seams).toContain('Delete "$INSTDIR\\resources\\momo-bin\\momo-core.exe"');
		expect(shipping).not.toContain("resources\\node\\node.exe");
		expect(shipping).not.toContain("resources\\app\\out\\main");
		// A failed check restores the old folder and its uninstall entry's values and fails the setup.
		expect(shipping).toMatch(
			/!macro ompRestoreOldFolder[\s\S]*!insertmacro ompPutBack[\s\S]*SetErrorLevel 2\n\s+Quit/,
		);
		// `${NAME}` as NSIS writes it, built so it never reads as a template slot.
		expect(shipping).toContain(`WriteRegStr SHELL_CONTEXT "$${"{"}UNINSTALL_REGISTRY_KEY}" DisplayVersion`);
	});

	it("never lets an uninstaller or recursive removal strip a locked install", () => {
		const keep = shipping.split("!macro ompKeepOldFolder")[1].split("!macroend")[0];
		expect(keep).toMatch(/ompCheckBackup "\$ompBackup"\s+!insertmacro ompPutBack/);
		expect(keep).toMatch(
			/ompRename "\$INSTDIR" "\$ompBackup" "backup"\s+\$\{if\} \$\{Errors\}[\s\S]*?SetErrorLevel 2\s+Quit/,
		);
		expect(shipping).not.toContain('RMDir /r "$INSTDIR"');
		expect(shipping).not.toContain('CopyFiles /SILENT "$INSTDIR');
		expect(shipping).not.toContain('CopyFiles /SILENT "$ompBackup');
		expect(shipping).toContain("backup-incomplete: missing core or preload");
	});

	it("retains the rollback copy until restoration succeeds", () => {
		const restore = shipping.split("!macro ompPutBack")[1].split("!macroend")[0];
		expect(restore).toMatch(
			/ompRename "\$INSTDIR" "\$ompCopy"[\s\S]*previous installation retained in backup[\s\S]*Quit/,
		);
		expect(restore).toMatch(
			/ompRename "\$ompBackup" "\$INSTDIR"[\s\S]*ompRename "\$ompCopy" "\$INSTDIR"[\s\S]*earlier backup retained[\s\S]*Quit/,
		);
		expect(shipping).not.toContain('RMDir /r "$ompBackup"');
		expect(shipping).toMatch(/ompRename "\$ompBackup" "\$ompCopy" "retire"[\s\S]*?RMDir \/r "\$ompCopy"/);
	});

	it("shows no dialog to an update: every MessageBox is behind `IfNot Silent` and `AndIfNot isUpdated`", () => {
		// v0.127.0's "Restart & install" starts the setup without /S: a rollback's dialog would reach a person whose update
		// went wrong (the dry run's two windows on the owner's desktop, 13 Nov 2026). An update reports through the
		// next launch's `swap result … rolled back` line and %TEMP%\momo-setup.log.
		const boxes = shipping.match(/MessageBox /g)?.length ?? 0;
		const guarded =
			shipping.match(/\$\{IfNot\} \$\{Silent\}\n\s+\$\{AndIfNot\} \$\{isUpdated\}\n\s+MessageBox /g)?.length ?? 0;
		expect(boxes).toBe(3);
		expect(guarded).toBe(boxes);
		expect(shipping).toContain("%TEMP%\\momo-setup.log");
	});

	it("steps out of the install folder before renaming it and checks readable files before launch", () => {
		expect(shipping).toMatch(/!macro ompPutBack\s+SetOutPath "\$TEMP"/);
		expect(shipping).toMatch(/SetOutPath "\$TEMP"\s+!insertmacro ompRename "\$INSTDIR" "\$ompBackup"/);
		expect(shipping).toContain("FileReadByte $R6 $R7");
		expect(shipping).toMatch(/Function \.onInstFailed[\s\S]*?ompRestoreOldFolder "incomplete"/);
		expect(shipping).toContain("could not clear stale app-started.json");
		expect(shipping).toMatch(/ompRequireFile .*tauri\.js"[\s\S]*?verified installed files[\s\S]*?ompStartAndVerify/);
	});

	it("makes the dry run's setup silent however the updater starts it", () => {
		expect(seams).toMatch(
			/!macro preInit\n\s+ReadEnvStr \$R9 OMP_MOVE_SILENT\n\s+StrCmp \$R9 "1" 0 \+2\n\s+SetSilent silent/,
		);
	});

	it("counts start failures in userData and skips an automatic update of a version that already failed", () => {
		// The record's shape is release 1's (`{"version","count","at"}`, one line, `at` in epoch milliseconds).
		expect(shipping).toContain('StrCpy $ompFailed "$ompUserData\\update-start-failed.json"');
		expect(shipping).toMatch(/\$\{StdUtils\.Time\} \$R6[\s\S]*\$\\"at\$\\":\$R6000\}/);
		// The skip comes before the old folder is touched, only for an automatic update, and exits 2 with the old app started.
		expect(shipping).toMatch(
			/!insertmacro ompWaitForAppExit\n\s+!insertmacro ompSkipRepeatedFailure\n\s+!insertmacro ompKeepOldFolder/,
		);
		expect(shipping).toMatch(
			/!macro ompSkipRepeatedFailure[\s\S]*\$\{if\} \$\{isUpdated\}[\s\S]*start-failed-before: skipped[\s\S]*SetErrorLevel 2\n\s+Quit/,
		);
		// A proof of start removes the record; a failure writes it before the old app is restored.
		expect(shipping).toMatch(/!insertmacro ompRetireBackup\n\s+Delete "\$ompFailed"/);
		expect(shipping).toMatch(/!insertmacro ompRecordFailure\n\s+!insertmacro ompLog "start-failed:/);
	});

	it("never defines OMP_MOVE_TEST itself, and only the dry run's include does", () => {
		expect(shipping).not.toMatch(/^!define OMP_MOVE_TEST/m);
		expect(seams).toMatch(/^!define OMP_MOVE_TEST/m);
		// Every seam the shipping file calls is defined by the include, and nothing else is.
		for (const macro of ["ompMoveTestBeforeCheck", "ompMoveTestAfterInstall"]) {
			expect(shipping, macro).toContain(`!insertmacro ${macro}`);
			expect(seams, macro).toContain(`!macro ${macro}`);
		}
		// The old app comes back through the launcher in the dry run (Explorer has no test environment), through its exe in a release.
		expect(shipping).toMatch(
			/!ifdef OMP_MOVE_TEST\n\s+\$\{StdUtils\.ExecShellAsUser\} \$0 "\$launchLink" "open" ""\n\s+!else\n\s+\$\{StdUtils\.ExecShellAsUser\} \$0 "\$INSTDIR\\\$\{APP_EXECUTABLE_FILENAME\}" "open" ""/,
		);
	});

	it("keeps the old folder until the new shell proved it started (app-started.json of this version), else puts it back", () => {
		// The mark is written by the main once the first window's page loaded; it carries the setup's own version.
		expect(shipping).toContain('StrCpy $ompMarker "$ompUserData\\app-started.json"');
		expect(shipping).toContain("ReadEnvStr $ompUserData MOMO_TEST_USER_DATA_DIR");
		expect(shipping).toContain('StrCpy $ompUserData "$APPDATA\\momo"');
		expect(shipping).toMatch(/Delete "\$ompMarker"\n[\s\S]*ExecShellAsUser\} \$0 "\$launchLink" "open" "\$ompArgs"/);
		expect(shipping).toContain(`\${For} $ompWaited 1 120`);
		expect(shipping).toContain(`$\\"version$\\":$\\"\${VERSION}$\\"`);
		// The proof removes the backup; the lack of it kills the new app's processes, restores and exits 2, no dialog.
		expect(shipping).toMatch(
			/\$\{if\} \$ompSeen == "1"\n\s+!insertmacro ompRetireBackup\n\s+Delete "\$ompFailed"\n\s+\$\{else\}\n\s+!insertmacro ompRecordFailure\n\s+!insertmacro ompLog "start-failed:[^\n]*\n\s+!insertmacro KILL_PROCESS "\$\{APP_EXECUTABLE_FILENAME\}" 1\n\s+Sleep 3000\n\s+!insertmacro ompRestoreOldFolder "start-failed"/,
		);
		// Neither check removes the backup before the proof, and `start-failed` shows no dialog.
		expect(shipping).toMatch(/!if "\$\{REASON\}" == "incomplete"\n\s+\$\{IfNot\} \$\{Silent\}/);
	});

	it("ends once the app it started proved its start, so the template never starts a second Momo.exe --updated", () => {
		// electron-builder's one-click installSection.nsh starts the app again after customInstall (`doStartApp`); that
		// second launch only handed `--updated` to the first and never wrote `shell.ended` (every update on Windows).
		expect(shipping).toMatch(
			/!insertmacro ompRestoreOldFolder "start-failed"\n\s+\$\{endIf\}\n\s+!insertmacro ompSkipTemplateStart\n\s+\$\{elseIf\} \$ompBackupMode != ""/,
		);
		expect(shipping).toMatch(
			/!macro ompSkipTemplateStart\n\s+!ifndef BUILD_UNINSTALLER\n\s+!ifdef ONE_CLICK\n\s+!insertmacro ompLog "started:[^\n]*\n\s+SetErrorLevel 0\n\s+Quit\n/,
		);
		// Only the setup's own proven start ends it early: one that starts nothing still runs the template's start.
		expect(shipping.match(/!insertmacro ompSkipTemplateStart/g)?.length).toBe(1);
	});

	it("clears inherited PSModulePath, waits for Momo to exit before killing, retries the backup rename, and allows explicit --retry-failed", () => {
		// Clearing PSModulePath before IS_POWERSHELL_AVAILABLE keeps Windows PowerShell 5.1 able to load CimCmdlets
		// even when launched by an older Momo build or from PowerShell 7.
		expect(shipping).toMatch(
			/!insertmacro ompCleanPowerShellEnv\n\s+!insertmacro IS_POWERSHELL_AVAILABLE[\s\S]*?\$\{ifNot\} \$\{isUpdated\}\s+!insertmacro _CHECK_APP_RUNNING\s+\$\{endIf\}\s+!insertmacro ompWaitForAppExit/,
		);
		expect(shipping).toContain('SetEnvironmentVariable(t "PSModulePath", p 0)');
		// During an update, give Momo's 30 s quit chain + core/node stop time to exit cleanly before _CHECK_APP_RUNNING.
		expect(shipping).toMatch(/!macro ompWaitForAppExit[\s\S]*AddSeconds\(35\)[\s\S]*Stop-Process/);
		expect(shipping).toContain("Get-CimInstance Win32_Process -EA Stop");
		expect(shipping).toMatch(/cannot confirm process exit .*?\s+SetErrorLevel 2\s+Quit/);
		expect(shipping).toMatch(/PowerShell unavailable; keeping .*?\s+SetErrorLevel 2\s+Quit/);
		expect(shipping).toMatch(/!macro ompRename SOURCE DEST STEP\s+\$\{For\} \$ompRetry 0 20\s+ClearErrors\s+Rename/);
		// Explicit user click ("Restart & install") passes --retry-failed so ompSkipRepeatedFailure does not skip it.
		expect(shipping).toMatch(/!macro ompSkipRepeatedFailure[\s\S]*--retry-failed/);
		// Throttle FIND_PROCESS during the 120 s startup wait so PowerShell/WMI is not spawned every second.
		expect(shipping).toMatch(/!macro ompStartAndVerify[\s\S]*IntOp \$R5 \$ompWaited % 5/);
	});

	it("starts nothing without the test profile and the isolated home in the setup's environment", () => {
		expect(seams).toMatch(
			/\$\{if\} \$R9 == ""\n\s+\$\{orIf\} \$R7 == ""\n\s+FileWrite \$R8 "@echo off\$\\r\$\\nexit \/b 1/,
		);
		expect(seams).toContain("MOMO_TEST_USER_DATA_DIR");
		// Without it the selected profile is private, and the moved app would not list the seeded conversation.
		expect(seams).toContain("MOMO_TEST_MOMO_HOME=$R7");
		expect(seams).toContain("MOMO_HEADLESS");
	});
});

describe("win-update-real.ps1", () => {
	it("requires the installer baseline launch while packaging and checks its mark again before updating", () => {
		const script = read("scripts/shell-move/win-update-real.ps1");
		const prepare = script.indexOf("if ($Mode -eq 'installer' -and -not $UsePreparedBaseline)");
		const update = script.indexOf("$pending = Join-Path");
		expect(prepare).toBeGreaterThan(script.indexOf("Set-Content -LiteralPath $canary"));
		expect(update).toBeGreaterThan(prepare);
		const launch = script.slice(prepare, update);
		expect(launch).toMatch(/Start-Old @\(\)[\s\S]*Check \(\$mark.version -eq \$OldVersion\)[\s\S]*Stop-Installed/);
		expect(launch).toMatch(/if \(\$PrepareBaseline\) \{\s*if \(\$script:failures.Count\) \{ throw [\s\S]*return/);
		expect(launch).toMatch(
			/if \(\$UsePreparedBaseline\) \{\s*\$mark = Read-Json [^\n]*\n\s*Check \(\$mark.version -eq \$OldVersion\)/,
		);
		expect(script.match(/Set-Content -LiteralPath \$canary/g)).toHaveLength(1);
		expect(script).toContain("if (-not $UsePreparedBaseline -or $Mode -eq 'feed')");
		expect(script).toContain("Check (Test-Path -LiteralPath $canary)");
	});

	it("checks the short-lived duplicate launch and saves both generations in both update gates", () => {
		const common = read("scripts/shell-move/win-update-common.ps1");
		expect(common).toContain("foreach ($suffix in '.1', '')");
		expect(common).toContain("'tauri-shell.jsonl.1', 'tauri-shell.jsonl'");
		expect(common).toContain("$_.argv -contains '--updated'");
		expect(common).toContain("Check ($updated.Count -eq 1)");
		for (const gate of ["win-update-gate.ps1", "win-update-real.ps1"]) {
			expect(read(`scripts/shell-move/${gate}`)).toMatch(/^\s*Save-UpdateLogs$/m);
		}
		expect(read("scripts/shell-move/win-update-real.ps1")).toMatch(/^\s*Test-SingleUpdateStart$/m);
	});

	it("tests both native restarts and preserves the old installation on lock or preload failure", () => {
		const script = read("scripts/shell-move/win-update-real.ps1");
		expect(read(".github/workflows/ci.yml")).toContain("scenario: [click, auto, locked, incomplete]");
		expect(script).toContain("[string] $LiveBaseline");
		expect(script).not.toMatch(/\[switch\] \$runningApp/i);
		expect(script).toMatch(
			/if \(\$LiveBaseline -eq 'auto' .*\{\s*\$updaterArgs = @\('--updated', '\/S', '--force-run'\)/,
		);
		expect(script).toMatch(/elseif \(\$LiveBaseline\) \{\s*\$updaterArgs = @\('--updated', '--force-run'\)/);
		expect(script).toContain("$first.HasExited -or !$oldCore.Count");
		expect(script).toContain("$runningApp.pid -contains $mark.pid");
		expect(script).toContain("Check ($setupExit -eq 2)");
		expect(script).toContain("Check ((Get-FileHash -LiteralPath $item.Path).Hash -eq $item.Hash)");
	});

	it("runs the candidate setup with the arguments electron-updater's doInstall builds for a restart without /S", () => {
		// The contract of an installed Electron build's updater (electron-updater 6.8.12, the version the repository
		// pinned last; read from its out/NsisUpdater.js and out/AppUpdater.js before it left package.json). NsisUpdater.doInstall starts from ["--updated"],
		// pushes "/S" only when isSilent, "--force-run" when isForceRunAfter, then "--package-file=<cached setup>".
		// The restart path (quitAndInstall(): isSilent=false, isForceRunAfter from AppUpdater's
		// autoRunAppAfterInstall = true) therefore runs the setup with exactly these, in this order:
		const electronRestartArgs = ["--updated", "--force-run", "--package-file=$package"];
		const script = read("scripts/shell-move/win-update-real.ps1");
		const quoted = electronRestartArgs.map(arg => (arg.includes("$") ? `"${arg}"` : `'${arg}'`));
		expect(script).toContain(`$updaterArgs = @(${quoted.join(", ")})`);
		expect(script).toContain("momo-updater\\pending");
		expect(script).toMatch(/else \{\s*\$updaterArgs = @\('--updated', '--force-run', "--package-file=\$package"\)/);
		// Tauri's WinHTTP updater ignores Chromium flags; feed mode must bind HTTPS port 443 consistently
		// (no mismatched custom -FeedPort parameter) with system Root trust + hosts override.
		expect(script).not.toContain("$FeedPort");
		expect(script).toContain("'--port', '443'");
		expect(script).toContain("https://api.github.com/repos/seuput-inc/momo/releases/latest");
		expect(script).toContain("certutil -addstore -f Root");
		expect(script).toContain("127.0.0.1 api.github.com");
		expect(script).not.toContain("--host-resolver-rules");
		expect(script).not.toContain("--ignore-certificate-errors");
	});

	it("restores hosts, removes the stand-in Root certificate, and stops spawned processes in a top-level finally block", () => {
		const script = read("scripts/shell-move/win-update-real.ps1");
		// Quote path arguments passed to Start-Process so spaces in script/setup/cert-dir paths are never split.
		expect(script).toMatch(
			/function Quote-WinArg[\s\S]*\$feedArgs = @\(\s*\(Quote-WinArg \$FeedScript\),\s*'--setup', \(Quote-WinArg \$NewSetup\),[\s\S]*'--cert-dir', \(Quote-WinArg \$certDir\),\s*'--port', '443'\s*\)\s*\$feed = Start-Process -FilePath bun -ArgumentList \$feedArgs/,
		);
		// Guard feed readiness, cert file existence, and non-empty thumbprint strictly before importing into Root.
		expect(script).toMatch(
			/function Get-CertThumbprint[\s\S]*X509Certificate2\(\$Path\)[\s\S]*\$certObj\.Thumbprint[\s\S]*\$certObj\.Dispose\(\)/,
		);
		expect(script).toMatch(
			/if \(-not \$feedReady\) \{ throw [\s\S]*if \(-not \(Test-Path -LiteralPath \$certPath\)\) \{ throw [\s\S]*\$certThumbprint = Get-CertThumbprint \$certPath[\s\S]*if \(\[string\]::IsNullOrWhiteSpace\(\$certThumbprint\)\) \{ throw [\s\S]*\$certImported = \$true[\s\S]*& certutil -addstore -f Root \$certPath/,
		);
		expect(script).toMatch(
			/\$hostsOriginalBytes = \[System\.IO\.File\]::ReadAllBytes\(\$hostsPath\)[\s\S]*\$hostsModified = \$true[\s\S]*Add-Content -LiteralPath \$hostsPath/,
		);
		// Wrap the lifecycle in top-level try/finally, track $bodySucceeded, and assert cleanup lives in finally.
		const tryFinallyMatch = script.match(
			/\ntry \{\n([\s\S]*?)\n\} finally \{\n([\s\S]*?)\n\}\nif \(\$script:failures\.Count\)/,
		);
		expect(tryFinallyMatch).not.toBeNull();
		const tryBody = tryFinallyMatch?.[1] ?? "";
		const finallyBody = tryFinallyMatch?.[2] ?? "";
		expect(tryBody.trimEnd().endsWith("$bodySucceeded = $true")).toBe(true);
		// Process, hosts, DNS cache, and cert removal (including late-created cert fallback and post-delete verification).
		expect(finallyBody).toContain("$cleanupErrors = @()");
		expect(finallyBody).toContain("Stop-Process -Id $proc.Id -Force -ErrorAction Stop");
		expect(finallyBody).toContain("@($load) + @($setup, $setupProc, $feed)");
		// Verify Stop-Installed actually terminated installed processes and records survivors in $cleanupErrors.
		expect(finallyBody).toMatch(
			/try \{\s*Stop-Installed[\s\S]*Stop-Process -Id \$proc\.Id -Force -ErrorAction Stop[\s\S]*installed app processes still running after Stop-Installed/,
		);
		expect(finallyBody).toContain("[System.IO.File]::WriteAllBytes($hostsPath, $hostsOriginalBytes)");
		expect(finallyBody).toContain("Clear-DnsClientCache -ErrorAction Stop");
		expect(finallyBody).toContain("$hostsModified = $false");
		// Wrap Test-Path, late cert-file thumbprint derivation, certutil -delstore, and absence check inside try/catch.
		expect(finallyBody).toMatch(
			/try \{\s*if \(-not \$certThumbprint -and \$certPath -and \(Test-Path -LiteralPath \$certPath\)\) \{\s*\$certThumbprint = Get-CertThumbprint \$certPath\s*\}[\s\S]*& certutil -delstore Root \$certThumbprint[\s\S]*if \(\$LASTEXITCODE -ne 0\)[\s\S]*elseif \(Test-Path -LiteralPath \$certStorePath\)[\s\S]*\} catch \{\s*\$cleanupErrors \+=/,
		);
		expect(finallyBody).toContain("$certImported = $false");
		// Never swallow cleanup failures into a false-green exit when the body completed normally; RESULT: ok stays after finally.
		expect(finallyBody).toMatch(
			/if \(\$cleanupErrors\.Count -gt 0\) \{[\s\S]*Say "FAILED cleanup: \$err"[\s\S]*if \(\$bodySucceeded\) \{\s*throw "Cleanup failed/,
		);
		expect(tryBody).not.toContain("RESULT: ok");
		expect(finallyBody).not.toContain("RESULT: ok");
		expect(script.trimEnd().endsWith("Say 'RESULT: ok'")).toBe(true);
	});

	it("checks the SpiderBanner cleanup in one install by seeding the folder an earlier setup leaves", () => {
		const script = read("scripts/shell-move/win-update-real.ps1");
		const nsis = read("resources/installer.nsh");
		// installer.nsh reads the record and removes the folder only under $TEMP\ns holding nothing but SpiderBanner.dll.
		expect(nsis).toContain('!insertmacro ompReadText "$ompUserData\\setup-banner-dir.txt"');
		// Both sides in their long spelling: the runners' $TEMP is 8.3 (C:\Users\RUNNER~1\...) while a record may be long
		// (run 48214403867 refused its seeded folder for that alone).
		expect(nsis).toContain('System::Call \'kernel32::GetLongPathName(t "$TEMP", t .R4, i ');
		expect(nsis).toContain("System::Call 'kernel32::GetLongPathName(t R7, t .R3, i ");
		// biome-ignore lint/suspicious/noTemplateCurlyInString: NSIS script syntax, matched as written
		expect(nsis).toContain('${andIf} $R1 == "$R4\\ns"');
		expect(nsis).not.toContain('$R3 == "$TEMP\\ns"');
		// biome-ignore lint/suspicious/noTemplateCurlyInString: NSIS script syntax, matched as written
		expect(nsis).toContain('${andIf} ${FileExists} "$R7\\SpiderBanner.dll"');
		// Seeded before the one setup starts, in %TEMP%'s long spelling (not NSIS's 8.3 $TEMP on the runners), without a
		// trailing newline (FileRead keeps it).
		expect(script).toMatch(
			/\$tempLong = Get-LongPath \(\[System\.IO\.Path\]::GetTempPath\(\)\.TrimEnd\('\\'\)\)\s+\$seededBanner = Join-Path \$tempLong \('ns\{0\}\.tmp'[\s\S]*'SpiderBanner\.dll'[\s\S]*\[System\.IO\.File\]::WriteAllText\(\$bannerRecord, \$seededBanner\)[\s\S]*\$setup = Start-Process -FilePath \$package -ArgumentList \$updaterArgs/,
		);
		expect(script).toContain("[WinUpdateReal.LongPath]::GetLongPathName($Path, $buffer, [uint32] $buffer.Capacity)");
		// One install only, then: the seeded folder is gone, the setup recorded its own, and that one is removable next time.
		expect(script.match(/Start-Process -FilePath \$package/g)).toHaveLength(1);
		expect(script).toContain("Check (-not (Test-Path -LiteralPath $seededBanner))");
		expect(script).toContain("Check ($first -and $firstLong -ne $seededBanner)");
		// The record ($PLUGINSDIR in NSIS's spelling) is compared under %TEMP%\\ns in the long spelling, not as written.
		expect(script).toContain("$tempNs = Join-Path $tempLong 'ns'");
		expect(script).toContain("Check ($firstLong.StartsWith($tempNs, [System.StringComparison]::OrdinalIgnoreCase)");
		expect(script).toContain("'Open', 'ReadWrite', 'None'");
		expect(script).toContain("$firstItems.Count -eq 1 -and $bannerFree");
	});

	it("polls instead of sleeping a fixed 5 s after the setup and after the update", () => {
		const script = read("scripts/shell-move/win-update-real.ps1");
		expect(script).not.toMatch(/Start-Sleep -Seconds 5\b/);
		expect(script).toMatch(/function Wait-Until\(\[scriptblock\] \$Done, \[int\] \$Seconds = 5\)/);
		expect(script).toMatch(
			/Wait-Until \{ -not @\(Get-Process -Name 'momo-windows-setup', 'WerFault', 'WerFaultSecure'/,
		);
		expect(script).toMatch(/Wait-Until \{[^\n]*'Momo\.exe'[^\n]*'momo-core\.exe'/);
	});
});

describe("mac-update-gate.sh", () => {
	const script = () => read("scripts/shell-move/mac-update-gate.sh");

	it.runIf(process.platform === "darwin")(
		"verifies the native relaunch receipt without an exit-time helper log",
		() => {
			const gate = script();
			expect(gate).toContain("wait_for auto_install");
			expect(gate).not.toContain("wait_for swap_helper");
			const verify = gate.slice(gate.indexOf("verify_swap_receipt()"), gate.indexOf("swap_result()"));
			const details = {
				event: "result",
				previous: "0.14.0",
				expected: "0.14.1",
				current: "0.14.1",
				mode: "relaunch",
				trigger: "auto",
				outcome: "installed",
				swapOutcome: "unknown",
			};
			const check = (patch: Partial<typeof details>, pid = 12) =>
				spawnSync("bash", ["-c", `${verify}\nverify_swap_receipt`], {
					env: {
						PATH: process.env.PATH,
						CANDIDATE_VERSION: "0.14.0",
						NEXT_VERSION: "0.14.1",
						INSTALL_ROW: JSON.stringify({ pid: 11 }),
						RESULT_ROW: JSON.stringify({ pid, details: { ...details, ...patch } }),
					},
				}).status;
			expect(check({})).toBe(0);
			expect(check({}, 11)).toBe(1);
			for (const key of ["previous", "expected", "current", "mode", "trigger", "outcome"])
				expect(check({ [key]: "wrong" }), key).toBe(1);
		},
	);

	it("keeps every cleanup off a GitHub-hosted runner only", () => {
		const gate = script();
		expect(gate).toContain(
			// biome-ignore lint/suspicious/noTemplateCurlyInString: shell syntax, matched as written
			'throwaway_runner() { [ "${RUNNER_ENVIRONMENT:-}" = github-hosted ] && [ "${MOMO_GATE_FULL_CLEANUP:-0}" != 1 ]; }',
		);
		const finish = gate.slice(gate.indexOf("finish() {"), gate.indexOf("trap finish EXIT"));
		expect(finish).toMatch(/if throwaway_runner; then [^\n]*\n\s*else [^\n]*stop_app "\$APP"/);
		expect(finish).toMatch(
			/elif \[ "\$CERT_TRUSTED" = 1 \]; then[\s\S]*remove-trusted-cert[\s\S]*delete-certificate/,
		);
		// /etc/hosts and the keychains are put back everywhere.
		expect(finish).toMatch(/if \[ "\$HOSTS_MAPPED" = 1 \]; then/);
		expect(finish).toContain('[ "$KEYCHAIN_SWAPPED" = 0 ] || restore');
	});

	it("mounts without the checksum pass, compiles window-id once and keeps both screenshots", () => {
		const gate = script();
		expect(gate).toContain("hdiutil attach -nobrowse -readonly -noautoopen -noverify");
		expect(gate).toContain('swiftc -O -o "$W/window-id" "$HERE/window-id.swift"');
		// The interpreter stays the fallback; the shot never waits inside $(…).
		expect(gate).toContain('limit 120 swift "$HERE/window-id.swift"');
		expect(gate).toMatch(/shot\(\) \{\n[^\n]*\n\s*window_id_ready\n/);
		expect(gate).toContain("shot 01-candidate-$CANDIDATE_VERSION.png");
		expect(gate).toContain("shot 02-updated-$NEXT_VERSION.png");
	});

	it("takes the candidate's checks from the action's single mount, and checks it itself without them", () => {
		const gate = script();
		const steps = read(".github/actions/mac-update-candidate/action.yml");
		expect(steps.match(/source scripts\/ci-check-update-dmg.sh/g)).toHaveLength(2);
		const action = read("scripts/ci-check-update-dmg.sh");
		expect(action).toContain('ditto "$APP" "$W/baseline.app"');
		expect(gate).toContain('mv "$STAGED_BASELINE" "$APP"');
		expect(action).toContain('echo "NEXT_VERIFIED_REQUIREMENT=$REQUIREMENT" >> "$GITHUB_ENV"');
		expect(action).toContain("hdiutil attach -readonly -nobrowse -noautoopen -noverify");
		expect(action.match(/hdiutil attach/g)).toHaveLength(1);
		// The candidate is deep-verified in the action; the starting release on the copy the gate installs.
		expect(action).toContain('[[ "$dmg" != "$NEXT_DMG" ]] || codesign --verify --deep --strict "$APP"');
		expect(gate).toContain('codesign --verify --deep --strict "$APP"; check $? "the installed candidate');
		expect(gate).toMatch(
			/if \[ -n "\$\{NEXT_VERIFIED_REQUIREMENT:-\}" \]; then[\s\S]*else\n\s*copy_app "\$NEXT_DMG" "\$W\/next\.app"/,
		);
	});

	it("starts the feed as root first when sudo needs no password", () => {
		expect(script()).toContain("if sudo -n true 2>/dev/null && { FEED_AS_ROOT=1; start_gate_feed sudo -n; }; then");
	});
});

it("serves both released and current repository identities without offering a seed update", async () => {
	const folder = await mkdtemp(path.join(tmpdir(), "shell-move-routes-"));
	const asset = path.join(folder, "candidate.dmg");
	await writeFile(asset, "candidate");
	const child = spawn(
		"bun",
		[
			"scripts/shell-move/feed.ts",
			"--setup",
			asset,
			"--cert-dir",
			folder,
			"--platform",
			"mac",
			"--port",
			"0",
			"--seed-port",
			"0",
		],
		{ cwd: ROOT, stdio: ["ignore", "pipe", "pipe"] },
	);
	const ended = once(child, "close");
	let errors = "";
	child.stderr.on("data", chunk => {
		errors += String(chunk);
	});
	try {
		const ready = Promise.withResolvers<{ seed: number; update: number }>();
		let seed: number | undefined;
		const lines = createInterface({ input: child.stdout });
		child.once("error", ready.reject);
		child.once("close", code => ready.reject(new Error(`feed exited ${code}: ${errors}`)));
		lines.on("line", line => {
			const value = JSON.parse(line) as { seedListening?: number; listening?: number };
			if (value.seedListening !== undefined) seed = value.seedListening;
			if (seed !== undefined && value.listening !== undefined) ready.resolve({ seed, update: value.listening });
		});
		const ports = await ready.promise;
		const request = (port: number, url: string) => {
			const { promise, resolve, reject } = Promise.withResolvers<{ status: number; body: string }>();
			get({ hostname: "127.0.0.1", port, path: url, rejectUnauthorized: false }, response => {
				let body = "";
				response.setEncoding("utf8");
				response.on("data", chunk => {
					body += chunk;
				});
				response.on("end", () => resolve({ status: response.statusCode ?? 0, body }));
				response.on("error", reject);
			}).on("error", reject);
			return promise;
		};
		for (const repo of ["seuput-inc/momo", "seuput-inc/momo"]) {
			const base = `/repos/${repo}`;
			expect(JSON.parse((await request(ports.seed, base)).body)).toEqual({ full_name: repo, private: false });
			expect(await request(ports.seed, `${base}/releases`)).toEqual({ status: 200, body: "[]" });
			expect((await request(ports.seed, `${base}/releases/latest`)).status).toBe(404);
			expect((await request(ports.seed, `${base}/releases/assets/1`)).status).toBe(404);
			expect((await request(ports.update, `${base}/releases/latest`)).status).toBe(200);
			expect((await request(ports.update, `${base}/releases/assets/1`)).status).toBe(302);
		}
		expect((await request(ports.update, "/repos/other/momo/releases/latest")).status).toBe(404);
	} finally {
		child.kill();
		await ended;
		await rm(folder, { recursive: true, force: true });
	}
}, 20_000);
