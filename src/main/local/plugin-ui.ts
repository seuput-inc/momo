/**
 * Plugin UI contributions (`src/shared/plugin-ui.ts`): the panels and file editors the tab's plugins declare, the
 * person's consent to each, and an approved one's surface. The bridge reads the declarations from the plugins the
 * runtime would load (`get_gui_contributions`, `extensions/plugins.ts`); the core checks them, keeps the consent in
 * `<userData>/plugin-ui-consent.json` and answers a surface only for an approved contribution
 * (`crates/core/src/ext/plugin_ui.rs`). Every command reads the declarations again, so a window holding an old list
 * never mounts what an update grew.
 *
 * `plugin_ui_consent` is the owner's: a paired page needs `extensions-admin` (`RPC_COMMAND_PERMISSIONS`,
 * `web/ipc-policy.ts`) and a paired computer's tab command is refused (`remote/host-services.ts`).
 */
import { app } from "electron";
import type { PluginUiDecision, PluginUiListing, PluginUiSurface } from "../../shared/plugin-ui";
import { CoreError, core } from "../core/process";
import { type LocalCommandContext, LocalCommandError, type LocalHandler } from "./types";

/** What the bridge's `get_gui_contributions` answers. */
interface Declarations {
	plugins: Array<{ id: string; version: string; root: string; gui: unknown }>;
	/** Every installed package name, or `null` when the listing failed (then nothing is forgotten). */
	installed: string[] | null;
}

export interface PluginUiDeps {
	userData(): string;
	call<T>(method: string, params: object): Promise<T>;
}

const NAME_MAX = 256;

function requireName(command: Record<string, unknown>, key: string): string {
	const value = command[key];
	if (typeof value !== "string" || value.length === 0 || value.length > NAME_MAX)
		throw new LocalCommandError(`\`${key}\` must be a non-empty string.`, "invalid_params");
	return value;
}

/** A core refusal keeps its code (`not_approved`, `wildcard_unacknowledged`, …) for the renderer. */
function coded(error: unknown): never {
	if (error instanceof CoreError) throw new LocalCommandError(error.message, error.code);
	throw error;
}

export function pluginUiHandlers(deps: PluginUiDeps) {
	const declarations = (ctx: LocalCommandContext) => ctx.bridge.request<Declarations>("get_gui_contributions");

	/** The contributions with their state; forgets the consent of every plugin no longer installed. */
	const listing = async (ctx: LocalCommandContext): Promise<PluginUiListing> => {
		const { plugins, installed } = await declarations(ctx);
		const answer = await deps
			.call<PluginUiListing>("ext.pluginUi.resolve", {
				userData: deps.userData(),
				plugins,
				...(installed ? { installed } : {}),
			})
			.catch(coded);
		return { contributions: answer.contributions };
	};

	const handlers: Record<string, LocalHandler> = {
		get_plugin_ui: (_command, ctx) => listing(ctx),
		plugin_ui_consent: async (command, ctx) => {
			const plugin = requireName(command, "plugin");
			const contribution = requireName(command, "contribution");
			const decision = command.decision;
			if (decision !== "approve" && decision !== "decline")
				throw new LocalCommandError("`decision` must be approve or decline.", "invalid_params");
			const { plugins } = await declarations(ctx);
			const answer = await deps
				.call<PluginUiListing>("ext.pluginUi.decide", {
					userData: deps.userData(),
					plugins,
					plugin,
					contribution,
					decision: decision satisfies PluginUiDecision,
					acknowledgeWildcard: command.acknowledgeWildcard === true,
				})
				.catch(coded);
			return { contributions: answer.contributions };
		},
		read_plugin_ui_surface: async (command, ctx) => {
			const plugin = requireName(command, "plugin");
			const contribution = requireName(command, "contribution");
			const { plugins } = await declarations(ctx);
			return deps
				.call<PluginUiSurface>("ext.pluginUi.surface", {
					userData: deps.userData(),
					plugins: plugins.filter(candidate => candidate.id === plugin),
					plugin,
					contribution,
				})
				.catch(coded);
		},
	};
	return { handlers, listing };
}

const live = pluginUiHandlers({
	userData: () => app.getPath("userData"),
	call: async <T>(method: string, params: object) => (await core().call<T>(method, params)).result,
});

export const handlers = live.handlers;

/** After an uninstall: the core forgets the removed plugin's consent (a resolve that names what is installed). */
export async function forgetRemovedPluginUi(ctx: LocalCommandContext): Promise<void> {
	await live.listing(ctx);
}
