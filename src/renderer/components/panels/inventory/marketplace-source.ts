/** Pure marketplace source classification (parity with agent classifySource) and row-action mapping. */

export type MarketplaceSourceKind = "url" | "git" | "github" | "local";

const WIN_ABS_RE = /^[A-Za-z]:[/\\]|^\\\\/;
const GITHUB_SHORTHAND_RE = /^[a-z0-9-]+\/[a-z0-9._-]+$/i;

export function classifyMarketplaceSource(source: string): MarketplaceSourceKind | null {
	const trimmed = source.trim();
	if (trimmed.startsWith("https://") || trimmed.startsWith("http://")) {
		try {
			return new URL(trimmed).pathname.endsWith(".json") ? "url" : "git";
		} catch {
			return "git";
		}
	}
	if (trimmed.startsWith("git@") || trimmed.startsWith("ssh://")) return "git";
	if (GITHUB_SHORTHAND_RE.test(trimmed)) return "github";
	if (trimmed.startsWith("./") || trimmed.startsWith("~/") || trimmed.startsWith("/") || WIN_ABS_RE.test(trimmed))
		return "local";
	return null;
}

export type MarketplacePluginAction = "install" | "upgrade" | "uninstall";

export function availablePluginActions(installed: boolean): readonly MarketplacePluginAction[] {
	return installed ? ["upgrade", "uninstall"] : ["install"];
}
