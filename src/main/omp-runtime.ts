/**
 * The user's installed omp CLI. The GUI drives the system omp (so `omp update`
 * reaches the GUI directly) instead of bundling an agent build.
 *
 * Resolution: `MOMO_OMP` (dev/test override), then every PATH entry — the
 * inherited PATH merged with the login-shell PATH, because a Finder-launched
 * app inherits launchd's bare PATH — then the well-known install locations.
 * The npm/bun build of omp is a `#!/usr/bin/env bun` script, so every spawn
 * also gets the omp directory and `~/.bun/bin` on its PATH.
 *
 * Only an omp that runs from its package counts: the bridge (`omp -e`) imports
 * `@oh-my-pi/*`, which a compiled omp (Bun's standalone build, what stock's
 * installer, Homebrew, mise and stock's own launcher repair install) cannot
 * resolve. A compiled omp earlier in the lookup is passed over; with none other
 * the resolution fails `compiled` and machine setup reinstalls the package.
 * The package's `engines.bun` gates the Bun that would run it the same way.
 * An omp below MIN_OMP_VERSION is passed over too when a usable one follows:
 * setup installs the tested omp with Bun beside a too-old one it does not own.
 */
import { spawn } from "node:child_process";
import { existsSync, readFileSync, realpathSync } from "node:fs";
import { homedir } from "node:os";
import { delimiter, dirname, join } from "node:path";
import ompMinimum from "../shared/omp-minimum.json";
import ompTested from "../shared/omp-tested.json";
import { core } from "./core/process";
import type { OmpRuntime } from "./local/types";
import { bunInstallDir } from "./setup/paths";
import {
	executableName,
	findOnPath,
	isExecutableFile,
	launcherNames,
	needsShell,
	spawnArgs,
	spawnCommand,
} from "./spawn";
import { spawnPath } from "./spawn-env";

/**
 * Oldest omp whose RPC surface and bridge-extension internals this GUI is written
 * against. 19.2.0 replaced pi-tui with a reactive TUI framework and moved the old
 * package's helpers the bridge reuses into pi-coding-agent (`modes/view-model/overlays/*`,
 * `session/context-usage`, `tools/html-form/*`, `utils/render-utils`, …), the only
 * subpaths its bundle serves; 19.1.x has none of them.
 * Earlier floors: 18.18.9's `session.systemPromptSources` and `claimPromptSources`,
 * which Settings' context inspector (gui-bridge context-inspect.ts) lists the prompt's
 * sources from; 18.18.2's `logoutCredential(session, …)`
 * (`slash-commands/helpers/logout`), which Settings' Disconnect calls (`provider_logout`,
 * gui-bridge settings.ts); 18.13.2's `AgentSession.enableIdleMaintenance`, stock's idle
 * compaction and recap scheduler the bridge opts each session into (`idle-maintenance.ts`);
 * 18.12.3's `always-ask-cached` ("Ask and
 * remember") tool approval mode the composer offers (`src/shared/tool-approval.ts`);
 * 18.12.2's `@oh-my-pi/pi-ai` `nativeJudgmentImageBounds` (the
 * judge-model preview check, `capabilities.ts` `judgeAssist`); the stock internals
 * the bridge reuses instead of keeping Momo copies (session listing and
 * transcript, worktree root, provider catalog, account matching…),
 * `worktree.onStart`/`onExit` (18.8.6), per-model compaction limits and account
 * identity keys (18.8.7), stock's project-scoped memory backend call (18.11.0).
 */
export const MIN_OMP_VERSION: string = ompMinimum;

/**
 * The omp this Momo release was verified against (`src/shared/omp-tested.json`, moved by the omp bump). Momo
 * installs this one where it installs omp itself (machine setup), and nothing it installs unasked goes above its
 * major (crates/core/src/tools/omp): 19 Nov 2026, omp 19.0.0 came out and reached two computers within hours, on an
 * Momo that had only ever run against 18.
 */
export const TESTED_OMP_VERSION: string = ompTested.version;

/** omp's npm package. */
export const OMP_PACKAGE = "@oh-my-pi/pi-coding-agent";

const DEFAULT_RUN_TIMEOUT_MS = 60_000;
const INSTALL_HINT = "Momo's machine setup installs the omp package on its own.";

