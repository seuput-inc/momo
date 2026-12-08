import { execFileSync } from "node:child_process";
import * as fs from "node:fs";
import * as os from "node:os";
import * as path from "node:path";
import { afterEach, describe, expect, it } from "vitest";
import { releaseStripEnv, stripMachO } from "./mac-strip";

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
