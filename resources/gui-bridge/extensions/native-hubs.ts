/** Installed before RPC startup discovery. Only a Momo-launched session loads this module. */
import { join } from "node:path";
import type { ExtensionAPI } from "@oh-my-pi/pi-coding-agent";
import { loadMomoMcp, momoRoot } from "./mcp-projection";

export async function sessionMcp(cwd: string, options?: { allowedServers?: readonly string[] }) {
	const { expandEnvVarsDeep } = await import("../omp/pi-coding-agent/discovery/helpers");
	return loadMomoMcp(cwd, { expand: expandEnvVarsDeep, allowedServers: options?.allowedServers });
}

export async function installMomoHubs(pi: ExtensionAPI) {
	const { MCPManager } = await import("../omp/pi-coding-agent/mcp/manager");
	const prototype = MCPManager.prototype;
	// The CLI constructs its own manager, so install the same loader the SDK accepts in its constructor.
	// Reconciles, inactive mounts and reloads all use this slot. Do not attach the model credential store:
	// even an HTTP server with explicit headers otherwise triggers stock OAuth lookup and write-back.
	const discover = prototype.discoverAndConnect;
	prototype.setAuthStorage = () => {};
	prototype.setAuthHandler = () => {};
	prototype.discoverAndConnect = function (options) {
		Object.assign(this, { loadConfigs: sessionMcp });
		return discover.call(this, options);
	};

	const [{ getCapability, registerProvider }, { scanSkillsFromDir }, { lookup }] = await Promise.all([
		import("../omp/pi-coding-agent/capability"),
		import("../omp/pi-coding-agent/discovery/helpers"),
		import("../omp/pi-coding-agent/config/registry"),
	]);
	lookup("autolearn.enabled")?.override(pi.pi.Settings.instance, false);
	const providers = getCapability("skills")?.providers;
	if (!providers) return;
	// Only swap the two stock skill directories. Keep bundled packs, plugins and bot custom directories.
	for (const provider of [...providers]) {
		if (provider.id === "native" || provider.id === "omp-managed") providers.splice(providers.indexOf(provider), 1);
	}
	const providerId = "momo-skills";
	registerProvider("skills", {
		id: providerId,
		displayName: "Momo",
		description: "Momo project and user skills",
		priority: 100,
		async load(ctx) {
			const user = join(momoRoot(), "skills");
			const project = join(ctx.cwd, ".momo", "skills");
			const scans = await Promise.all(
				(["project", "user"] as const).flatMap(level => {
					if (level === "project" && project === user) return [];
					return [
						scanSkillsFromDir(ctx, {
							dir: level === "project" ? project : user,
							level,
							providerId,
							requireDescription: true,
						}),
					];
				}),
			);
			return { items: scans.flatMap(scan => scan.items), warnings: scans.flatMap(scan => scan.warnings ?? []) };
		},
	});
}
