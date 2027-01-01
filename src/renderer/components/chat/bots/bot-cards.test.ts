import { describe, expect, it } from "vitest";
import type { Bot } from "../../../../shared/bots";
import { botNamed } from "../../../stores/bots";
import { parseItemMail } from "./BotCards";
import { botCardOf, botTarget } from "./bot-card-kind";

describe("parseItemMail", () => {
	it("reads each item of a several-item mail and keeps a comment's own line breaks", () => {
		const body = [
			"Item #3 “Ship the docs” [done]: The owner set it to done. The owner commented: thanks",
			"and one more line",
			"Item #4 “Fix [CI]” [waiting]: The owner set it to waiting on: the vendor.",
		].join("\n");
		expect(parseItemMail(body)).toEqual([
			{
				number: 3,
				title: "Ship the docs",
				status: "done",
				said: "The owner set it to done. The owner commented: thanks\nand one more line",
			},
			{ number: 4, title: "Fix [CI]", status: "waiting", said: "The owner set it to waiting on: the vendor." },
		]);
	});

	it("reads nothing from a mail that is not an item change", () => {
		expect(parseItemMail("Done: the release is out.")).toEqual([]);
	});
});

describe("botCardOf", () => {
	it("recognizes installation cards on every Momo tool transport, but not third-party dispatchers", () => {
		const args = { action: "extensions.mcp_sign_in", args: { name: "demo" } };
		expect(botCardOf("momo_app", args)).toBe("toolsAdded");
		expect(botCardOf("mcp__momo__momo_app", { action: "extensions.mcp_install_preset" })).toBe("toolsAdded");
		expect(botCardOf("momo/skill", { action: "install" })).toBeNull();
		expect(botCardOf("momo_skill", { action: "install" })).toBe("toolsAdded");
		expect(botCardOf("write", { path: "xd://momo_skill", content: '{"action":"install"}' })).toBe("toolsAdded");
		const envelope = { ServerName: "momo", ToolName: "momo_app", Arguments: JSON.stringify(args) };
		expect(botCardOf("call_mcp_tool", envelope)).toBe("toolsAdded");
		expect(botCardOf("MCP Tool", { ...envelope, ServerName: "other" })).toBeNull();
	});

	it("draws a send to a bot, an offer, an item change and an added MCP server as cards", () => {
		expect(botCardOf("momo_session_send", { session: "bot:Ada@studio", message: "hi" })).toBe("botRequests");
		expect(botCardOf("momo_report", { to: "bot:Ada", kind: "note", text: "x" })).toBe("botRequests");
		expect(botCardOf("momo_bot", { action: "offer", name: "Cy" })).toBe("botOffers");
		expect(botCardOf("momo_item", { action: "comment", item: "3", text: "x" })).toBe("itemNotes");
		expect(botCardOf("momo_app", { action: "extensions.install_mcp", args: { name: "x" } })).toBe("toolsAdded");
	});

	it("leaves reads and sends to sessions as tool rows", () => {
		expect(botCardOf("momo_session_send", { session: "work", message: "hi" })).toBeNull();
		expect(botCardOf("momo_item", { action: "list" })).toBeNull();
		expect(botCardOf("momo_bot", { action: "create", name: "Cy" })).toBeNull();
		expect(botCardOf("momo_app", { action: "extensions.list" })).toBeNull();
	});

	it("names the bot and its computer from bot:<name>@<device>", () => {
		expect(botTarget("momo_session_send", { sessions: ["a", "bot:Ada@studio"] })).toEqual({
			name: "Ada",
			device: "studio",
		});
		expect(botTarget("momo_report", { to: "bot:Ada" })).toEqual({ name: "Ada" });
	});

	describe("botNamed", () => {
		const bot = (id: string, device?: string): Bot => ({
			id,
			name: "Parity bot",
			folder: `/b/${id}`,
			home: `/s/${id}.jsonl`,
			sessions: [],
			paused: false,
			model: null,
			autoApprove: false,
			reach: [],
			staleDays: 7,
			createdAt: "2026-11-01T00:00:00.000Z",
			...(device ? { device } : {}),
		});

		it("resolves a paired host's transcript to the host's bot, never a same-named one of this computer", () => {
			const bots = [bot("mine"), bot("theirs", "pc-b")];
			expect(botNamed(bots, "parity BOT", "pc-b")?.id).toBe("theirs");
			expect(botNamed(bots, "Parity bot")?.id).toBe("mine");
			expect(botNamed(bots, "Parity bot", "pc-c")).toBeUndefined();
		});
	});
});
