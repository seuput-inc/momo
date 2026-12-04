import { mkdirSync, mkdtempSync, realpathSync, rmSync, symlinkSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, describe, expect, it } from "vitest";
import { canonicalCwd } from "./canonical-cwd";

const platform = Object.getOwnPropertyDescriptor(process, "platform");
afterEach(() => {
	if (platform) Object.defineProperty(process, "platform", platform);
});

describe("canonicalCwd", () => {
	it.skipIf(process.platform === "win32")(
		"resolves a folder named through a symlink and keeps a missing folder or a broken link as given",
		() => {
			const root = realpathSync(mkdtempSync(join(tmpdir(), "momo-canonical-")));
			try {
				const real = join(root, "real");
				mkdirSync(real);
				symlinkSync(real, join(root, "link"));
				symlinkSync(join(root, "nowhere"), join(root, "broken"));
				expect(canonicalCwd(join(root, "link"))).toBe(real);
				expect(canonicalCwd(join(root, "broken"))).toBe(join(root, "broken"));
				expect(canonicalCwd("/gone/never-made")).toBe("/gone/never-made");
			} finally {
				rmSync(root, { recursive: true, force: true });
			}
		},
	);

	it("keeps a Windows spelling as given", () => {
		Object.defineProperty(process, "platform", { ...platform, value: "win32" });
		expect(canonicalCwd("C:\\Users\\kim\\PROJ~1")).toBe("C:\\Users\\kim\\PROJ~1");
		expect(canonicalCwd("\\\\?\\C:\\work")).toBe("\\\\?\\C:\\work");
	});
});
