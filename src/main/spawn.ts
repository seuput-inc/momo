/**
 * Finding and starting a command-line tool the way each platform runs it: a client of the hub's `launch` kind
 * (`native/momo/crates/base/src/launch.rs`), the one implementation the core's updaters and setup use too. Windows
 * starts a native `.exe` directly but a `.cmd`/`.bat` shim (npm's, the fake omp's) only through cmd.exe, and the bare
 * `<bin>` npm writes beside a shim is a POSIX shell script it cannot start. Every lookup and spawn of an external tool
 * main makes (omp, git, gh, Bun, the vendor CLIs, MCP runners) goes through these.
 */
import { hub, sharedInstance } from "./core/hub";

/** Machine setup's `"other"` (neither macOS nor Windows) looks tools up like POSIX. */
type LookupPlatform = NodeJS.Platform | "other";

/** What node's `spawn` (or the core's runner) is handed for a tool: a `.cmd`/`.bat` shim quoted for cmd.exe. */
export interface Launch {
	file: string;
	args: string[];
	shell: boolean;
}

const launch = sharedInstance("launch");

/** How `bin` starts with `args` on `platform`: a shell spawn's command and each argument quoted, argv verbatim elsewhere. */
export function launchSpec(bin: string, args: string[], platform: NodeJS.Platform = process.platform): Launch {
	return hub().callOnce<Launch>(launch, "spec", { bin, args, platform });
}

/** A native tool's file name: `<name>.exe` on Windows, the bare name elsewhere. */
export function executableName(name: string, platform: LookupPlatform): string {
	return hub().callOnce<string[]>(launch, "names", { name, platform })[0] ?? name;
}

/**
 * The file names a tool that may be a native binary or an npm shim is looked up by: on Windows `<name>.exe`,
 * then `<name>.cmd` (never the bare name, a POSIX shell script there); the bare name elsewhere.
 */
export function launcherNames(name: string, platform: LookupPlatform): string[] {
	return hub().callOnce<string[]>(launch, "names", { name, platform, launcher: true });
}

/** Those of `files` this platform can start: any existing file on Windows, one with an execute bit on POSIX; never a directory. */
export function executableFiles(files: string[], platform: LookupPlatform): string[] {
	return files.length ? hub().callOnce<string[]>(launch, "executable", { files, platform }) : [];
}

/** Main's per-drive working directories (`=X:`), which a relative Windows PATH entry resolves against. */
function driveCwds(): Record<string, string> {
	if (process.platform !== "win32") return {};
	return Object.fromEntries(
		Object.entries(process.env).flatMap(([key, value]) => (/^=[A-Za-z]:$/.test(key) && value ? [[key, value]] : [])),
	);
}

/**
 * The first `names` entry found along `pathEnv` (each directory tries every name in order), then the first `extra`
 * candidate that exists; never a file listed in `exclude`. A relative PATH entry resolves against main's directories.
 */
export function findOnPath(
	names: string[],
	pathEnv: string,
	platform: LookupPlatform,
	extra: string[] = [],
	exclude: string[] = [],
): string | null {
	return hub().callOnce<string | null>(launch, "find", {
		names,
		pathEnv,
		platform,
		extra,
		exclude,
		cwd: process.cwd(),
		drives: driveCwds(),
	});
}
