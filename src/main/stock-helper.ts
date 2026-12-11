/**
 * Main-side stock operations without a tab (session scans, model validation, terminals, extension updates) run in Bun
 * workers on the user's omp (`resources/gui-bridge/stock-helper/host.ts`). The core process starts and supervises them
 * (`native/momo/crates/services/src/stock`): which worker a method runs in, each request's timeout and withdrawal, the
 * stock worker that hung, the extensions worker's idle exit, the worker that outlived a reinstall of omp. This file
 * binds the desktop resources and shares the profile-aware resolver until setup reports the installed omp.
 */
import { resolve } from "node:path";
import { CoreError, core } from "./core/process";
import { OmpUnavailableError, ompAvailability, refuseWithoutOmp } from "./omp-availability";
import { installedOmpForProfile } from "./omp-runtime";
import { tookStep } from "./slow-steps";

/** How long one request may wait (queued behind others included) before only that request fails. */
const REQUEST_TIMEOUT_MS = 30_000;

/** The core fails a request at its timeout; main's own bound on the core's answer sits this far behind it. */
const CORE_ANSWER_SLACK_MS = 10_000;

/** The workers the core runs: `terminal.*`/`pty.*` → terminals, `extensions.*` → extensions, everything else → stock. */
export type HelperWorker = "stock" | "terminals" | "extensions";

/** Per-request options; `timeoutMs` replaces the 30 s default for calls that legitimately run long. */
export interface StockHelperRequestOptions {
	/** For sessions.owned, ask the core for the open decision or the delay until a fresh probe. */
	pollStartedMs?: number;
	timeoutMs?: number;
}

/** How a worker starts. */
export interface WorkerLaunch {
	bin: string;
	args: string[];
	env: NodeJS.ProcessEnv;
}

export interface StockHelperOptions {
	requestTimeoutMs?: number;
	/** Test seam: the one worker every method of this helper runs in; production routes by method. */
	worker?: HelperWorker;
	/** Test seam: how long past its timeout a stock request may stay unanswered before its worker is replaced. */
	recycleGraceMs?: number;
	/** Test seam: ends a worker this long after its last answer (0: never); default 60 s for extensions, others never. */
	idleExitMs?: number;
	/** Test seam: how a worker starts; production starts `stock-helper/host.ts` on the user's omp. */
	launch?: (worker: HelperWorker) => Promise<WorkerLaunch>;
}

/** How each live helper's workers start, by the name the core knows the helper under. */
type LaunchAnswer =
	| { start: WorkerLaunch }
	| { installed: { bin: string; bridgeDir: string; env: Record<string, string> } };
const launchers = new Map<string, (worker: HelperWorker) => Promise<LaunchAnswer>>();
let hosts = 0;
let answering = false;

/** Answers the core whenever it needs a worker started; subscribed once, across every core this app starts. */
function answerLaunches(): void {
	if (answering) return;
	answering = true;
	core().on("stock.launch", (data, _bin, generation) => {
		const { host, worker, launch } = data as { host: string; worker: HelperWorker; launch: number };
		const started = launchers.get(host)?.(worker) ?? Promise.reject(new Error("Stock helper stopped"));
		void started
			.then(
				answer => answer,
				(error: unknown) => ({
					error: {
						message: error instanceof Error ? error.message : String(error),
						unavailable: error instanceof OmpUnavailableError,
					},
				}),
			)
			.then(how => core().call("stock.launched", { host, worker, launch, ...how }, { generation }))
			// A core that ended meanwhile failed the requests that waited on this start.
			.catch(() => {});
	});
}

// Before machine setup has detected omp, share the first tab's resolution (path only for CLI-only profiles).
async function installedWorker(bridgeDir: string): Promise<LaunchAnswer> {
	if (ompAvailability() === "missing") throw refuseWithoutOmp("omp is not installed yet");
	const omp = await installedOmpForProfile();
	if (!omp.ok) throw new OmpUnavailableError(omp.error);
	return { installed: { bin: omp.runtime.bin, bridgeDir, env: core().envSinceStart() } };
}

/** One set of lazy workers in the core. They keep stock caches warm without agent boots or per-refresh process
 * launches, and end with the core, which ends with the app. */
export class StockHelper {
	readonly #host: string;
	readonly #requestTimeoutMs: number;
	readonly #tuning: Pick<StockHelperOptions, "worker" | "recycleGraceMs" | "idleExitMs">;
	#stopped = false;