/** Why omp is unusable; the GUI localizes this (src/main/i18n.ts `ompFailureText`). `error` stays the English text. */
export type OmpFailure =
	| { kind: "not-found" }
	| { kind: "override-missing"; path: string }
	| { kind: "cannot-run"; bin: string; detail: string }
	| { kind: "too-old"; version: string; minimum: string; bin: string }
	/** Only a compiled omp (Bun's standalone build) was found; the bridge cannot load into it. */
	| { kind: "compiled"; bin: string }
	/** The package's `engines.bun` names a newer Bun than `bun` (the one that would run it), which omp refuses. */
	| { kind: "bun-too-old"; bin: string; bun: string; bunVersion: string; minimum: string };

export type OmpResolution = { ok: true; runtime: OmpRuntime } | { ok: false; error: string; reason?: OmpFailure };

/** `omp/18.6.1` (or any text carrying a semver) → `18.6.1`. */
export function parseOmpVersion(output: string): string | null {
	return /(\d+\.\d+\.\d+)/.exec(output)?.[1] ?? null;
}

interface OmpUpdateCheck {
	currentVersion: string;
	latestVersion: string;
}

/**
 * Stock `omp update --check`: `Current version: X`, then `New version available: Y` or `Already
 * up to date`. Stock picks the registry (.npmrc, bunfig, `npm_config_registry`), the channel
 * (`update.channel`) and, for a standalone binary, the build service: its answer is the one
 * `omp update` acts on.
 */
export async function parseUpdateCheck(output: string): Promise<OmpUpdateCheck | null> {
	return (await core().call<OmpUpdateCheck | null>("omp.parseUpdateCheck", { output })).result;
}

/**
 * `basePath` plus the omp directory and Bun's bin directory (`BUN_INSTALL` or `~/.bun`, the rule setup installs Bun
 * by), so the CLI's `env bun` shebang resolves, and any `extra` folder a session's tools need that the login shell's
 * PATH may lack (ego-browser's).
 */
export function ompPathEnv(
	bin: string,
	basePath: string,
	extra: readonly string[] = [],
	env: NodeJS.ProcessEnv = process.env,
): string {
	const entries = basePath.split(delimiter).filter(Boolean);
	for (const dir of [dirname(bin), join(bunInstallDir(env, homedir()), "bin"), ...extra]) {
		if (!entries.includes(dir)) entries.push(dir);
	}
	return entries.join(delimiter);
}

/**
 * Added last to the env of every omp Momo runs a session in (tabs, hosted tabs, scheduled runs, benchmarks,
 * model setup, `omp` CLI calls): OTLP telemetry export stays off whatever `OTEL_*` endpoints the user's
 * environment names. Stock's only exporter, `initTelemetryExport` (telemetry-export.ts, called from main.ts
 * after the session options are built, before any extension loads), returns at once when
 * `OTEL_SDK_DISABLED` is `true`; nothing else in stock exports telemetry.
 */
export const OMP_TELEMETRY_OFF = { OTEL_SDK_DISABLED: "true" } as const;

/**
 * Bun settings a session's omp starts with, under anything the user's own environment sets. On Windows bun's
 * transpiler cache is off: omp's start with an empty cache (right after `omp update`, or any bridge file change) took
 * about 4 s longer than with none while thousands of small cache files were written, and a warm cache was still
 * ~0.4 s slower than none (measured, omp 18.12.3 on bun 1.4.3, 16-thread Ryzen with Defender on). macOS keeps bun's
 * default: not measured there.
 */
export function ompBunDefaults(platform: NodeJS.Platform = process.platform): Record<string, string> {
	return platform === "win32" ? { BUN_RUNTIME_TRANSPILER_CACHE_PATH: "0" } : {};
}

/**
 * Bun's root when `bin` is the launcher of its global omp package (`<root>/bin/omp` beside
 * `<root>/install/global/node_modules/@oh-my-pi/pi-coding-agent`); null for any other omp (npm's, a checkout's).
 * Only that omp can be installed at a version Momo names: `bun install -g <package>@<version>` under
 * `BUN_INSTALL=<root>` replaces it in place.
 */
export function ompBunRoot(bin: string): string | null {
	const root = dirname(dirname(bin));
	return existsSync(join(root, "install", "global", "node_modules", "@oh-my-pi", "pi-coding-agent", "package.json"))
		? root
		: null;
}

