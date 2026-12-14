// A unit test can import native clients without compiling Rust. Join a build
// already started for this run or stage lazily on the first actual path lookup.
import { execFileSync } from "node:child_process";
import { existsSync, writeFileSync } from "node:fs";
import { dirname, join, relative, resolve } from "node:path";
import { expect, vi } from "vitest";
import { claimRunTemp } from "./run-temp";
import { needsNative, stagedNative, verifiedNative } from "./vitest-native-stage";

vi.mock(import("./tooling/native-bin"), async importOriginal => {
	const native = await importOriginal();
	const root = resolve(import.meta.dirname, "..");
	// The CI install verified the binary hashes and source record before launching any workers.
	if (verifiedNative(root)) return native;
	const temp = claimRunTemp();
	// Pure imports (e.g. parseOmpVersion) also reach this mock. They can run
	// during compilation. Only park a worker that will use the binary.
	const file = expect.getState().testPath;
	if ((!file || needsNative(relative(root, file).replaceAll("\\", "/"), false)) && (await stagedNative(temp)))
		return native;
	const checkout = dirname(native.nativeBinPath("momo"));
	const marker = join(temp, "native-staged");
	return {
		...native,
		nativeBinPath(name: Parameters<typeof native.nativeBinPath>[0]) {
			const bin = native.nativeBinPath(name);
			if (dirname(bin) === checkout && !existsSync(marker)) {
				execFileSync("bun", ["scripts/build-native.ts", "--ensure"], { cwd: root });
				writeFileSync(marker, "");
			}
			return bin;
		},
	};
});
