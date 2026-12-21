// bun scripts/bot-eval/run.ts [--extended] > report.json
import { spawnSync } from "node:child_process";
import { fileURLToPath } from "node:url";
import { bridgeScores } from "./bridge";
import { nativeScores, report, summary } from "./report";

const args = process.argv.slice(2);
if (args.some(arg => arg !== "--extended")) throw new Error("Usage: bun scripts/bot-eval/run.ts [--extended]");
const extended = args.includes("--extended");
const native = spawnSync(
	"cargo",
	[
		"test",
		"--locked",
		"--offline",
		"-q",
		"-p",
		"momo-agentctl",
		"--lib",
		"agentctl::trace::eval::offline_decisions",
		"--",
		"--exact",
		"--nocapture",
	],
	{
		cwd: fileURLToPath(new URL("../../native/momo/", import.meta.url)),
		encoding: "utf8",
		stdio: ["ignore", "pipe", "inherit"],
	},
);
if (native.error) throw native.error;
const scores = { ...nativeScores(native.stdout), ...bridgeScores(extended) };
const result = report(scores);
if (native.status !== 0) result.passed = false;
console.log(JSON.stringify({ ...result, extended }, null, 2));
console.error(summary(result));
if (!result.passed) process.exitCode = 1;
