/**
 * resources/gui-bridge/stats-host.ts exits when the app's stdin pipe closes, even while it is still starting.
 * Seen: 22 stats hosts left running for days with ppid 1, never listening, their stdin's other end gone: a
 * start that never finished had not yet attached the stdin shutdown.
 */
import { type ChildProcessWithoutNullStreams, spawn } from "node:child_process";
import { once } from "node:events";
import * as fs from "node:fs/promises";
import { get } from "node:http";
import * as os from "node:os";
import * as path from "node:path";
import { createInterface } from "node:readline";
import { afterEach, expect, it } from "vitest";

const tempDirs: string[] = [];
const children: ChildProcessWithoutNullStreams[] = [];
afterEach(async () => {
	for (const child of children.splice(0)) child.kill("SIGKILL");
	await Promise.all(tempDirs.splice(0).map(dir => fs.rm(dir, { recursive: true, force: true })));
});

async function fakePackage(root: string, name: string, exports: Record<string, string>, source: string) {
	const dir = path.join(root, "node_modules", "@oh-my-pi", name);
	await fs.mkdir(dir, { recursive: true });
	await fs.writeFile(
		path.join(dir, "package.json"),
		JSON.stringify({ name: `@oh-my-pi/${name}`, type: "module", exports }),
	);
	await fs.writeFile(path.join(dir, "index.ts"), source);
}

const authorization = `Bearer ${"a".repeat(64)}`;

async function launch(stock: string, credential = authorization) {
	const root = await fs.mkdtemp(path.join(os.tmpdir(), "momo-stats-host-"));
	tempDirs.push(root);
	await fs.writeFile(path.join(root, "package.json"), JSON.stringify({ name: "fake-agent" }));
	await fakePackage(
		root,
		"omp-stats",
		{
			".": "./index.ts",
			"./server": "./index.ts",
			"./frustration": "./index.ts",
			"./db": "./index.ts",
			"./aggregator": "./index.ts",
			"./live": "./index.ts",
		},
		`export function closeDb() {}
export function setStatsJudgeProvider() {}
export function getTimeRangeConfig() { return {}; }
export const statsLive = () => ({ start() {} });
${stock}`,
	);
	const child = spawn("bun", [path.resolve("resources/gui-bridge/stats-host.ts")], {
		stdio: ["pipe", "pipe", "pipe"],
		env: { ...process.env, OMP_PACKAGE_ROOT: root },
	});
	children.push(child);
	child.stdin.write(`${credential}\n`);
	child.stderr.resume();
	return child;
}

it("exits when stdin closes while stock's server never finishes starting", async () => {
	const child = await launch(`console.log("starting"); await new Promise(() => {});`);
	const lines = createInterface({ input: child.stdout });
	const [line] = await once(lines, "line");
	expect(line).toBe("starting");
	const exit = once(child, "exit");
	child.stdin.end();
	expect((await exit)[0]).toBe(0);
}, 30_000);

it("rejects an invalid startup credential before announcing a port", async () => {
	const child = await launch("", "Bearer ");
	const lines: string[] = [];
	createInterface({ input: child.stdout }).on("line", line => lines.push(line));
	const [code] = await once(child, "exit");
	expect(code).toBe(1);
	expect(lines).toEqual([]);
});

it("checks the worker's private bearer and local host and origin before invoking stock", async () => {
	const child = await launch(`
export const handleApi = () => Response.json({sessions: ["private"]});
export const startServer = (port, hostname) => Bun.serve({ port, hostname, fetch: handleApi });
export const formatStatsDashboardUrl = (host, port) => "http://" + host + ":" + port;
`);
	const lines = createInterface({ input: child.stdout });
	const [line] = await once(lines, "line");
	expect(line).toMatch(/^momo-stats-ready http:\/\/127\.0\.0\.1:\d+$/);
	const origin = line.split(" ")[1];
	const status = (headers: Record<string, string | string[]>) =>
		new Promise<number | undefined>((resolve, reject) => {
			get(`${origin}/api/sessions`, { headers, agent: false }, res => {
				res.resume();
				resolve(res.statusCode);
			}).on("error", reject);
		});
	expect(await status({})).toBe(401);
	expect(await status({ authorization: "Bearer wrong" })).toBe(401);
	expect(await status({ authorization: `Bearer ${"b".repeat(64)}` })).toBe(401);
	expect(await status({ authorization: [authorization, "Bearer wrong"] })).toBe(401);
	expect(await status({ authorization, host: "example.invalid" })).toBe(403);
	expect(await status({ authorization, origin: "http://example.invalid" })).toBe(403);
	expect(await status({ authorization })).toBe(200);
	expect(await status({ authorization, origin })).toBe(200);
	const exit = once(child, "exit");
	child.stdin.end();
	expect((await exit)[0]).toBe(0);
});
