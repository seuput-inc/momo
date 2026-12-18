/** Stock's dashboard, live ingest and database API run in the user's Bun. The core owns the HTTP front and paging. */
import { timingSafeEqual } from "node:crypto";
import { once } from "node:events";
import { createInterface } from "node:readline";
import { ompModuleFile } from "./omp-package";

let stopServing = () => {};
const shutdown = () => {
	stopServing();
	process.exit(0);
};
process.on("SIGINT", shutdown);
process.on("SIGTERM", shutdown);
// The app holds our stdin pipe open for its whole life. When it goes away
// without a clean quit (crash, force-kill, an app swap), the pipe closes and
// this server must not outlive it as an orphan, even while it is still
// starting: a start that never finishes would otherwise keep it forever.
process.stdin.on("end", shutdown);
process.stdin.on("close", shutdown);
// Only the core writes this pipe. Read the per-launch credential before binding any port.
const input = createInterface({ input: process.stdin });
const [bearer] = await once(input, "line");
if (!/^Bearer [a-f0-9]{64}$/.test(bearer)) throw new Error("Missing stats credential");
const expected = Buffer.from(bearer);

// Runtime-selected: the modules live in whichever omp install the GUI resolved.
const { handleApi } = await import(ompModuleFile("omp-stats/server"));
const { setStatsJudgeProvider } = await import(ompModuleFile("omp-stats/frustration"));
const statsDb = await import(ompModuleFile("omp-stats/db"));
const { getTimeRangeConfig } = await import(ompModuleFile("omp-stats/aggregator"));
const { statsLive } = await import(ompModuleFile("omp-stats/live"));
const cwd = process.cwd();
// The judge's module is pi-coding-agent's agent graph (~84 of the host's ~142 MB footprint, ~220 ms of its ~310 ms
// start; omp 18.14.0, macOS): stock asks for the judge only on a `/api/frustration/*` estimate or run, so it loads then.
setStatsJudgeProvider(async () => {
	const { openStandaloneJudge } = await import(ompModuleFile("pi-coding-agent/judgment/standalone"));
	return (await openStandaloneJudge(cwd, "stats_frustration")).judge;
});

// Stock's startServer binds its own unauthenticated socket. Use its API handler behind our guard instead.
const upstream = Bun.serve({
	hostname: "127.0.0.1",
	port: 0,
	development: false,
	fetch(req, server) {
		const host = `127.0.0.1:${server.port}`;
		const origin = req.headers.get("origin");
		if (req.headers.get("host") !== host || (origin !== null && origin !== `http://${host}`)) {
			return new Response(null, { status: 403 });
		}
		const given = Buffer.from(req.headers.get("authorization") ?? "");
		if (given.length !== expected.length || !timingSafeEqual(given, expected)) {
			return new Response(null, { status: 401 });
		}
		return handleApi(req);
	},
	error() {
		return new Response(null, { status: 500 });
	},
});
statsLive().start();

// Only the core owns stdin. Never take a statement from the HTTP request.
interface PageRead {
	range: string;
	until: number;
	limit: number;
	cursor: [number, number, number | null, number, string, number] | null;
	maxSql: string;
	countSql: string;
	idsSql: string;
}

interface BotRead {
	botSql: string;
	sessions: string[];
	since: number;
	until: number;
}

async function records(p: PageRead | BotRead) {
	const db = await statsDb.initDb();
	if ("botSql" in p) {
		return db.prepare(p.botSql).all(JSON.stringify(p.sessions), p.since, p.until);
	}
	const cutoff = p.cursor ? p.cursor[2] : getTimeRangeConfig(p.range).cutoff;
	const maxId = p.cursor ? p.cursor[5] : db.prepare(p.maxSql).get().id;
	const bounds = [p.until, maxId, cutoff];
	const total = db.prepare(p.countSql).get(...bounds).count;
	if (p.cursor) bounds.push(p.cursor[0], p.cursor[1]);
	const ids = db.prepare(p.idsSql).all(...bounds, p.limit + 1);
	const more = ids.length > p.limit;
	if (more) ids.pop();
	// Stock keeps its row-to-MessageStats mapping private.
	return { rows: ids.map(({ id }: { id: number }) => statsDb.getMessageById(id)), total, more, cutoff, maxId };
}

stopServing = () => statsDb.closeDb();
input.on("line", async line => {
	try {
		process.stdout.write(`momo-stats ${JSON.stringify(await records(JSON.parse(line)))}\n`);
	} catch {
		process.stdout.write("momo-stats null\n");
	}
});
console.log(`momo-stats-ready http://127.0.0.1:${upstream.port}`);
