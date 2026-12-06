import * as path from "node:path";
import { getSystemErrorMap } from "node:util";
import type { UpdateAccess, UpdateStatus, UpdateTokenSource } from "../shared/ipc-types";

/**
 * `/Applications/momo.app` from `/Applications/momo.app/Contents/MacOS/momo`; undefined outside a bundle.
 * macOS paths only, so POSIX path rules on every platform the tests run on.
 */
export function macBundlePath(execPath: string): string | undefined {
	const macOsDir = path.posix.dirname(execPath);
	const bundle = path.posix.dirname(path.posix.dirname(macOsDir));
	return bundle.endsWith(".app") && path.posix.basename(macOsDir) === "MacOS" ? bundle : undefined;
}

/**
 * A bundle the app may replace itself: not on a mounted disk image (read-only)
 * and not App Translocation's randomized read-only copy of a quarantined app.
 * Writability is checked separately against the real filesystem.
 */
export function isSwappableBundleLocation(bundlePath: string): boolean {
	return !bundlePath.startsWith("/Volumes/") && !bundlePath.includes("/AppTranslocation/");
}

/** Why a DMG could not be staged; updater.ts maps it to user-facing copy. */
export class StageBundleError extends Error {
	readonly reason: "mount" | "missing" | "copy" | "verify" | "compatibility" | "malformed";

	constructor(reason: StageBundleError["reason"], message: string) {
		super(message);
		this.name = "StageBundleError";
		this.reason = reason;
	}
}

export interface StageBundleRequest {
	dmgPath: string;
	version: string;
	ownBundle: string;
}

interface StageFailure {
	message: string;
	reason?: StageBundleError["reason"];
	errno?: number;
	errors?: StageFailure[];
}

export type StageBundleReply = { staged: string } | { error: StageFailure };

function stageError(failure: StageFailure): Error {
	if (failure.errors) return new AggregateError(failure.errors.map(stageError), failure.message);
	if (failure.errno !== undefined) {
		const [code, description] = getSystemErrorMap().get(failure.errno) ?? ["UNKNOWN", "unknown error"];
		return new Error(`${code}: ${description}, ${failure.message}`);
	}
	return failure.reason ? new StageBundleError(failure.reason, failure.message) : new Error(failure.message);
}

/** What the shell read from a local build's image (`app.inspectUpdateBundle`); null = the key is not there. */
export interface InspectedBundle {
	bundleId: string | null;
	version: string | null;
	minimumSystemVersion: string | null;
	archs: string[];
}

export type InspectBundleReply = { inspected: InspectedBundle } | { error: StageFailure };

/** Mounts a local build's image read-only and reads its bundle (nothing is staged); throws as staging does. */
export async function inspectBundleFromDmg(
	dmgPath: string,
	inspect: (request: { dmgPath: string }) => Promise<InspectBundleReply>,
): Promise<InspectedBundle> {
	const reply = await inspect({ dmgPath });
	if ("error" in reply) throw stageError(reply.error);
	return reply.inspected;
}

export async function stageBundleFromDmg(
	request: StageBundleRequest,
	stage: (request: StageBundleRequest) => Promise<StageBundleReply>,
): Promise<string> {
	const reply = await stage(request);
	if ("error" in reply) throw stageError(reply.error);
	return reply.staged;
}

/**
 * electron-updater may resolve without emitting an available/not-available
 * event (notably in unpackaged builds). Never leave the public state machine
 * stuck in `checking` after the request itself has finished.
 */
export function settleIncompleteUpdateCheck(
	status: UpdateStatus,
	manual: boolean,
	noResultMessage = "Couldn't check for updates.",
): UpdateStatus {
	if (status.state !== "checking") return status;
	return manual ? { state: "error", message: noResultMessage } : { state: "idle" };
}

/* ------------------------------------------- release access (token optional) */

export interface ResolvedUpdateToken {
	token: string;
	source: UpdateTokenSource;
}

/**
 * First usable token in precedence order (env → gh → stored). Lookups run
 * lazily so a token found in the environment never spawns `gh`.
 */
export async function firstUpdateToken(
	lookups: readonly (readonly [UpdateTokenSource, () => Promise<string | undefined> | string | undefined])[],
): Promise<ResolvedUpdateToken | undefined> {
	for (const [source, lookup] of lookups) {
		const token = (await lookup())?.trim();
		if (token) return { token, source };
	}
	return undefined;
}

/**
 * `GET /repos/{owner}/{repo}` status → access. GitHub answers 404 (not 403)
 * for a private repo the caller cannot see, so both mean "no access". A 403
 * with `rateLimited` (`x-ratelimit-remaining: 0`) is the hourly limit, which
 * says nothing about access and reads as a network-class failure.
 */
export function classifyRepoAccess(status: number, rateLimited = false): UpdateAccess {
	if (status >= 200 && status < 300) return "ok";
	if (status === 401) return "invalid";
	if (status === 403 && rateLimited) return "network";
	if (status === 403 || status === 404) return "denied";
	return "network";
}

/**
 * Status for a failed check once repo access is known. `message` is the
 * user-facing copy; `detail` (the raw updater error) rides along for the
 * banner's tooltip and Settings.
 */
export function settleFailedUpdateCheck(
	access: UpdateAccess,
	errorCode: string | undefined,
	message: string,
	currentVersion: string,
	manual: boolean,
	detail?: string,
): UpdateStatus {
	if (access === "invalid" || access === "denied" || access === "missing") {
		return { state: "auth-required", reason: access };
	}
	// Access is fine and GitHub has no release yet: nothing newer exists.
	if (access === "ok" && errorCode === "ERR_UPDATER_LATEST_VERSION_NOT_FOUND") {
		return { state: "not-available", version: currentVersion };
	}
	return detail && detail !== message
		? { state: "error", message, detail, showInBanner: manual }
		: { state: "error", message, showInBanner: manual };
}

/* -------------------------------------------------------- installer transfer */

/**
 * At most one installer transfer at a time: a second one would append to the
 * same `.partial` and fail the SHA-512 check. `start` hands back the transfer
 * already running instead of starting another.
 */
export class SingleTransfer {
	#running: Promise<void> | undefined;

	get running(): boolean {
		return this.#running !== undefined;
	}

	start(transfer: () => Promise<void>): Promise<void> {
		this.#running ??= transfer().finally(() => {
			this.#running = undefined;
		});
		return this.#running;
	}
}
