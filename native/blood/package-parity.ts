import { deepStrictEqual, strictEqual } from "node:assert";
import { mkdirSync, mkdtempSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { executableOf, resourcesOf } from "../../scripts/verify-no-node";
import { packageLayout } from "./package-layout";

const cli = process.argv[2];
if (!cli) throw new Error("Expected a trusted Momo CLI path");
let count = 0;
const scratch = process.env.MOMO_SCRATCH_DIR;
if (!scratch) throw new Error("Set MOMO_SCRATCH_DIR to a disposable directory");
const root = mkdtempSync(join(scratch, "package-fixtures-"));
for (const prefix of ["Momo", "한글 이름", "Test.2", "📦"]) {
	for (const [i, suffix] of ["", ".app", ".APP", ".ApP", ".app-copy", ".exe"].entries()) {
		for (const state of ["missing", "empty", "mac", "win", "both", "file"]) {
			const app = join(root, state, String(i), prefix + suffix);
			if (state !== "missing") mkdirSync(app, { recursive: true });
			if (state === "mac" || state === "both") mkdirSync(join(app, "Contents", "Resources"), { recursive: true });
			if (state === "win" || state === "both") mkdirSync(join(app, "resources"), { recursive: true });
			if (state === "file") {
				mkdirSync(join(app, "Contents"));
				writeFileSync(join(app, "Contents", "Resources"), "");
			}
			deepStrictEqual(packageLayout(cli, app), { resources: resourcesOf(app), executable: executableOf(app) });
			count++;
		}
	}
}
strictEqual(count, 144);
console.log(`package layout matched ${count} cases`);
