/** A home repo document's links as they are drawn: wiki links in prose, never in code, and no way to this computer's files. */
import { renderToStaticMarkup } from "react-dom/server";
import { beforeAll, expect, it } from "vitest";
import type { HomeNode } from "../../../shared/home-repo";
import { I18nProvider } from "../../lib/i18n";
import { preloadMarkdownPipeline } from "../../lib/markdown";
import { HomeMarkdown } from "./HomeMarkdown";
import { linkIndex } from "./wiki-links";

beforeAll(() => preloadMarkdownPipeline());

const node = (path: string, title: string): HomeNode => ({
	path,
	title,
	blob: path,
	status: "active",
	pinned: false,
	tags: [],
	appliesTo: [],
});
const INDEX = linkIndex([node("index.md", "Index"), node("decisions/search.md", "검색 순위")]);
const html = (text: string) =>
	renderToStaticMarkup(
		<I18nProvider>
			<HomeMarkdown links={{ source: "index.md", edges: [], index: INDEX, open: () => {} }} text={text} />
		</I18nProvider>,
	);
const targets = (markup: string) => [...markup.matchAll(/data-wiki-link="([^"]*)"/g)].map(match => match[1]);

it("links wiki links and Markdown links between documents, and marks a missing page", () => {
	const markup = html("[[검색 순위|순위]], [문서](decisions/search.md) and [[없는 문서]]");
	expect(targets(markup)).toEqual(["decisions/search.md", "decisions/search.md", ""]);
	expect(markup).toContain(">순위</a>");
	expect(markup.match(/data-wiki-missing/g)).toHaveLength(1);
});

it("leaves brackets alone in inline code, code blocks and after a backslash", () => {
	const markup = html("`[[검색 순위]]` \\[[검색 순위]]\n\n```ts\n[[검색 순위]]\n```\n\n    [[검색 순위]]\n");
	expect(targets(markup)).toEqual([]);
	expect(markup.match(/\[\[/g)?.length).toBeGreaterThanOrEqual(4);
});

it("keeps the YAML block out of the text and shows no path of this computer as a link", () => {
	const markup = html("---\ntitle: T\n---\n/etc/hosts and [x](file:///etc/hosts) ![i](/tmp/a.png)\n");
	expect(markup).not.toContain("title: T");
	expect(markup).not.toMatch(/<a [^>]*etc\/hosts/);
	expect(markup).not.toContain("<img");
});
