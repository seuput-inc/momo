/**
 * Symbol stripping of the macOS release binaries (`build-native.ts`, `build-tauri.ts`).
 *
 * Cargo's `strip = true` runs `rust-objcopy` on macOS, which aborted (SIGABRT) on every binary on `macos-26-arm64`
 * with Rust 1.100.0 (run 48110341272): rustc only warns, so `momo-core` shipped unstripped at 209.8 MB and the DMG
 * grew to 449.9 MB. On macOS cargo therefore links without stripping (`CARGO_PROFILE_RELEASE_STRIP=none`) and
 * Apple's own `/usr/bin/strip` with no option (every symbol dyld does not need, what `strip = true`'s
 * `rust-objcopy --strip-all` asks for) runs on the staged copy. `strip -x` drops only local symbols: a Rust executable
 * keeps ~344k global ones, so `momo-core` went only from 208.7 to 201.2 MB with it and to 116.4 MB with the full strip
 * (this Mac, 9 Dec 2026). A strip that fails, or whose result no longer verifies (even after an ad-hoc re-sign), keeps the
 * unstripped bytes and logs why: a bigger app, never a broken one. Other platforms keep the profile's `strip = true`.
 */
import { spawnSync } from "node:child_process";
import * as fs from "node:fs";

export const APPLE_STRIP = "/usr/bin/strip";

/** Extra cargo environment for a release build on `platform`. */
export function releaseStripEnv(platform: string = process.platform): Record<string, string> {
	return platform === "darwin" ? { CARGO_PROFILE_RELEASE_STRIP: "none" } : {};
}

/** Thin 64-bit Mach-O (either byte order) or a universal binary. */
const MACH_O_MAGICS = new Set([0xfeedfacf, 0xcffaedfe, 0xcafebabe, 0xbebafeca]);

export function isMachO(file: string): boolean {
	const fd = fs.openSync(file, "r");
	try {
		const head = Buffer.alloc(4);
		return fs.readSync(fd, head, 0, 4, 0) === 4 && MACH_O_MAGICS.has(head.readUInt32BE(0));
	} finally {
		fs.closeSync(fd);
	}
}

export interface StripResult {
	stripped: boolean;
	before: number;
	after: number;
	reason?: string;
}

/**
 * Strips `file` in place with `/usr/bin/strip` on macOS; elsewhere does nothing. The linker's ad-hoc signature on
 * arm64 is rewritten by `strip`; `codesign --verify` proves it, and a failure re-signs ad hoc (packaging signs again
 * with the release identity). Any failure restores the original bytes.
 */
export function stripMachO(
	file: string,
	options: { platform?: string; log?: (line: string) => void } = {},
): StripResult {
	const platform = options.platform ?? process.platform;
	const before = fs.statSync(file).size;
	if (platform !== "darwin") return { stripped: false, before, after: before, reason: "not macOS" };
	const log = options.log ?? ((line: string) => console.warn(line));
	// `strip` exits 0 on a file it cannot process (only a warning), and codesign signs any file (in an xattr).
	if (!isMachO(file)) {
		log(`strip: kept ${file} as it is (not a Mach-O file)`);
		return { stripped: false, before, after: before, reason: "not a Mach-O file" };
	}
	const backup = `${file}.unstripped-${process.pid}`;
	fs.copyFileSync(file, backup);
	const fail = (reason: string): StripResult => {
		fs.renameSync(backup, file);
		log(`strip: kept ${file} unstripped (${reason})`);
		return { stripped: false, before, after: before, reason };
	};
	try {
		const strip = spawnSync(APPLE_STRIP, [file], { encoding: "utf8" });
		if (strip.error) return fail(`${APPLE_STRIP}: ${strip.error.message}`);
		if (strip.status !== 0)
			return fail(`${APPLE_STRIP} exited ${strip.status ?? strip.signal}: ${strip.stderr.trim()}`);
		const verify = spawnSync("/usr/bin/codesign", ["--verify", file], { encoding: "utf8" });
		if (verify.status !== 0) {
			const sign = spawnSync("/usr/bin/codesign", ["--force", "--sign", "-", file], { encoding: "utf8" });
			if (sign.status !== 0) return fail(`ad-hoc re-sign after strip failed: ${sign.stderr.trim()}`);
		}
		fs.rmSync(backup, { force: true });
		return { stripped: true, before, after: fs.statSync(file).size };
	} catch (error) {
		return fail(String(error));
	}
}
