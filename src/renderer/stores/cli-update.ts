/**
 * The tool CLIs' automatic updates (src/shared/cli-update.ts), mirrored from main: `load()` reads the
 * snapshot (main also looks for newly installed tools then) and follows every push. The renderer only
 * shows it and may ask for "Update now" by tool id; main decides what runs and how.
 */

import type { CliToolId, CliUpdateState } from "../../shared/cli-update";
import { createToolUpdateStore } from "./tool-updates";

export const useCliUpdateStore = createToolUpdateStore<CliUpdateState, CliToolId>(
	() => window.omp.cliUpdate,
	"cliUpdate.nowFailed",
);
