/**
 * The built-in `momo` skill (resources/momo-builtin/skills/momo/) teaches the host tools defined in tools.ts.
 * Renaming a tool or a parameter, or adding one, must update the skill in the same change:
 * - every tool name the skill mentions exists, and the kernel (SKILL.md) names every tool;
 * - every parameter (and `momo_session_open`'s per-session fields) appears somewhere in the skill;
 * - every backticked word on a kernel tool line is a parameter or enum value of that tool;
 * - every skill:// link resolves to a file of the skill, and the kernel stays at most 60 lines.
 */
import { existsSync, readdirSync, readFileSync } from "node:fs";
import path from "node:path";
import { describe, expect, it } from "vitest";
import { AGENT_CONTROL_DEFINITIONS } from "./tools";

const ROOT = path.join(__dirname, "../../../resources/momo-builtin/skills/momo");
const kernel = readFileSync(path.join(ROOT, "SKILL.md"), "utf8");
const references = readdirSync(path.join(ROOT, "references")).map(name =>
	readFileSync(path.join(ROOT, "references", name), "utf8"),
);
const all = [kernel, ...references].join("\n");

interface Schema {
	properties?: Record<string, Schema>;
	items?: Schema;
	enum?: readonly string[];
}

/** Parameter names and enum values of one tool; `sessions` items with fields (open's fan-out) count as parameters. */
function vocabulary(schema: Schema): { params: Set<string>; values: Set<string> } {
	const params = new Set<string>();
	const values = new Set<string>();
	for (const [name, property] of Object.entries(schema.properties ?? {})) {
		params.add(name);
		for (const value of property.enum ?? property.items?.enum ?? []) values.add(value);
		if (name === "sessions" && property.items?.properties) {
			const nested = vocabulary(property.items);
			for (const param of nested.params) params.add(param);
			for (const value of nested.values) values.add(value);
		}
	}
	return { params, values };
}

const tools = new Map(AGENT_CONTROL_DEFINITIONS.map(tool => [tool.name, vocabulary(tool.parameters as Schema)]));