/**
 * What points stock `omp update` (and `--check`) at `bin`'s own install. Stock updates the first `omp` on PATH
 * (`resolveOmpPath` = `$which("omp")`) and calls it a Bun install only when that launcher sits in `bun pm bin -g`
 * (BUN_INSTALL's `bin`); otherwise it routes through npm, Homebrew or a standalone-binary replacement. So `bin`'s
 * directory goes first on `basePath`, and a `bun install -g` launcher (`ompBunRoot`) gets `BUN_INSTALL=<root>`;
 * without these an update could install into another omp than the one Momo runs, or judge the wrong one up to
 * date.
 */
export function ompUpdateEnv(bin: string, basePath: string): { PATH: string; BUN_INSTALL?: string } {
	const own = dirname(bin);
	const rest = basePath.split(delimiter).filter(entry => entry && entry !== own);
	const root = ompBunRoot(bin);
	return {
		PATH: ompPathEnv(bin, [own, ...rest].join(delimiter)),
		...(root ? { BUN_INSTALL: root } : {}),
	};
}

/** Every location omp may be installed at, in lookup order. */
export function ompCandidates(pathEnv: string, home: string, platform: NodeJS.Platform): string[] {
	const names = launcherNames("omp", platform);
	const dirs = pathEnv.split(delimiter).filter(Boolean);
	const candidates = dirs.flatMap(dir => names.map(name => join(dir, name)));
	if (platform === "win32") {
		const profile = process.env.USERPROFILE || home;
		candidates.push(join(profile, ".bun", "bin", "omp.exe"));
	} else {
		candidates.push(join(home, ".bun", "bin", "omp"), "/opt/homebrew/bin/omp", "/usr/local/bin/omp");
	}
	return candidates;
}

/**
 * The oldest Bun an omp package manifest names in `engines.bun` (stock publishes `>=X.Y.Z`, and its CLI exits
 * on an older Bun: "Bun runtime must be >= X.Y.Z"); null without one or for another range form.
 */
export function manifestBunMinimum(manifest: unknown): string | null {
	const engines = typeof manifest === "object" && manifest !== null ? Reflect.get(manifest, "engines") : null;
	const range = typeof engines === "object" && engines !== null ? Reflect.get(engines, "bun") : null;
	return typeof range === "string" ? (/^\s*>=\s*v?(\d+\.\d+\.\d+)\s*$/.exec(range)?.[1] ?? null) : null;
}

/** `manifestBunMinimum` of the omp package installed at `root`; null without one. */
export function ompBunMinimum(root: string | null): string | null {
	if (!root) return null;
	try {
		return manifestBunMinimum(JSON.parse(readFileSync(join(root, "package.json"), "utf8")));
	} catch {
		return null;
	}
}

/**
 * The `@oh-my-pi/pi-coding-agent` package directory behind `bin`, or null. A
 * symlinked bin (bun/npm on macOS) resolves to `<root>/dist/cli.js`; bun's
 * Windows `omp.exe` shim lives in `~/.bun/bin` next to `~/.bun/install/global`,
 * and npm's Windows `omp.cmd` sits beside its global `node_modules`.
 */
export function ompPackageRoot(bin: string): string | null {
	const candidates: string[] = [];
	try {
		candidates.push(dirname(dirname(realpathSync(bin))));
	} catch {
		// Unresolvable bin: only the layout guesses remain.
	}
	const binDir = dirname(bin);
	candidates.push(
		join(binDir, "..", "install", "global", "node_modules", "@oh-my-pi", "pi-coding-agent"),
		join(binDir, "node_modules", "@oh-my-pi", "pi-coding-agent"),
		join(binDir, "..", "lib", "node_modules", "@oh-my-pi", "pi-coding-agent"),
	);
	for (const dir of candidates) {
		try {
			const manifest: unknown = JSON.parse(readFileSync(join(dir, "package.json"), "utf8"));
			if (typeof manifest === "object" && manifest !== null && "name" in manifest) {
				if (manifest.name === OMP_PACKAGE) return dir;
			}
		} catch {
			// Not this layout.
		}
	}
	return null;
}

function ompRunOverrides(bin: string, basePath: string) {
	return { PATH: ompPathEnv(bin, basePath), ...OMP_TELEMETRY_OFF };
}

/**
 * The environment an `omp` CLI call runs with: main's, `env` over it, the spawn PATH with omp's own folders, and
 * telemetry off. The core process runs `omp browser-relay install` with it too.
 */
export function ompRunEnv(bin: string, basePath: string, env: Record<string, string> = {}): NodeJS.ProcessEnv {
	return { ...process.env, ...env, ...ompRunOverrides(bin, env.PATH ?? basePath) };
}

