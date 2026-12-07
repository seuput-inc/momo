/**
 * The extensions' automatic updates (src/shared/extension-update.ts), mirrored from main: `load()` reads the
 * snapshot (main also rescans the marketplaces, plugins, skills and MCP servers then) and follows every push.
 * The renderer only shows it and may ask for "Update now" by row key; main decides what runs and how.
 */

import type { ExtensionUpdateState } from "../../shared/extension-update";
import { createToolUpdateStore } from "./tool-updates";

export const useExtensionUpdateStore = createToolUpdateStore<ExtensionUpdateState, string>(
	() => window.omp.extensionUpdate,
	"extensionUpdate.nowFailed",
);
