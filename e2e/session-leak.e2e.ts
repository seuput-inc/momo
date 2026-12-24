import * as fs from "node:fs/promises";
import * as os from "node:os";
import * as path from "node:path";
import { type CDPSession, chromium, expect, type Page, test } from "@playwright/test";
import { createServer } from "vite";
import { freePort } from "./fixture/test-ports";
import { closeBrowser } from "./harness";

// Opt-in: what a page still holds after sessions were opened, switched through and closed, round after round, with
// other sessions each round (src/renderer/dev-harness/fixture-switch.ts), on production React.
//   NODE_ENV=production MOMO_LEAK_SUBJECTS=before=<checkout>,after=<checkout> playwright test session-leak
// Every round prints the collected heap, DOM nodes, listeners and which collections still name a closed session.
const subjects = (process.env.MOMO_LEAK_SUBJECTS ?? "")
	.split(",")
	.filter(Boolean)
	.map(entry => ({ name: entry.slice(0, entry.indexOf("=")), dir: entry.slice(entry.indexOf("=") + 1) }));
const ROUNDS = Number(process.env.MOMO_LEAK_ROUNDS ?? 5);
/** A folder for heap snapshots of the fourth and the last round, to name what still grows between them. */
const SNAPSHOTS = process.env.MOMO_LEAK_SNAPSHOTS;
const SESSIONS = Number(process.env.MOMO_LEAK_SESSIONS ?? 20);

/** Collections (and plain objects) of the page with an entry that names a session of this audit. */
async function holders(cdp: CDPSession): Promise<{ names: number; where: string[] }> {
	const where: string[] = [];
	let names = 0;
	for (const type of ["Map", "Set", "Object"]) {
		const proto = await cdp.send("Runtime.evaluate", { expression: `${type}.prototype`, objectGroup: "leak" });
		const found = await cdp.send("Runtime.queryObjects", {
			prototypeObjectId: proto.result.objectId as string,
			objectGroup: "leak",
		});
		const answer = await cdp.send("Runtime.callFunctionOn", {
			objectId: found.objects.objectId,
			returnByValue: true,
			functionDeclaration: `function() {
				const out = [];
				for (const held of this) {
					if (${type === "Object"} && Object.getPrototypeOf(held) !== Object.prototype) continue;
					let keys;
					try { keys = held instanceof Map ? [...held.keys()] : held instanceof Set ? [...held] : Object.keys(held); }
					catch { continue; }
					const own = keys.filter(key => typeof key === "string" && key.includes("leak-"));
					if (own.length) out.push([own.length, keys.length, JSON.stringify(own[0]).slice(0, 90) + " = " + (held instanceof Set ? "" : String(JSON.stringify(held instanceof Map ? held.get(own[0]) : held[own[0]])).slice(0, 90))]);
				}
				return out.sort((a, b) => b[0] - a[0]);
			}`,
		});
		for (const [own, size, key] of answer.result.value as [number, number, string][]) {
			names += own;
			where.push(`${type}(${size}) ${own}x ${key}`);
		}
	}
	await cdp.send("Runtime.releaseObjectGroup", { objectGroup: "leak" });
	return { names, where };
}

async function reading(page: Page, cdp: CDPSession) {
	// Longer than the snapshot writes' quiet moment and the stored tails' keep.
	await page.waitForTimeout(12_000);
	// The harness's own log of every call would be measured as growth of the page.
	await page.evaluate(() => {
		const harness = (window as unknown as { __harness?: { calls: unknown[] } }).__harness;
		if (harness) harness.calls.length = 0;
	});
	for (let i = 0; i < 3; i++) await cdp.send("HeapProfiler.collectGarbage");
	const { metrics } = await cdp.send("Performance.getMetrics");
	const of = (name: string) => metrics.find(metric => metric.name === name)?.value ?? 0;
	return {
		heapMb: Math.round((of("JSHeapUsedSize") / 1048576) * 10) / 10,
		nodes: of("Nodes"),
		listeners: of("JSEventListeners"),
		...(await holders(cdp)),
	};
}

