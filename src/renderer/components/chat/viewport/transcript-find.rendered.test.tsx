/**
 * Find's count (from a row's text, mounted or not) against its marks (from the text the mounted row shows): for each
 * query, the bar must count exactly the matches it can mark, or it says "No results" over a marked word, or steps to a
 * match it cannot show. Rendered through the real MessageBubble and Markdown pipeline, over code, mixed scripts and
 * characters whose case changes their length or form.
 */
import { parseHTML } from "linkedom";
import { act } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, beforeAll, describe, expect, it } from "vitest";
import type { AgentMessage } from "../../../../shared/rpc-types";
import { I18nProvider } from "../../../lib/i18n";
import { preloadMarkdownPipeline } from "../../../lib/markdown";
import type { Row } from "../chat-stream-utils";
import { MessageBubble } from "../MessageBubble";
import { countOccurrences, matchSpans, rowFindText, rowTextParts } from "./transcript-find";

const { document, window, Event, HTMLElement, Element, Node, Text } = parseHTML("<html><body></body></html>");
Object.assign(globalThis, {
	document,
	window,
	Event,
	HTMLElement,
	Element,
	Node,
	Text,
	IS_REACT_ACT_ENVIRONMENT: true,
});

beforeAll(() => preloadMarkdownPipeline());

let cleanup: (() => Promise<void>) | null = null;
afterEach(async () => {
	await cleanup?.();
	cleanup = null;
});

async function render(message: AgentMessage): Promise<HTMLElement> {
	const container = document.createElement("div");
	document.body.appendChild(container);
	const root = createRoot(container);
	await act(async () => {
		root.render(
			<I18nProvider>
				<MessageBubble message={message} />
			</I18nProvider>,
		);
	});
	cleanup = async () => {
		await act(async () => root.unmount());
		container.remove();
	};
	return container;
}

const CODE_REPLY = [
	"Run it:",
	"",
	"```python",
	"# build_marker",
	"def __init__(self, *args, **kwargs):  # keep **this** as typed",
	"    return [x for x in args]  # - not a list",
	"```",
	"",
	"Then call `__init__` with `**kwargs`, not *this*.",
].join("\n");

const SCRIPTS_REPLY = "Το ΦΩΣ και το φως. 한국어 **강조**입니다, İstanbul, ΣΊΣΥΦΟΣ, Straße, ǅemal, ﬁle, מים, 😀 ok.";

const PROSE_REPLY = [
	"## Heading words",
	"",
	"- first item with `code_span`",
	"- second item",
	"",
	"> quoted line here",
	"",
	"| Name | Value |",
	"| --- | --- |",
	"| alpha | 42 |",
	"",
	"An \\*escaped\\* star, a [link text](https://example.com/hidden_path) and ~~gone~~ words.",
	"",
	"    # indented code line",
	"",
	"1. Install:",
	"   ```sh",
	"   # setup step",
	"   ```",
	"2. Then:",
	"",
	"    continued **bold** para",
	"",
	"    - nested:",
	"",
	"      ```sh",
	"      # deep step",
	"      ```",
].join("\n");

const QUERIES = [
	"python",
	"2",
	"Heading words",
	"## Heading",
	"first item with code_span",
	"code_span",
	"- second",
	"quoted line",
	"> quoted",
	"alpha",
	"42",
	"*escaped*",
	"link text",
	"hidden_path",
	"gone words",
	"# indented code line",
	"indented code line",
	"# setup step",
	"# deep step",
	"continued bold para",
	"nested:",
	"# build_marker",
	"build_marker",
	"__init__",
	"**kwargs",
	"*args",
	"# keep **this** as typed",
	"# - not a list",
	"not this",
	"φως",
	"ΦΩΣ",
	"φωσ",
	"σίσυφος",
	"ΣΊΣΥΦΟΣ",
	"강조입니다",
	"i̇stanbul",
	"İSTANBUL",
	"straße",
	"ǆemal",
	"מים",
	"😀 ok",
];

const row = (message: AgentMessage): Row => ({ kind: "message", message });

/** How many matches the bar marks in a mounted row: the spans `rowRanges` turns into ranges, over the same nodes. */
const marks = (element: Element, query: string): number =>
	rowTextParts(element).reduce(
		(sum, nodes) =>
			sum +
			matchSpans(
				nodes.map(node => node.data),
				query,
			).length,
		0,
	);

describe("find counts exactly what it marks", () => {
	for (const [name, message] of [
		[
			"a reply with code",
			{ role: "assistant", content: [{ type: "text", text: CODE_REPLY }], stopReason: "stop", timestamp: 1 },
		],
		["a prompt with code", { role: "user", content: CODE_REPLY, timestamp: 2 }],
		[
			"a reply in several scripts",
			{ role: "assistant", content: [{ type: "text", text: SCRIPTS_REPLY }], stopReason: "stop", timestamp: 3 },
		],
		["a prompt in several scripts", { role: "user", content: SCRIPTS_REPLY, timestamp: 4 }],
		[
			"a reply with Markdown blocks",
			{ role: "assistant", content: [{ type: "text", text: PROSE_REPLY }], stopReason: "stop", timestamp: 7 },
		],
		["a prompt with Markdown blocks", { role: "user", content: PROSE_REPLY, timestamp: 8 }],
	] as [string, AgentMessage][]) {
		it(name, async () => {
			const element = await render(message);
			const text = rowFindText(row(message));
			const wrong = QUERIES.flatMap(query => {
				const counted = countOccurrences(text, query);
				const marked = marks(element, query);
				return counted === marked ? [] : [`"${query}": counted ${counted}, marked ${marked}`];
			});
			expect(wrong, name).toEqual([]);
		});
	}

	it("counts a code comment as typed, in a reply's code block and in inline code (round 5 blocker 1)", () => {
		const code = {
			role: "assistant",
			content: [{ type: "text", text: CODE_REPLY }],
			stopReason: "stop",
			timestamp: 5,
		};
		const text = rowFindText(row(code as AgentMessage));
		expect(countOccurrences(text, "# build_marker")).toBe(1);
		expect(countOccurrences(text, "__init__")).toBe(2);
		expect(countOccurrences(text, "**kwargs")).toBe(2);
	});

	it("finds a word ending in a final sigma typed in either case (round 5 blocker 2)", () => {
		const greek = { role: "user", content: "Το ΦΩΣ.", timestamp: 6 } as AgentMessage;
		const text = rowFindText(row(greek));
		expect(countOccurrences(text, "φως")).toBe(1);
		expect(countOccurrences(text, "ΦΩΣ")).toBe(1);
		expect(countOccurrences(text, "φωσ")).toBe(1);
	});
});
