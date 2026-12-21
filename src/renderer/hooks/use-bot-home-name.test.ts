import { describe, expect, it } from "vitest";
import type { ListedBotsState } from "../../shared/items-v2";
import { type SessionTab, tabChipLabel } from "../stores/tabs";
import { botHomeName } from "./use-bot-home-name";

type ListedBot = ListedBotsState["bots"][number];

const bot = (id: string, name: string, home: string, device?: string) =>
	({ id, name, home, device }) as unknown as ListedBot;

const tab = (id: string, sessionPath: string, device?: string): SessionTab =>
	({ id, cwd: "/bots/home", kind: "agent", status: "ready", sessionPath, device }) as unknown as SessionTab;

describe("botHomeName", () => {
	const bots = [
		bot("b1", "모모", "/bots/momo/home.jsonl"),
		bot("b2", "유유", "/bots/yuyu/home.jsonl"),
		// Another computer's bot whose home path happens to match a local bot's.
		bot("b3", "유유 맥북", "/bots/yuyu/home.jsonl", "mac-1"),
	];

	it("names a home chat tab by its own computer's bot", () => {
		expect(botHomeName(tab("t1", "/bots/momo/home.jsonl"), bots)).toBe("모모");
		expect(botHomeName(tab("t2", "/bots/yuyu/home.jsonl"), bots)).toBe("유유");
		expect(botHomeName(tab("t3", "/bots/yuyu/home.jsonl", "mac-1"), bots)).toBe("유유 맥북");
	});

	it("leaves a bot's other chats and project sessions unnamed", () => {
		expect(botHomeName(tab("t4", "/bots/momo/side.jsonl"), bots)).toBeUndefined();
		expect(botHomeName(tab("t5", "/bots/momo/home.jsonl", "mac-1"), bots)).toBeUndefined();
		expect(botHomeName(undefined, bots)).toBeUndefined();
	});

	it("names a paired native home while only its id is known and respects a different current path", () => {
		const home = bot("b", "스풋게임즈", "thread_home", "studio");
		const saved = { ...tab("old", "thread_side", "studio"), sessionId: "thread_home" };
		expect(botHomeName({ ...saved, sessionPath: undefined }, [home])).toBe(home.name);
		expect(botHomeName(saved, [home])).toBeUndefined();
	});

	it("gives each home chat tab in the strip its bot's name", () => {
		const tabs = [
			tab("t1", "/bots/momo/home.jsonl"),
			tab("t2", "/bots/yuyu/home.jsonl"),
			tab("t3", "/bots/yuyu/home.jsonl", "mac-1"),
			{ ...tab("t4", "/bots/momo/side.jsonl"), title: "Side chat" },
		];
		const rowOf = (entry: SessionTab) => {
			const homeName = botHomeName(entry, bots);
			return homeName ? { title: null, homeName } : undefined;
		};
		expect(tabs.map(entry => tabChipLabel(entry, tabs, rowOf))).toEqual([
			"모모 Home chat",
			"유유 Home chat",
			"유유 맥북 Home chat",
			"Side chat",
		]);
	});

	it("names a home chat after its bot over the title it first got, and follows a rename", () => {
		// A Home that was titled by its first exchange ("첫 인사") reads as its bot's home chat.
		const home = { ...tab("t1", "/bots/yuyu/home.jsonl"), title: "첫 인사" };
		const rowOf = (list: ListedBot[]) => (entry: SessionTab) => {
			const homeName = botHomeName(entry, list);
			return homeName ? { title: "첫 인사", homeName } : undefined;
		};
		expect(tabChipLabel(home, [home], rowOf(bots))).toBe("유유 Home chat");
		const renamed = bots.map(entry => (entry.id === "b2" ? { ...entry, name: "유진" } : entry));
		expect(tabChipLabel(home, [home], rowOf(renamed))).toBe("유진 Home chat");
	});
});
