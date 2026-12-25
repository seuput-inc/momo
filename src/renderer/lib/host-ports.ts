/**
 * A paired host tab's dev servers in this computer's Preview (`preview.hostPort`, main's remote/port-tunnels.ts): each
 * opens through a stand-in on this computer's loopback. A host tab's Preview opens those addresses and no other
 * loopback one, since anything else on this computer's loopback is not the tab's: `localhost:PORT` typed or printed in
 * a host's tab names the host's own server, so `hostTabUrl` turns it into the stand-in first.
 */
import { isLoopbackUrl } from "../../shared/preview";

/** The stand-ins' `host:port`s handed out on this page. */
const standIns = new Set<string>();

/** The address here that shows the host tab `tabId`'s server on `port`. */
export async function hostPortUrl(tabId: string, port: number): Promise<string> {
	const url = await window.omp.preview.hostPort(tabId, port);
	standIns.add(new URL(url).host);
	return url;
}

/** Whether a paired host's tab may not open `url` here: a loopback address other than one of its stand-ins. */
export function hostTabCannotOpen(url: string): boolean {
	if (!isLoopbackUrl(url)) return false;
	return !URL.canParse(url) || !standIns.has(new URL(url).host);
}

/**
 * The address here for `url` of the host tab `tabId`: a server on the host through its stand-in, which speaks plain
 * HTTP, anything else as is.
 */
export async function hostTabUrl(tabId: string, url: string): Promise<string> {
	if (!hostTabCannotOpen(url)) return url;
	const there = new URL(url);
	const here = await hostPortUrl(tabId, Number(there.port) || (there.protocol === "https:" ? 443 : 80));
	return new URL(`${there.pathname}${there.search}${there.hash}`, here).href;
}
