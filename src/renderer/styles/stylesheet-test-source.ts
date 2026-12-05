import { readFileSync } from "node:fs";

/** Follow local stylesheet imports so layout assertions see the same component rules as Vite. */
export function readStyles(...names: string[]): string {
	return names
		.map(name => {
			const css = readFileSync(new URL(`./${name}.css`, import.meta.url), "utf8");
			return css.replace(/^@import "\.\/([\w-]+)\.css";$/gm, (_, imported: string) => readStyles(imported));
		})
		.join("\n");
}
