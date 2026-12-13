import { execFileSync } from "node:child_process";
import { copyFileSync, mkdirSync, mkdtempSync, readFileSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { expect, it } from "vitest";
import { bunBin } from "../test-bun";

it("keeps stock-lane @code ranges aligned with the Rust functions", () => {
	const cwd = mkdtempSync(join(tmpdir(), "stock-lane-tags-"));
	const spec = "formal/stock-lane/tla/StockLane.tla";
	try {
		for (const file of [spec, "native/momo/crates/services/src/stock/mod.rs"]) {
			mkdirSync(join(cwd, dirname(file)), { recursive: true });
			copyFileSync(file, join(cwd, file));
		}
		const result = execFileSync(bunBin(), [resolve("formal/stock-lane/retag.ts")], { cwd, encoding: "utf8" });
		expect(result).toMatch(/^[1-9]\d* tags/);
		expect(readFileSync(join(cwd, spec), "utf8")).toEqual(readFileSync(spec, "utf8"));
	} finally {
		rmSync(cwd, { recursive: true, force: true });
	}
});
