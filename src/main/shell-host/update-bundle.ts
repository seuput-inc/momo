import * as path from "node:path";
import { getSystemErrorMap } from "node:util";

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
