import { momoToolCall } from "../../../resources/gui-bridge/modes/momo-tool-call";
import { hasUriScheme } from "../components/tools/edit-args";
import { sanitizeToolText } from "./format";
import { asString } from "./wire-value";
import { decodeXdevPayload, xdevWriteTarget } from "./xdev";

/** `skill://tdd`, `skill://poteto-mode/playbooks/bug-fix.md`, `skill://how:1-40` → the skill's name. */
const SKILL_URI = /^skill:\/\/([^/:?#\s]+)/;
/**
 * `/Users/me/.claude/skills/tdd/SKILL.md`, `skills/tdd/SKILL.md:1-40`, `…/SKILL.md:raw`, `…/SKILL.md:1-40:raw`,
 * `C:\x\skills\tdd\SKILL.md` → the folder's name. A read's selector (lines, `raw`) follows the path in any order.
 */
const SKILL_FILE = /(?:^|[\\/])SKILL\.md(?::(?:raw|[\d,+-]*))*$/;

/** A bare SKILL.md is visible as an action, but supplies no skill name to the ledger. */
function skillRead(path: string): { name?: string } | undefined {
	const trimmed = path.trim();
	const uri = SKILL_URI.exec(trimmed)?.[1];
	if (uri) return { name: uri };
	const match = SKILL_FILE.exec(trimmed);
	if (!match || hasUriScheme(trimmed)) return undefined;
	const folders = trimmed.slice(0, match.index).split(/[\\/]/);
	const name = folders.at(-1);
	if (!name || name === "." || name === "..") return {};
	// A custom skill root is fine. Inside a known skills root, only a direct child is a skill.
	const root = folders.lastIndexOf("skills");
	if (root !== -1 && root !== folders.length - 2) return undefined;
	return { name };
}

export function skillOfPath(path: string): string | undefined {
	return skillRead(path)?.name;
}

type Args = Record<string, unknown>;

export function readSkill(name: string, args: Args): { name?: string } | undefined {
	if (name !== "read" && name !== "Read" && name !== "read_file" && name !== "view_file") return undefined;
	const path = args.path ?? args.file_path ?? args.file ?? args.Path ?? args.AbsolutePath;
	return typeof path === "string" ? skillRead(path) : undefined;
}

export interface LearningActivity {
	kind: "skill" | "memory";
	labelKey: string;
	target?: string;
}

function activityTool(name: string): string | undefined {
	return /^(?:MCP Tool )?(?:(?:default_api:)?mcp__?momo__?|momo[/:])?(momo_(?:skill|memory|recall|app))$/.exec(
		name,
	)?.[1];
}

export function momoActivityCall(name: string, args: Args) {
	const device = name === "write" ? xdevWriteTarget(args) : undefined;
	if (device && !activityTool(device)) return undefined;
	return momoToolCall(device || name, device ? decodeXdevPayload(args.content) : args, activityTool);
}

const SKILL_ACTIONS = new Map([
	["list", "tools.learning.skill.list"],
	["view", "tools.learning.skill.view"],
	["create", "tools.learning.skill.create"],
	["patch", "tools.learning.skill.patch"],
	["record_outcome", "tools.learning.skill.record_outcome"],
	["delete", "tools.learning.skill.delete"],
	["catalog", "input.skills.searchLabel"],
	["scan", "tools.label.security_scan"],
	["install", "marketplace.install"],
]);
const MEMORY_ACTIONS = new Set(["read", "add", "update", "delete", "curate"]);

/** Activity is derived from the recorded call, never from its result or a model's description.
 * Limit the target to one line. Skill bodies, workarounds and outcome reasons stay in the detail view. */
export function learningActivity(name: string, args: Args): LearningActivity | undefined {
	const skill = readSkill(name, args);
	if (skill) return { kind: "skill", labelKey: "tools.learning.skill.use", target: skill.name };
	const call = momoActivityCall(name, args);
	if (!call || call.tool === "momo_app") return undefined;
	const { tool, args: input } = call;
	const action = asString(input.action) ?? "";
	const kind = tool === "momo_skill" ? "skill" : "memory";
	const verb = tool === "momo_recall" ? "recall" : MEMORY_ACTIONS.has(action) ? action : undefined;
	const target = kind === "skill" ? input.name : tool === "momo_recall" ? input.query : (input.text ?? input.line);
	return {
		kind,
		labelKey:
			kind === "skill"
				? (SKILL_ACTIONS.get(action) ?? "tools.learning.skill")
				: `tools.learning.memory${verb ? `.${verb}` : ""}`,
		target: typeof target === "string" ? sanitizeToolText(target.trim().split(/\r?\n/, 1)[0] ?? "") : undefined,
	};
}