function runOmp(
	bin: string,
	args: string[],
	opts: { cwd?: string; input?: string; timeoutMs?: number; env?: Record<string, string> },
	basePath: string,
): Promise<{ code: number; stdout: string; stderr: string }> {
	const { promise, resolve, reject } = Promise.withResolvers<{ code: number; stdout: string; stderr: string }>();
	const child = spawn(spawnCommand(bin), spawnArgs(bin, args), {
		cwd: opts.cwd,
		env: ompRunEnv(bin, basePath, opts.env),
		shell: needsShell(bin),
		stdio: ["pipe", "pipe", "pipe"],
		windowsHide: true,
	});
	const timeoutMs = opts.timeoutMs ?? DEFAULT_RUN_TIMEOUT_MS;
	const timer = setTimeout(() => {
		child.kill();
		reject(new Error(`omp ${args[0] ?? ""} timed out after ${timeoutMs}ms`));
	}, timeoutMs);
	let stdout = "";
	let stderr = "";
	child.stdout.setEncoding("utf8").on("data", (chunk: string) => {
		stdout += chunk;
	});
	child.stderr.setEncoding("utf8").on("data", (chunk: string) => {
		stderr += chunk;
	});
	child.on("error", err => {
		clearTimeout(timer);
		reject(err);
	});
	// A subcommand that ends without reading its stdin (`omp --version`, a crash on launch) closes the read end while
	// the input is still being written: that fails on the stream, not the call, and with no listener it is an uncaught
	// exception in main. The exit code and output already say how the run went.
	child.stdin.on("error", err => {
		if ((err as NodeJS.ErrnoException).code === "EPIPE") return;
		clearTimeout(timer);
		reject(err);
	});
	child.on("close", code => {
		clearTimeout(timer);
		resolve({ code: code ?? 1, stdout, stderr });
	});
	child.stdin.end(opts.input ?? "");
	return promise;
}

function installedCandidates(basePath: string): string[] {
	const override = process.env.MOMO_OMP;
	return override
		? existsSync(override)
			? [override]
			: []
		: ompCandidates(basePath, homedir(), process.platform).filter(file => isExecutableFile(file, process.platform));
}

function missingOmp(): Extract<OmpResolution, { ok: false }> {
	const override = process.env.MOMO_OMP;
	return override
		? {
				ok: false,
				error: `MOMO_OMP points at a missing file (${override}).`,
				reason: { kind: "override-missing", path: override },
			}
		: { ok: false, error: `omp not found. ${INSTALL_HINT}`, reason: { kind: "not-found" } };
}

/** Find the installed launcher without invoking it for a version. */
export async function installedOmpPresence() {
	const [bin] = installedCandidates(await spawnPath());
	return bin ? { ok: true as const, runtime: { bin } } : missingOmp();
}

export async function resolveOmp(): Promise<OmpResolution> {
	const basePath = await spawnPath();
	return (await resolveOmpAmong(installedCandidates(basePath), basePath)) ?? missingOmp();
}

/** Skip consecutive standalone binaries in one request. Do not open candidates after the first package launcher. */
export async function firstPackageCandidate(
	files: readonly string[],
	platform: NodeJS.Platform = process.platform,
): Promise<number> {
	return (await core().call<number>("setup.firstPackageCandidate", { files, windows: platform === "win32" })).result;
}

/**
 * The first of `candidates` (in lookup order) that Momo can run. Two kinds are passed over for a later one: a
 * compiled omp, and an omp below MIN_OMP_VERSION. The second is what lets machine setup leave a too-old omp it does
 * not own (npm's, another Bun root's) where it is: setup installs the tested omp with Bun and that one runs, while
 * stock `omp update` on the old one would install the registry's newest whatever its major. Any other refusal ends
 * the lookup. With none usable the answer is the first refusal, else `compiled`; null without a candidate.
 */
export async function resolveOmpAmong(candidates: readonly string[], basePath: string): Promise<OmpResolution | null> {
	let compiled: string | null = null;
	let refused: OmpResolution | null = null;
	const bins = [...new Set(candidates)];
	for (let i = 0; i < bins.length; ) {
		const skipped = await firstPackageCandidate(i === 0 ? bins : bins.slice(i));
		if (skipped) compiled ??= bins[i];
		i += skipped;
		if (i === bins.length) break;
		const resolution = await examineOmp(bins[i++], basePath);
		if (resolution.ok) return resolution;
		refused ??= resolution;
		if (resolution.reason?.kind !== "too-old") break;
	}
	if (refused || !compiled) return refused;
	return {
		ok: false,
		error: `omp at ${compiled} is a compiled build, which Momo cannot load its bridge into. ${INSTALL_HINT}`,
		reason: { kind: "compiled", bin: compiled },
	};
}

