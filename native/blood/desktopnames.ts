import { AGENT_DESKTOP_TOOL_PREFIX } from "../../resources/gui-bridge/modes/computer-use-contracts";
import {
	agentDesktopCommand,
	isAgentDesktopLookupMiss,
	isAgentDesktopNoMatch,
	isAgentDesktopTool,
} from "../../src/renderer/lib/agent-desktop-name";
import type { Compare } from "./verify";

export function verifyDesktopNames(compare: Compare) {
	const actions = [
		"snapshot",
		"find",
		"get",
		"is",
		"wait",
		"screenshot",
		"list_windows",
		"list_",
		"list_0",
		"list_a-b",
		"list_한",
		"list_X_2",
		"status",
		"permissions",
		"version",
		"skills_read",
		"skills_",
		"skills_show_1",
		"clipboard_get",
		"session_list",
		"trace_show",
		"click",
		"type",
		"key",
		"wait_more",
		"get\n",
		"",
	];
	const commands = actions.flatMap(action =>
		["desktop_", "Desktop_", "", "desktop_desktop_"].map(prefix => prefix + action),
	);
	const prefix = AGENT_DESKTOP_TOOL_PREFIX;
	const tools = [
		...new Set(
			[prefix, prefix.toUpperCase(), prefix.slice(0, -1), " " + prefix, "xd://" + prefix, ""].flatMap(start =>
				commands.map(command => start + command),
			),
		),
	];
	compare("desktop_tool", tools, isAgentDesktopTool);
	compare("desktop_command", tools, agentDesktopCommand);
	const codes = [
		null,
		"NOTIFICATION_NOT_FOUND",
		"ELEMENT_NOT_FOUND",
		"TIMEOUT",
		"timeout",
		"INVALID_ARGS",
		"PERM_DENIED",
		"PLATFORM_NOT_SUPPORTED",
		"POLICY_DENIED",
		"INTERNAL",
		"UNKNOWN",
		"TIMEOUT ",
	];
	const failures = commands.flatMap(command => codes.map(code => ({ command, code })));
	compare("desktop_empty", failures, ({ command, code }) => isAgentDesktopNoMatch({ command, args: {} }, code));
	compare("desktop_lookup", failures, ({ command, code }) =>
		isAgentDesktopLookupMiss(
			{ command, args: {} },
			code === null ? "transport failure" : JSON.stringify({ error: { code } }),
		),
	);
}
