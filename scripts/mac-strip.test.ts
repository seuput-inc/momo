import { execFileSync } from "node:child_process";
import * as fs from "node:fs";
import * as os from "node:os";
import * as path from "node:path";
import { afterEach, describe, expect, it } from "vitest";
import { releaseLinkEnv, releaseStripEnv, stripMachO } from "./mac-strip";

const folders: string[] = [];
function folder(): string {
	const dir = fs.mkdtempSync(path.join(os.tmpdir(), "mac-strip-"));
	folders.push(dir);
	return dir;
}
afterEach(() => {
	for (const dir of folders.splice(0)) fs.rmSync(dir, { recursive: true, force: true });
});

describe("releaseStripEnv", () => {
	it("turns cargo's strip off on macOS only", () => {
		expect(releaseStripEnv("darwin")).toEqual({ CARGO_PROFILE_RELEASE_STRIP: "none" });
		expect(releaseStripEnv("win32")).toEqual({});
		expect(releaseStripEnv("linux")).toEqual({});
	});
});

/** Bytes of a Mach-O file's export trie, whichever load command holds it. */
function exportTrieBytes(file: string): number {
	const commands = execFileSync("/usr/bin/otool", ["-l", file], { encoding: "utf8" });
	const size =
		/^\s*export_size (\d+)$/m.exec(commands) ??
		/cmd LC_DYLD_EXPORTS_TRIE\n(?:.*\n){0,2}?\s*datasize (\d+)/.exec(commands);
	if (!size) throw new Error(`no export trie in ${file}`);
	return Number(size[1]);
}

describe("releaseLinkEnv", () => {
	it("exports only `_main` from the release executables on macOS, and hands no option to another linker", () => {
		expect(releaseLinkEnv("darwin")).toEqual({ MOMO_BIN_LINK_ARGS: "-Wl,-exported_symbol,_main" });
		// MSVC's link.exe only warns on a `-Wl,` option it does not know, so a leak would build silently.
		expect(releaseLinkEnv("win32")).toEqual({});
		expect(releaseLinkEnv("linux")).toEqual({});
	});

	it.runIf(process.platform === "darwin")(
		"leaves a stripped executable no dead export trie, and it still verifies and runs",
		() => {
			const dir = folder();
			const source = path.join(dir, "many.c");
			const globals = Array.from({ length: 2000 }, (_, i) => `int exported_${i}(int x) { return x + ${i}; }`);
			fs.writeFileSync(
				source,
				`#include <stdio.h>\n${globals.join("\n")}\nint main(void) { printf("%d\\n", exported_7(1)); return 0; }\n`,
			);
			const plain = path.join(dir, "plain");
			const linked = path.join(dir, "linked");
			execFileSync("/usr/bin/cc", ["-O0", "-o", plain, source]);
			execFileSync("/usr/bin/cc", [
				"-O0",
				...releaseLinkEnv("darwin").MOMO_BIN_LINK_ARGS.split(" "),
				"-o",
				linked,
				source,
			]);
			for (const file of [plain, linked]) expect(stripMachO(file, { log: () => {} }).stripped).toBe(true);
			// Apple's strip unlinks the trie's root and keeps its bytes: what v0.18.1's momo-core carried 40.4 MiB of.
			expect(exportTrieBytes(plain)).toBeGreaterThan(10_000);
			expect(exportTrieBytes(linked)).toBeLessThan(64);
			execFileSync("/usr/bin/codesign", ["--verify", linked]);
			expect(execFileSync(linked, { encoding: "utf8" })).toBe("8\n");
		},
		60_000,
	);
});

describe("stripMachO", () => {
	it("leaves a file alone off macOS", () => {
		const file = path.join(folder(), "bin");
		fs.writeFileSync(file, "not touched");
		expect(stripMachO(file, { platform: "win32" })).toMatchObject({ stripped: false, reason: "not macOS" });
		expect(fs.readFileSync(file, "utf8")).toBe("not touched");
	});

	it.runIf(process.platform === "darwin")("keeps a file that is not Mach-O as it is (strip only warns on it)", () => {
		const dir = folder();
		const file = path.join(dir, "bin");
		fs.writeFileSync(file, "not a Mach-O file");
		const lines: string[] = [];
		const result = stripMachO(file, { log: line => lines.push(line) });
		expect(result.stripped).toBe(false);
		expect(result.reason).toBe("not a Mach-O file");
		expect(fs.readFileSync(file, "utf8")).toBe("not a Mach-O file");
		expect(lines.join("\n")).toContain("kept");
		expect(fs.readdirSync(dir)).toEqual(["bin"]);
	});

	it.runIf(process.platform === "darwin")(
		"strips a linked binary, which still verifies and runs",
		() => {
			const dir = folder();
			const source = path.join(dir, "hello.c");
			const file = path.join(dir, "hello");
			fs.writeFileSync(
				source,
				'#include <stdio.h>\nstatic int helper(int x) { return x + 1; }\nint exported_symbol(int x) { return helper(x); }\nint main(void) { printf("hello %d\\n", exported_symbol(1)); return 0; }\n',
			);
			execFileSync("/usr/bin/cc", ["-O0", "-o", file, source]);
			const symbolsBefore = execFileSync("/usr/bin/nm", [file], { encoding: "utf8" });
			expect(symbolsBefore).toContain("_exported_symbol");
			const result = stripMachO(file, { log: () => {} });
			expect(result.stripped).toBe(true);
			expect(result.after).toBeLessThan(result.before);
			// The global symbol goes too (strip -x would keep it): a Rust executable's globals are most of its size.
			expect(execFileSync("/usr/bin/nm", [file], { encoding: "utf8" })).not.toContain("_exported_symbol");
			execFileSync("/usr/bin/codesign", ["--verify", file]);
			expect(execFileSync(file, { encoding: "utf8" })).toBe("hello 2\n");
			expect(fs.readdirSync(dir).sort()).toEqual(["hello", "hello.c"]);
		},
		60_000,
	);
});
