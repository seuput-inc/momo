import { describe, expect, it } from "vitest";
import { A2UI_CATALOG_ID } from "../../../../resources/gui-bridge/modes/a2ui-contracts";
import { translate } from "../i18n";
import {
	answerSurface,
	itemSurface,
	moreItemsSurface,
	offerSurface,
	requestFailure,
	requestSurface,
	toolSurface,
} from "./bot-card-surfaces";
import { A2uiSession } from "./session";

describe("local bot surfaces", () => {
	it.each([
		[offerSurface(translate, "Ada", "", undefined), ["create"]],
		[offerSurface(translate, "Ada", "", "Ada"), ["open"]],
		[toolSurface(translate, "docs", "signInRequired"), ["signIn", "remove"]],
		[toolSurface(translate, "docs", "connected"), ["remove"]],
		[toolSurface(translate, "docs", "installed"), ["test", "remove"]],
		[toolSurface(translate, "docs", "signingIn", true), ["test"]],
		[toolSurface(translate, "docs", "removed"), []],
		[requestSurface("Ada", "", true), ["open"]],
		[requestSurface("Ada", "studio", false), []],
		[requestFailure("unavailable"), []],
		[itemSurface("#34 Review", true), ["openItem"]],
		[itemSurface("#34 Review", false), []],
		[moreItemsSurface("+1 more"), ["more"]],
		[answerSurface("runResults", "Done", false), []],
		[answerSurface("runResults", "**Done**", true), []],
	] as const)("draws one borderless surface and exposes only the intended actions (%#)", (messages, names) => {
		expect(messages).toHaveLength(1);
		const [{ version, createSurface }] = messages;
		expect(version).toBe("1.0");
		expect(createSurface.catalogId).toBe(A2UI_CATALOG_ID);
		const session = new A2uiSession("en-US");
		try {
			session.sync([{ id: "bot", key: "bot", messages, streaming: false, refused: false }]);
			const model = session.surface(createSurface.surfaceId);
			expect(model?.sendDataModel).toBe(false);
			expect(model?.agentFunctionCaller).toBeUndefined();
		} finally {
			session.dispose();
		}
		const { components } = createSurface;
		expect(components.some(c => c.component === "Card")).toBe(false);
		expect(components.filter(c => c.component === "Button").map(c => c.action)).toEqual(
			names.map(name => ({ event: { name } })),
		);
	});
});
