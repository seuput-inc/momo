/**
 * After an extension update, which live tabs pick it up and when. The rule and the merge of a plan into the one a busy
 * tab still owes are the core's (`native/momo/crates/core/src/pool/rules.rs` `extension_apply_decision`,
 * `crates/core/src/ext/plan.rs` `merge`), which the pool applies to its own tabs and the extension updater uses for its
 * pass. This asks it for the tabs LocalHostServices runs for paired devices, over the hub kind `poolRules` (it holds
 * nothing).
 */
import type { McpLiveChange } from "../../resources/gui-bridge/extensions/mcp-contracts";
import type { SidecarStatus } from "../../src/shared/rpc-types";
import { hub, sharedInstance } from "./core/hub";

export interface ExtensionApplyPlan {
	/** Skills, commands or plugin files changed: run the `/reload-plugins` reload. */
	reload: boolean;
	/** A plugin that binds at session creation changed: restart the tab (implies the reload). */
	restart: boolean;
	/** MCP servers whose package or binary changed: reconnect them. */
	reconnect: string[];
	/**
	 * MCP configuration or credentials another session changed (the core's pool/mcp_live.rs): the bridge's `mcp_sync` brings the
	 * tab's connections to what disk says, touching only what moved.
	 */
	mcp?: McpLiveChange;
}

export const EMPTY_APPLY_PLAN: ExtensionApplyPlan = { reload: false, restart: false, reconnect: [] };

export type ExtensionApplyDecision = "now" | "wait" | "skip";

export interface ExtensionApplyAnswer {
	decision: ExtensionApplyDecision;
	/** For `wait`: the plan the tab then owes, `pending` merged with `plan`. */
	pending?: ExtensionApplyPlan;
}

const rules = sharedInstance("poolRules");

/** What one tab does with `plan`, given the plan it still owes from an earlier update (`pending`). */
export function extensionApply(facts: {
	status: SidecarStatus;
	busy: boolean;
	pending?: ExtensionApplyPlan;
	plan: ExtensionApplyPlan;
}): ExtensionApplyAnswer {
	return hub().callOnce<ExtensionApplyAnswer>(rules, "extensionApply", facts);
}
