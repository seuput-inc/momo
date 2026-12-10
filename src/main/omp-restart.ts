/**
 * After `omp update`, which tabs move to the new omp and when: the rule is the core's
 * (`native/momo/crates/core/src/pool/rules.rs`, `omp_restart_decision`), which the pool applies to its own tabs. This
 * asks it for the tabs LocalHostServices runs for paired devices, over the hub kind `poolRules` (it holds nothing).
 */
import type { SidecarStatus } from "../shared/rpc-types";
import { hub, sharedInstance } from "./core/hub";

export type OmpRestartDecision = "restart" | "wait" | "skip";

const rules = sharedInstance("poolRules");

export function ompRestartDecision(facts: {
	status: SidecarStatus;
	busy: boolean;
	resuming?: boolean;
}): OmpRestartDecision {
	return hub().callOnce<OmpRestartDecision>(rules, "ompRestartDecision", facts);
}