describe("momo skill matches the host tools", () => {
	it("names only defined tools, and the kernel names every one", () => {
		const mentioned = new Set(all.match(/\bmomo_[a-z_]+/g));
		expect([...mentioned].filter(name => !tools.has(name))).toEqual([]);
		expect([...tools.keys()].filter(name => !kernel.includes(`\`${name}\``))).toEqual([]);
	});

	it("documents every parameter and every enum value", () => {
		const missing = [...tools].flatMap(([name, { params, values }]) =>
			[...params, ...values].filter(word => !all.includes(`\`${word}\``)).map(word => `${name}.${word}`),
		);
		expect(missing).toEqual([]);
	});

	it("uses on each kernel tool line only that tool's parameters and values", () => {
		const unknown: string[] = [];
		for (const line of kernel.split("\n").filter(text => text.startsWith("- `momo_"))) {
			// A line may describe two tools; each backticked word belongs to the tool named before it.
			let current: string | undefined;
			for (const [, word] of line.matchAll(/`([^`]+)`/g)) {
				if (word === undefined) continue;
				if (tools.has(word)) {
					current = word;
					continue;
				}
				const vocab = current ? tools.get(current) : undefined;
				if (!vocab?.params.has(word) && !vocab?.values.has(word)) unknown.push(`${current}: ${word}`);
			}
		}
		expect(unknown).toEqual([]);
	});

	it("links only files the skill ships and keeps the kernel short", () => {
		const links = [...all.matchAll(/skill:\/\/momo\/([\w./-]+\.md)/g)].map(match => match[1] ?? "");
		expect(links.length).toBeGreaterThan(0);
		expect(links.filter(link => !existsSync(path.join(ROOT, link)))).toEqual([]);
		expect(kernel.split("\n").length).toBeLessThanOrEqual(60);
	});
});

/**
 * The real `momo` CLI's command table (native/momo/crates/cli/src/args.rs: one `Spec` per command, its parsed flags),
 * read from the source the binary is built from, so a guide never teaches a command or a flag the CLI refuses.
 */
const ARGS = readFileSync(path.join(__dirname, "../../../native/momo/crates/cli/src/args.rs"), "utf8");
const GLOBAL_FLAGS = new Set(["json", "socket", "caller"]);
const cli = new Map<string, Set<string>>(
	[...ARGS.matchAll(/Spec \{\s*name: "([a-z-]+)",[\s\S]*?flags: &\[([\s\S]*?)\],\s*min:/g)].map(([, name, flags]) => [
		name ?? "",
		new Set([...(flags ?? "").matchAll(/\("([a-z-]+)", [SBNM]\)/g)].map(match => match[1] ?? "")),
	]),
);

/** Each command's action words (`actions: &[...]` or the `const` it names), as its parser checks them. */
const actions = new Map<string, string[]>(
	[...ARGS.matchAll(/Spec \{\s*name: "([a-z-]+)",[\s\S]*?actions: (&\[[^\]]*\]|[A-Z_]+),/g)].map(([, name, list]) => {
		const literal = list?.startsWith("&")
			? list
			: ARGS.slice(ARGS.indexOf(`const ${list}: &[&str] = `)).split("];")[0];
		return [name ?? "", [...literal.matchAll(/"([a-z-]+)"/g)].map(match => match[1] ?? "")];
	}),
);

/** Every `momo …` invocation the skill shows: in inline code and in code-block lines. */
function invocations(text: string): string[] {
	const spans = [
		...[...text.matchAll(/```[a-z]*\n([\s\S]*?)```/g)].flatMap(match => (match[1] ?? "").split("\n")),
		...[...text.replace(/```[\s\S]*?```/g, "").matchAll(/`([^`\n]+)`/g)].map(match => match[1] ?? ""),
	];
	return spans.flatMap(span => {
		const at = span.search(/(^|[\s|])momo [a-z]/);
		return at < 0 ? [] : [span.slice(at).trim()];
	});
}

describe("the CLI the momo skill teaches is the real one", () => {
	it("reads the command table", () => {
		expect(cli.size).toBeGreaterThan(15);
		expect(cli.get("send")).toEqual(
			new Set(["text-file", "request-id", "retry-request", "force", "wait", "until", "timeout"]),
		);
		expect(cli.get("read")).toEqual(new Set(["limit", "before", "cursor", "after"]));
		expect(actions.get("worktree")).toEqual(["ps", "show"]);
		expect(actions.get("request")).toEqual(["show"]);
		expect(actions.get("terminal")).toEqual(["list", "read", "wait"]);
		expect(actions.get("skills")).toEqual(["list", "get"]);
	});

	it("names only real commands, each with only its own flags", () => {
		const wrong: string[] = [];
		for (const line of invocations(all)) {
			const [, command, ...rest] = line.split(/\s+/);
			if (command === undefined) continue;
			if (command === "help") continue;
			const flags = cli.get(command);
			if (!flags) {
				wrong.push(`${line}: no command ${command}`);
				continue;
			}
			for (const word of rest) {
				const flag = /^--([a-z-]+)/.exec(word)?.[1];
				if (flag && !flags.has(flag) && !GLOBAL_FLAGS.has(flag)) wrong.push(`${line}: ${command} has no --${flag}`);
			}
		}
		expect(wrong).toEqual([]);
		// The guides show the CLI at work (a regression guard for the parser above).
		expect(invocations(all).length).toBeGreaterThan(8);
	});

	it("lists every command in cli.md, and its standalone flags exist", () => {
		const cliGuide = readFileSync(path.join(ROOT, "references", "cli.md"), "utf8");
		const listed = /^Commands: (.*)$/m.exec(cliGuide)?.[1] ?? "";
		// Each command by its own name (`worktree` or `worktree ps`, never inside a longer word), and a command shown with
		// its actions shows each one the parser takes.
		const named = (command: string) => new RegExp(`\`${command}[\` ]`).test(listed);
		expect([...cli.keys()].filter(command => !named(command))).toEqual([]);
		const shownActions = [...actions].flatMap(([command, words]) => {
			const shown = [...listed.matchAll(new RegExp(`\`${command} ([a-z-]+)`, "g"))].map(match => match[1] ?? "");
			return shown.length === 0 ? [] : words.filter(word => !shown.includes(word)).map(word => `${command} ${word}`);
		});
		expect(shownActions).toEqual([]);
		const every = new Set([...GLOBAL_FLAGS, ...[...cli.values()].flatMap(flags => [...flags])]);
		const unknown = [...cliGuide.matchAll(/`--([a-z-]+)/g)]
			.map(match => match[1] ?? "")
			.filter(flag => !every.has(flag));
		expect(unknown).toEqual([]);
	});
});