	constructor(bridgeDir: string, options: StockHelperOptions = {}, host = `${process.pid}-${++hosts}`) {
		this.#host = host;
		const { requestTimeoutMs, launch, ...tuning } = options;
		this.#requestTimeoutMs = requestTimeoutMs ?? REQUEST_TIMEOUT_MS;
		this.#tuning = tuning;
		launchers.set(
			this.#host,
			launch ? async worker => ({ start: await launch(worker) }) : () => installedWorker(bridgeDir),
		);
		answerLaunches();
	}

	/** The name the core knows this helper's lanes under (`stock.request`'s `host`). */
	get host(): string {
		return this.#host;
	}

	async request<T>(method: string, params: unknown, options: StockHelperRequestOptions = {}): Promise<T> {
		if (this.#stopped) throw new Error("Stock helper stopped");
		const timeoutMs = options.timeoutMs ?? this.#requestTimeoutMs;
		// JSON travels in the frame's bytes. No bytes is JavaScript's `undefined`.
		const text: string | undefined = JSON.stringify(params);
		const started = performance.now();
		try {
			const { bin } = await core().call(
				"stock.request",
				{ host: this.#host, method, timeoutMs, tuning: this.#tuning, pollStartedMs: options.pollStartedMs },
				{ bin: text === undefined ? undefined : Buffer.from(text), timeoutMs: timeoutMs + CORE_ANSWER_SLACK_MS },
			);
			return (bin ? JSON.parse(Buffer.from(bin.buffer, bin.byteOffset, bin.byteLength).toString()) : undefined) as T;
		} catch (error) {
			// The helper's own failures are plain errors with its message, as its callers read them; a failure of the
			// core itself stays a `CoreError`.
			if (!(error instanceof CoreError)) throw error;
			if (error.code === "omp_unavailable") throw refuseWithoutOmp(error.message);
			throw error.code.startsWith("stock_") ? new Error(error.message) : error;
		} finally {
			tookStep("stock", method, performance.now() - started);
		}
	}

	/** Ends the workers; resolves once their processes are gone (an omp update must not replace files a live worker
	 * still reads), or 5 s later. */
	stop(): Promise<void> {
		this.#stopped = true;
		launchers.delete(this.#host);
		return stopHost(this.#host);
	}
}

function stopHost(host: string): Promise<void> {
	const generation = core().generation;
	if (!generation) return Promise.resolve();
	return core()
		.call("stock.stop", { host }, { generation })
		.then(
			() => {},
			() => {},
		);
}

let bridgeDirectory = resolve("resources/gui-bridge");
let helper: StockHelper | null = null;
function desktop(): StockHelper {
	helper ??= new StockHelper(bridgeDirectory, {}, "desktop");
	return helper;
}
let boundGeneration = 0;
let followsCore = false;

function appHelper(): StockHelper {
	const app = desktop();
	const rpc = core();
	if (!boundGeneration || boundGeneration !== rpc.generation) {
		// The core binds in frame order, before the request that uses the name.
		const binding = rpc.call("stock.bind", {
			bridgeDir: bridgeDirectory,
			env: rpc.envSinceStart(),
		});
		const generation = rpc.generation;
		boundGeneration = generation;
		void binding.catch(() => {
			if (boundGeneration === generation) boundGeneration = 0;
		});
	}
	return app;
}

/** Configure the packaged resources path before the first main-side request. */
export function configureStockHelper(bridgeDir: string): void {
	if (bridgeDirectory !== bridgeDir) {
		void helper?.stop();
		helper = null;
		boundGeneration = 0;
		bridgeDirectory = bridgeDir;
	}
	if (!followsCore) {
		followsCore = true;
		core().on("ready", (_data, _bin, generation) => {
			if (core().generation === generation) appHelper();
		});
	}
	// A configured desktop can receive the first pre-detection launch, even when a native MCP hold starts the core.
	// Subscribing here starts neither the core nor a worker.
	if (core().generation) appHelper();
	else desktop();
}

export function stockHelperRequest<T>(
	method: string,
	params: unknown = {},
	options: StockHelperRequestOptions = {},
): Promise<T> {
	// Machine setup has omp missing or installing: no worker starts on a half-installed or absent omp.
	if (ompAvailability() === "missing") return Promise.reject(refuseWithoutOmp("omp is not installed yet"));
	return appHelper().request<T>(method, params, options);
}

/**
 * The default helper's name in the core, for the core's own requests to its stock worker (`upkeep`/`care` ask the
 * worker for prompt facts without crossing main). The core replaces the lanes behind this name on a stop.
 */
export function stockHelperHost(): string {
	return appHelper().host;
}

/** Ends every worker (an omp update, app quit); the next request starts them again. */
export function stopStockHelper(): Promise<void> {
	return helper ? stopHost(helper.host) : Promise.resolve();
}
