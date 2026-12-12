import { resolve } from "node:path";
import { describe, expect, it } from "vitest";
import { takesInlineArguments } from "../../resources/gui-bridge/extensions/discovery-core";
import { runStock, stockSource } from "./test-bridge-probe";

/**
 * The Prompts page's `[arguments]` hint is read off stock's own template expansion: omp 19.4 made
 * `templateUsesInlineArgPlaceholders` private, and the bridge reported promptTemplates missing on it.
 */

const template = (content: string) => ({ name: "review", description: "", content, source: "(user)" });

/** Stock's rule in miniature: a template naming `$@` takes its arguments there, any other gets them appended. */
function expand(text: string, templates: ReturnType<typeof template>[]): string {
	const [command, ...args] = text.split(" ");
	const found = templates.find(each => `/${each.name}` === command);
	if (!found) return text;
	if (found.content.includes("$@")) return found.content.replace("$@", args.join(" "));
	if (args.length === 0) return found.content;
	return found.content ? `${found.content}\n\n${args.join(" ")}` : args.join(" ");
}

describe("takesInlineArguments", () => {
	it("tells a template that places its arguments from one that has them appended", () => {
		expect(takesInlineArguments(template("Review $@ carefully"), expand)).toBe(true);
		expect(takesInlineArguments(template("Review the diff"), expand)).toBe(false);
		expect(takesInlineArguments(template(""), expand)).toBe(false);
	});

	it("answers no for a template stock cannot render", () => {
		const broken = () => {
			throw new Error("malformed template");
		};
		expect(takesInlineArguments(template("{{#if}}"), broken)).toBe(false);
	});

	const stock = stockSource("pi-coding-agent", "config/prompt-templates.ts");
	it.skipIf(!stock)("matches the installed omp's expansion for each placeholder kind", () => {
		const core = resolve("resources/gui-bridge/extensions/discovery-core.ts");
		const contents = [
			"Review $@",
			"Review $1 then $2",
			"Review $ARGUMENTS",
			"Review {{ARGUMENTS}}",
			"Review {{arguments}}",
			"Review the diff",
			"",
		];
		const answers = runStock<boolean[]>(`
			const { expandPromptTemplate } = await import(${JSON.stringify(stock)});
			const { takesInlineArguments } = await import(${JSON.stringify(core)});
			const contents = ${JSON.stringify(contents)};
			console.log(JSON.stringify(contents.map(content =>
				takesInlineArguments({ name: "review", description: "", content, source: "(user)" }, expandPromptTemplate))));
		`);
		expect(answers).toEqual([true, true, true, true, true, false, false]);
	});
});
