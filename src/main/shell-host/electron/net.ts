/**
 * Electron's `net` as main uses it (PROTOCOL.md §10): `net.isOnline()` (mirrored from the shell's `net.online`) and
 * `net.resolveHost` (the OS resolver, through the shell). `net.fetch` and the streaming `net.request` had no caller in
 * main once the core read the release and downloaded the installer (U1), and left with the shell's HTTP transport
 * (H final's twenty-second unit).
 */
import type { Host } from "./host";

export function createNet(host: Host) {
	const { client } = host;
	let online = host.facts.system.online;
	client.on("net.online", (data: { online: boolean }) => {
		online = data.online;
	});

	return {
		isOnline: (): boolean => online,
		async resolveHost(
			hostname: string,
			options?: { cacheUsage?: string },
		): Promise<{ endpoints: Array<{ address: string; family: "ipv4" | "ipv6" }> }> {
			return client.call("net.resolveHost", {
				host: hostname,
				...(options?.cacheUsage ? { cacheUsage: options.cacheUsage } : {}),
			});
		},
	};
}
