/**
 * Windows: a lid close follows the power scheme's "lid close action". While work runs on AC, the active scheme's AC
 * value is set to 0 (do nothing) with `powercfg` (no admin needed) and the user's own value is put back when it
 * stops. The battery (DC) value is never touched, and a user who already chose "do nothing" is left alone. The value
 * changed is written to `markerFile` before the change, so a crash or kill is undone at the next launch.
 */

import { readFileSync, rmSync } from "node:fs";
import { writeFileAtomicSync } from "../atomic-file";
import { core } from "../core/process";
import type { LidBackend, LidHoldOutcome } from "./lid-awake";

/** `SUB_BUTTONS` and `LIDACTION` by GUID: the aliases are English only in some powercfg builds. */
const SUB_BUTTONS = "4f971e89-eebd-4455-a8de-9e59040e7347";
const LIDACTION = "5ca83367-6e45-459f-a27b-476b1d01c936";
const DO_NOTHING = 0;

export interface PowercfgRunner {
	/** `powercfg <args>`, its stdout; rejects on a non-zero exit. */
	run(args: readonly string[]): Promise<string>;
	runSync(args: readonly string[]): string;
}

export interface WindowsLidOptions {
	powercfg: PowercfgRunner;
	/** At least one battery (Win32_Battery): a desktop has no lid to close. */
	hasBattery: () => Promise<boolean>;
	markerFile: string;
	now: () => number;
}

/** What this process changed: the scheme and the AC value it had. */
export interface LidMarker {
	scheme: string;
	ac: number;
	at: number;
}

const GUID = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i;

/** The active scheme's GUID from `powercfg /getactivescheme`, read by the core (`keepAwake.lidScheme`). */
async function activeScheme(output: string): Promise<string> {
	return (await core().call<string>("keepAwake.lidScheme", { output })).result;
}

/** The AC value from `powercfg /query`, and that output as it reads while held (`keepAwake.lidAction`). */
async function lidAction(output: string): Promise<{ ac: number; idle: string }> {
	return (await core().call<{ ac: number; idle: string }>("keepAwake.lidAction", { output })).result;
}

const queryArgs = (scheme: string) => ["/query", scheme, SUB_BUTTONS, LIDACTION];

/** The commands that put `marker`'s value back. */
const restoreCommands = (marker: LidMarker): string[][] => [
	["/setacvalueindex", marker.scheme, SUB_BUTTONS, LIDACTION, String(marker.ac)],
	["/setactive", "SCHEME_CURRENT"],
];

/** Whether to put the value back, given the current query: not when the user changed it meanwhile (not "do nothing"). */
async function stillHeld(currentQuery: string): Promise<boolean> {
	return (await lidAction(currentQuery)).ac === DO_NOTHING;
}

export class WindowsLidBackend implements LidBackend {
	readonly name = "powercfg";
	readonly #options: WindowsLidOptions;
	/** The marker and its query's output as it reads while held: the quit restores only on that exact output. */
	#held: (LidMarker & { idle: string }) | undefined;

	constructor(options: WindowsLidOptions) {
		this.#options = options;
	}

	isLaptop(): Promise<boolean> {
		return this.#options.hasBattery();
	}

	async recover(): Promise<Record<string, unknown> | null> {
		const marker = this.#readMarker();
		if (!marker) return null;
		const { run } = this.#options.powercfg;
		const restored = await stillHeld(await run(queryArgs(marker.scheme)));
		if (restored) for (const command of restoreCommands(marker)) await run(command);
		this.#removeMarker();
		return { scheme: marker.scheme, ac: marker.ac, restored };
	}

	async hold(): Promise<LidHoldOutcome> {
		const { run } = this.#options.powercfg;
		// A restore that failed still owns the user's value: never read the 0 it left as theirs.
		if (this.#held) {
			await this.#apply(this.#held.scheme);
			return { changed: true, details: { scheme: this.#held.scheme, ac: this.#held.ac } };
		}
		const scheme = await activeScheme(await run(["/getactivescheme"]));
		const { ac, idle } = await lidAction(await run(queryArgs(scheme)));
		if (ac === DO_NOTHING) return { changed: false, details: { scheme, ac } };
		const marker: LidMarker = { scheme, ac, at: this.#options.now() };
		this.#writeMarker(marker);
		this.#held = { ...marker, idle };
		try {
			await this.#apply(scheme);
		} catch (error) {
			// Half a hold is undone now; if that fails too, the marker stays for release, quit or the next launch.
			await this.release().catch(() => {});
			throw error;
		}
		return { changed: true, details: { scheme, ac } };
	}

	/** Puts back the user's value. The marker stays until that succeeded, so a failure is retried, not forgotten. */
	async release(): Promise<void> {
		const marker = this.#held;
		if (!marker) return;
		const { run } = this.#options.powercfg;
		if (await stillHeld(await run(queryArgs(marker.scheme)))) {
			for (const command of restoreCommands(marker)) await run(command);
		}
		this.#restored(marker);
	}

	/**
	 * At quit, without the core: restores only when the query prints exactly what it printed while held. Any other
	 * output (the user changed a lid value meanwhile) keeps the marker, and the next launch's recover decides.
	 */
	releaseNow(): void {
		const marker = this.#held;
		if (!marker) return;
		const { runSync } = this.#options.powercfg;
		if (runSync(queryArgs(marker.scheme)) !== marker.idle) {
			this.#held = undefined;
			return;
		}
		for (const command of restoreCommands(marker)) runSync(command);
		this.#restored(marker);
	}

	async #apply(scheme: string): Promise<void> {
		const { run } = this.#options.powercfg;
		await run(["/setacvalueindex", scheme, SUB_BUTTONS, LIDACTION, String(DO_NOTHING)]);
		await run(["/setactive", "SCHEME_CURRENT"]);
	}

	#restored(marker: LidMarker & { idle: string }): void {
		if (this.#held !== marker) return;
		this.#held = undefined;
		this.#removeMarker();
	}

	#readMarker(): LidMarker | null {
		let text: string;
		try {
			text = readFileSync(this.#options.markerFile, "utf8");
		} catch {
			return null;
		}
		try {
			const value: unknown = JSON.parse(text);
			if (
				typeof value === "object" &&
				value !== null &&
				"scheme" in value &&
				typeof value.scheme === "string" &&
				GUID.test(value.scheme) &&
				"ac" in value &&
				typeof value.ac === "number" &&
				Number.isInteger(value.ac) &&
				value.ac >= 0
			) {
				return {
					scheme: value.scheme,
					ac: value.ac,
					at: "at" in value && typeof value.at === "number" ? value.at : 0,
				};
			}
		} catch {}
		// Unreadable: nothing to restore from; never guess a value.
		this.#removeMarker();
		return null;
	}

	#writeMarker(marker: LidMarker): void {
		const file = this.#options.markerFile;
		writeFileAtomicSync(file, JSON.stringify(marker));
	}

	#removeMarker(): void {
		rmSync(this.#options.markerFile, { force: true });
	}
}
