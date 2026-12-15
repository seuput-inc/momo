/**
 * The core looks up Node.js LTS, GitHub CLI and agent-desktop releases and their published SHA-256
 * checksums (`crates/core/src/setup/archives.rs`). Each lookup makes one request to the core and
 * reports a lookup failure as a plain Error.
 */
import { CoreError, core } from "../core/process";
import { NO_TIMEOUT_MS } from "./download";

/** A downloaded release for an `archive` install (gh, Node.js) or an `agent-desktop-archive` install: URL and its published SHA-256. */
export interface ArchiveRelease {
	item: "gh" | "node" | "agent-desktop";
	version: string;
	file: string;
	url: string;
	sha256: string;
}

export interface LookupOptions {
	/**
	 * A test's server on 127.0.0.1 standing in for every host: `https://host/path` is read from `<mirror>/host/path`.
	 * Only a test passes it.
	 */
	mirror?: string;
	/** Sent as `authorization: Bearer` to api.github.com only (60 requests an hour without one). */
	githubToken?: string;
	/** The proxy the core's `proxy.resolve` picked for checks and installs; a loopback address never goes through it. */
	proxy?: string;
}

/**
 * The oldest agent-desktop Momo accepts: `agent-desktop mcp` (the stdio MCP server the computer-use engine
 * runs) exists since 1.2.0. A managed copy below it is `outdated` and gets reinstalled.
 */
export const AGENT_DESKTOP_MIN_VERSION = "1.2.0";

/** One lookup: the core answers the release or says why it cannot (`setup_lookup`), which is an `Error` here. */
async function lookup<T>(method: string, params: Record<string, unknown>, options: LookupOptions): Promise<T> {
	const { mirror, githubToken, proxy } = options;
	try {
		const answer = await core().call<T>(
			method,
			{
				...params,
				...(mirror ? { mirror } : {}),
				...(githubToken ? { githubToken } : {}),
				...(proxy ? { proxy } : {}),
			},
			// The core bounds each page it reads (30 s); the lookup is two pages at most.
			{ timeoutMs: NO_TIMEOUT_MS },
		);
		return answer.result;
	} catch (error) {
		if (error instanceof CoreError && error.code === "setup_lookup") throw new Error(error.message);
		throw error;
	}
}

/** Look up the release an `archive` install of `item` downloads. Throws with a readable reason. */
export function resolveArchiveRelease(
	item: "gh" | "node",
	arch: string,
	options: LookupOptions = {},
): Promise<ArchiveRelease> {
	return lookup("setup.resolveArchive", { item, arch }, options);
}

/**
 * The newest stable agent-desktop release (GitHub's `releases/latest`: never a draft or pre-release) for this
 * machine, with the SHA-256 its `checksums.txt` lists. No release-age hold, like gh and Node: the checksum comes
 * from the publisher's own release. An unsupported architecture is refused before any request. Throws with a
 * readable reason.
 */
export function resolveAgentDesktopRelease(
	platform: "darwin" | "win32",
	arch: string,
	options: LookupOptions = {},
): Promise<ArchiveRelease> {
	return lookup("setup.resolveAgentDesktop", { platform, arch }, options);
}
