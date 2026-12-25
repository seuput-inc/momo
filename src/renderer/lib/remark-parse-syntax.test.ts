import stockGfm from "remark-gfm";
import stockMath from "remark-math";
import remarkParse from "remark-parse";
import { unified } from "unified";
import { describe, expect, it } from "vitest";
import { remarkGfm, remarkMath } from "./remark-parse-syntax";

const SOURCE = `# Title

| a | b |
| :- | -: |
| \`x|y\` | ~~gone~~ |

- [ ] open
- [x] done www.example.com, https://example.com/a_b and me@example.com

A note[^1], ~one~ tilde, $x^2$ inline, $$y$$ too and $149.

$$
\\int_0^1 x\\,dx
$$

[^1]: The *note*.
`;

describe("the read-only GFM and math syntax", () => {
	it.each([{ singleTilde: false }, { singleTilde: true }, undefined])("reads GFM as remark-gfm does (%o)", options => {
		const ours = unified().use(remarkParse).use(remarkGfm, options).parse(SOURCE);
		expect(ours).toEqual(unified().use(remarkParse).use(stockGfm, options).parse(SOURCE));
		expect(JSON.stringify(ours)).toContain('"type":"table"');
	});

	it.each([{ singleDollarTextMath: false }, undefined])("reads math as remark-math does (%o)", options => {
		const ours = unified().use(remarkParse).use(remarkMath, options).parse(SOURCE);
		expect(ours).toEqual(unified().use(remarkParse).use(stockMath, options).parse(SOURCE));
		expect(JSON.stringify(ours)).toContain('"type":"math"');
	});
});
