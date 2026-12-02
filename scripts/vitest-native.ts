// A unit test can import native clients without compiling Rust. Stage only when
// a test actually resolves a binary in this checkout (Cargo serializes builders).
import { execFileSync } from "node:child_process";
import { existsSync, writeFileSync } from "node:fs";
import { dirname, join, relative, resolve } from "node:path";
import { vi } from "vitest";
import { claimRunTemp } from "./run-temp";

vi.mock(import("../src/main/native-bin"), async importOriginal => {
	const native = await importOriginal();
	const root = resolve(import.meta.dirname, "..");
	// The CI install verified the binary hashes and source record before launching any workers.
	const verified = process.env.MOMO_TEST_NATIVE_CHECKOUT;
	if (verified && relative(root, verified) === "") return native;
	const checkout = dirname(native.nativeBinPath("momo"));
	const marker = join(claimRunTemp(), "native-staged");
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
