/**
 * The GUI tools main runs for a tab's agent (`gui_terminal_read`, `gui_visualize`, answered in ipc.ts): omp gets them
 * with stock `set_host_tools` (`SidecarManager.syncHostTools`); a non-OMP tab through the core (`agentControl.open`'s
 * `guiTools`): its MCP `tools/list` and a direct API's tool loop list them, and their calls come back as `guiTool`.
 */
import type { HostToolDefinition } from "../shared/rpc-types";
import { VISUALIZE_DEFINITION } from "./preview/visuals";
import { TERMINAL_READ_DEFINITION } from "./terminal/agent-tool";

export const GUI_TOOL_DEFINITIONS: readonly HostToolDefinition[] = [TERMINAL_READ_DEFINITION, VISUALIZE_DEFINITION];
