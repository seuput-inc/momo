/**
 * remark-gfm and remark-math for reading only. The packages also register how a tree is written back to Markdown
 * (`mdast-util-to-markdown` and every handler, about 28 KB minified), which nothing here does, and the paired phone's
 * first screen paid for it (scripts/check-main-bundle.ts). Same options and same trees as the packages:
 * `remark-parse-syntax.test.ts` compares both.
 */
import { gfmFromMarkdown } from "mdast-util-gfm";
import { mathFromMarkdown } from "mdast-util-math";
import { type Options as GfmOptions, gfm } from "micromark-extension-gfm";
import { type Options as MathOptions, math } from "micromark-extension-math";
import type {} from "remark-parse";
import type { Processor } from "unified";

export function remarkGfm(this: Processor, options?: GfmOptions): void {
	const data = this.data();
	data.micromarkExtensions ??= [];
	data.micromarkExtensions.push(gfm(options));
	data.fromMarkdownExtensions ??= [];
	data.fromMarkdownExtensions.push(gfmFromMarkdown());
}

export function remarkMath(this: Processor, options?: MathOptions): void {
	const data = this.data();
	data.micromarkExtensions ??= [];
	data.micromarkExtensions.push(math(options));
	data.fromMarkdownExtensions ??= [];
	data.fromMarkdownExtensions.push(mathFromMarkdown());
}
