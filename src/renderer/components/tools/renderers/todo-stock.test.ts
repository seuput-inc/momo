/**
 * The todo card's phase numerals (TodoRenderer.tsx) against stock `romanNumeral` (pi-utils/src/format.ts, what
 * pi-coding-agent's `tools/details/todo` `formatPhaseDisplayName` numbers phases with since omp 19.6; before it,
 * `phaseRomanNumeral` there), which the renderer cannot import: both run in Bun over the same indexes.
 */
import { execFileSync } from "node:child_process";
import * as fs from "node:fs";
import * as os from "node:os";
import * as path from "node:path";
import { describe, expect, it } from "vitest";
import { bunBin } from "../../../../../scripts/test-bun";

const stockModules = path.join(os.homedir(), ".bun/install/global/node_modules");
const stockRoot = path.join(stockModules, "@oh-my-pi/pi-coding-agent");
const renderer = path.resolve("src/renderer/components/tools/renderers/TodoRenderer.tsx");

// Stock uses Bun/native modules, which cannot execute in Vitest's Node worker.
describe.skipIf(!fs.existsSync(stockRoot))("todo phase numerals against stock", () => {
	it("numbers phases exactly as stock's todo renderer", () => {
		const dir = fs.mkdtempSync(path.join(os.tmpdir(), "momo-stock-todo-"));
		try {
			fs.symlinkSync(stockModules, path.join(dir, "node_modules"), "junction");
			const script = `
import assert from "node:assert/strict";
import * as utils from "@oh-my-pi/pi-utils";
import { phaseRomanNumeral } from ${JSON.stringify(renderer)};
const stock = utils.romanNumeral ?? (await import("@oh-my-pi/pi-coding-agent/tools/details/todo")).phaseRomanNumeral;
for (let index = -2; index <= 4000; index++) assert.equal(phaseRomanNumeral(index), stock(index), String(index));
console.log("stock todo assertions passed");
`;
			fs.writeFileSync(path.join(dir, "check.ts"), script);
			expect(
				execFileSync(bunBin(), [path.join(dir, "check.ts")], {
					encoding: "utf8",
					env: { ...process.env, PI_CODING_AGENT_DIR: dir },
					timeout: 30_000,
				}),
			).toContain("stock todo assertions passed");
		} finally {
			fs.rmSync(dir, { recursive: true, force: true });
		}
	});
});