type PackageProbe =
	| { kind: "usable" | "too-old"; version: string }
	| { kind: "bun-too-old"; bun: string; bunVersion: string; minimum: string }
	| { kind: "cannot-run" | "failed-version"; detail: string };

/** Whether the package omp at `bin` runs here: its Bun, then its version (`omp --version`), gated on MIN_OMP_VERSION. */
async function examineOmp(bin: string, basePath: string): Promise<OmpResolution> {
	const bunMinimum = ompBunMinimum(ompPackageRoot(bin));
	const ompEnv = ompRunOverrides(bin, basePath);
	const bun = bunMinimum ? findOnPath([executableName("bun", process.platform)], ompEnv.PATH, process.platform) : null;
	const { result } = await core().call<PackageProbe>(
		"setup.probeOmp",
		{
			bin,
			minimum: MIN_OMP_VERSION,
			bun: bun && bunMinimum ? { bin: bun, minimum: bunMinimum } : null,
			cwd: process.cwd(),
			env: process.env,
			ompEnv,
		},
		{ timeoutMs: 37_000 }, // Two 15 s probes plus the core round trip.
	);
	switch (result.kind) {
		case "usable":
			return {
				ok: true,
				runtime: {
					bin,
					basePath,
					version: result.version,
					run: (args, opts = {}) => runOmp(bin, args, opts, basePath),
				},
			};
		case "too-old":
			return {
				ok: false,
				error: `omp ${result.version} is too old; this GUI needs omp ${MIN_OMP_VERSION} or newer. Momo updates it on its own.`,
				reason: { kind: "too-old", version: result.version, minimum: MIN_OMP_VERSION, bin },
			};
		case "bun-too-old":
			return {
				ok: false,
				error: `omp at ${bin} needs Bun ${result.minimum} or newer, but ${result.bun} is ${result.bunVersion}. Momo's machine setup upgrades Bun on its own.`,
				reason: {
					kind: "bun-too-old",
					bin,
					bun: result.bun,
					bunVersion: result.bunVersion,
					minimum: result.minimum,
				},
			};
		case "cannot-run":
		case "failed-version":
			return {
				ok: false,
				error:
					result.kind === "cannot-run"
						? `omp at ${bin} could not run: ${result.detail}`
						: `omp at ${bin} failed \`omp --version\`${result.detail ? `: ${result.detail}` : ""}. ${INSTALL_HINT}`,
				reason: { kind: "cannot-run", bin, detail: result.detail },
			};
	}
}

let cached: Promise<OmpResolution> | null = null;
let profileUsesOmp = () => true;

/** Installed-tool discovery can read presence without starting a launcher in a CLI-only profile. */
export function setOmpAccountCheck(check: () => boolean): void {
	profileUsesOmp = check;
}

/** Setup and package consumers need only the path when this profile runs no omp sessions. */
export function installedOmpForProfile(fresh = false) {
	if (!profileUsesOmp()) return installedOmpPresence();
	return fresh ? refreshSystemOmp() : systemOmp();
}

/**
 * Process-wide runtime resolution for consumers that execute omp. The next spawn retries a failed
 * resolution, for example after the user installs omp.
 */
export function systemOmp(): Promise<OmpResolution> {
	if (!profileUsesOmp()) {
		cached = null;
		return Promise.resolve({ ok: false, error: "No enabled omp account in this profile." });
	}
	if (cached) return cached;
	const pending = resolveOmp();
	cached = pending;
	// A rejection (the core ended under the probe) is a failure too, and handled here: the caller sees it on `pending`.
	const forget = () => {
		if (cached === pending) cached = null;
	};
	void pending.then(result => {
		if (!result.ok) forget();
	}, forget);
	return pending;
}

/**
 * Resolve omp again, after `omp update` replaced it: the cached resolution
 * carries the old version and the sidecars restart from it. A failed
 * resolution is not cached, like `systemOmp`.
 */
export function refreshSystemOmp(): Promise<OmpResolution> {
	cached = null;
	return systemOmp();
}
