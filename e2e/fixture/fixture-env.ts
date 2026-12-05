import { existsSync, readFileSync } from "node:fs";
import { resolve } from "node:path";

// Only the fake omp reads its scenario. A real provider or a shell never inherits the app's test switches.
const file = process.env.MOMO_CONTROL_DIR && resolve(process.env.MOMO_CONTROL_DIR, "..", "fixture-omp.json");
export const fixtureEnv: NodeJS.ProcessEnv =
	file && existsSync(file) ? { ...process.env, ...JSON.parse(readFileSync(file, "utf8")) } : process.env;