async function snapshot(cdp: CDPSession, file: string): Promise<void> {
	const chunks: string[] = [];
	const add = ({ chunk }: { chunk: string }) => void chunks.push(chunk);
	cdp.on("HeapProfiler.addHeapSnapshotChunk", add);
	await cdp.send("HeapProfiler.takeHeapSnapshot", { reportProgress: false });
	cdp.off("HeapProfiler.addHeapSnapshotChunk", add);
	await fs.writeFile(file, chunks.join(""));
}

test.describe.configure({ mode: "parallel" });
for (const subject of subjects.length > 0 ? subjects : [{ name: "none", dir: "" }])
	test(`closed sessions leave the page as they found it: ${subject.name}`, async () => {
		test.skip(subject.dir === "", "Explicit local memory audit");
		test.setTimeout(900_000);
		const cacheDir = await fs.mkdtemp(path.join(os.tmpdir(), "momo-leak-vite-"));
		const server = await createServer({
			configFile: path.join(subject.dir, "vite.harness.config.ts"),
			mode: "production",
			cacheDir,
			server: {
				host: "127.0.0.1",
				port: await freePort(),
				strictPort: true,
				hmr: false,
				watch: null,
				fs: { strict: false },
			},
			logLevel: "error",
		});
		await server.listen();
		const browser = await chromium.launch();
		try {
			const page = await browser.newPage({ viewport: { width: 1440, height: 900 } });
			await page.goto(`${server.resolvedUrls?.local[0]}harness.html?switch=2&rows=300&boot=60&open=2&tail=8`);
			await expect(page.locator("[data-transcript-kind]").first()).toBeVisible({ timeout: 60_000 });
			await page.waitForTimeout(3000);
			const cdp = await page.context().newCDPSession(page);
			await cdp.send("Performance.enable");
			await cdp.send("HeapProfiler.enable");
			let warm: Awaited<ReturnType<typeof reading>> | undefined;
			for (let round = 0; round <= ROUNDS; round++) {
				if (round > 0)
					await page.evaluate(
						async ({ round, count }) => {
							const tabs = window.__stores?.tabs as unknown as {
								getState(): {
									tabs: { id: string }[];
									switchTab(id: string): Promise<void>;
									openTab(args: { sessionPath: string; kind: string }): Promise<unknown>;
									closeTab(id: string): Promise<void>;
								};
							};
							const wait = (ms: number) => new Promise(resolve => setTimeout(resolve, ms));
							const ids = Array.from({ length: count }, (_, i) => `leak-${round}-${i}`);
							for (const id of ids) {
								await tabs
									.getState()
									.openTab({ sessionPath: `-Users-dev-projects-momo/${id}.jsonl`, kind: "agent" });
								await wait(200);
							}
							// Twice through all of them, then closed one by one.
							for (const id of [...ids, ...ids]) {
								await tabs.getState().switchTab(`opened-${id}`);
								await wait(40);
							}
							await wait(3000);
							for (const id of ids) await tabs.getState().closeTab(`opened-${id}`);
							const left = tabs.getState().tabs.filter(tab => tab.id.startsWith("opened-"));
							if (left.length) throw new Error(`${left.length} tabs stayed`);
						},
						{ round, count: SESSIONS },
					);
				const now = await reading(page, cdp);
				console.log(
					JSON.stringify({ subject: subject.name, round, closed: round * SESSIONS, ...now, where: undefined }),
				);
				// The second round has every module loaded and every bounded cache in use.
				if (round === 2) warm = now;
				if (warm) {
					expect(now.nodes, "DOM nodes").toBeLessThanOrEqual(warm.nodes + 200);
					expect(now.listeners, "listeners").toBeLessThanOrEqual(warm.listeners + 20);
					expect(now.heapMb, "heap").toBeLessThanOrEqual(warm.heapMb + 2);
				}
				if (SNAPSHOTS && (round === 4 || round === ROUNDS))
					await snapshot(cdp, path.join(SNAPSHOTS, `${subject.name}-${round}.heapsnapshot`));
				if (round === ROUNDS) console.log(now.where.slice(0, 60).join("\n"));
			}
		} finally {
			await closeBrowser(browser);
			await server.close();
		}
	});
