/**
 * A reply's raw HTML is found in a row the virtualizer has not mounted, with nothing loaded ahead as a freshly opened
 * app has it: the lazy HTML step of the Markdown pipeline is loaded before any row is drawn off screen, never read
 * without it and kept (round 5 delta check on 9b1b25d: `springtide` stayed "No results"). This file preloads nothing.
 */
import { DOMParser, parseHTML } from "linkedom";
import { expect, it } from "vitest";
import type { Row } from "../chat-stream-utils";
import * as find from "./transcript-find";

const { document, window, Event, HTMLElement, Element, Node, Text } = parseHTML("<html><body></body></html>");
Object.assign(globalThis, { document, window, Event, HTMLElement, Element, Node, Text, DOMParser });

it("counts the text of an HTML block in a reply drawn off screen", async () => {
	const prepare = (find as { prepareFind?: () => Promise<void> }).prepareFind;
	if (prepare) await prepare();
	const row: Row = {
		kind: "message",
		message: {
			role: "assistant",
			content: [{ type: "text", text: "SpringAnchorHere\n\n<div><strong>springtide</strong> chart</div>" }],
			stopReason: "stop",
			timestamp: 1,
		},
	} as Row;
	expect(find.findHits([row], "SpringAnchorHere")).toHaveLength(1);
	expect(find.findHits([row], "springtide")).toHaveLength(1);
	expect(find.findHits([row], "springtide chart")).toHaveLength(1);
});
