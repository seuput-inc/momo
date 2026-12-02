/** Registers the reusable check results prompt. */
import type { ExtensionAPI } from "@oh-my-pi/pi-coding-agent";
import { guard } from "../health";
import { registerPromptSection } from "../prompt-sections";
import { CHECK_RUNS_SECTION, CHECK_RUNS_SECTION_ID } from "./check-runs-core";

export function install(pi: ExtensionAPI): void {
	registerPromptSection(pi, CHECK_RUNS_SECTION_ID, () => CHECK_RUNS_SECTION);
}

export const methods = guard("checkRuns", {});
