/** The core names the endpoint synchronously, before an app spawn can read its locators. */
import { hub, sharedInstance } from "../core/hub";
import { CoreError, core } from "../core/process";
import { nativeBinPath } from "../native-bin";

const instance = sharedInstance("controlEndpoint");

export function endpointCall<T>(method: string, params: unknown): T {
	return hub().callOnce<T>(instance, method, params);
}

export class ControlDirRefused extends Error {
	constructor(dir: string, reason: string) {
		super(`Control folder ${dir} refused: ${reason}`);
		this.name = "ControlDirRefused";
	}
}

export interface ControlEndpoint {
	dir: string;
	socket: string;
	/** The short folder the socket moved to when `<dir>/control.sock` would not fit `sun_path`. */
	socketDir?: string;
}

export function planControlEndpoint(userData: string, platform: NodeJS.Platform, server?: number) {
	return endpointCall<{ endpoint: ControlEndpoint; env: Record<string, string> }>("name", {
		userData,
		windows: platform === "win32",
		uid: process.getuid?.(),
		server,
		cli: nativeBinPath("momo"),
	});
}

export function controlEndpoint(userData: string, platform: NodeJS.Platform = process.platform): ControlEndpoint {
	return planControlEndpoint(userData, platform).endpoint;
}

export interface PrepareControlDirOptions {
	getuid?: () => number;
}

export async function prepareControlDir(
	dir: string,
	{ getuid = process.getuid?.bind(process) }: PrepareControlDirOptions = {},
): Promise<boolean> {
	try {
		return (await core().call<{ repaired: boolean }>("control.prepareDir", { dir, uid: getuid?.() })).result.repaired;
	} catch (error) {
		if (error instanceof CoreError && error.code === "control_dir_refused") {
			const refused = new ControlDirRefused(dir, "");
			refused.message = error.message;
			throw refused;
		}
		throw error;
	}
}

export interface TokenOptions extends PrepareControlDirOptions {
	exposed?: boolean;
}

export async function readOrCreateToken(
	dir: string,
	{ getuid = process.getuid?.bind(process), exposed = false }: TokenOptions = {},
): Promise<string> {
	return (await core().call<{ token: string }>("control.token", { dir, uid: getuid?.(), exposed })).result.token;
}
