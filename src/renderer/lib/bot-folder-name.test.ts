import { expect, it } from "vitest";
import { botFolderNames } from "./bot-folder-name";

it("uses the registered name on the owning computer even for old paths and names ending in -2", () => {
	const folder = "/fixture/.momo/bots/모모-2";
	const name = botFolderNames([
		{ folder: folder.normalize("NFD"), name: "모모" },
		{ folder, name: "Other-2", device: "host" },
		{ folder: "C:/User/.OMP/bots/old", name: "스풋", device: "pc" },
		{ folder: "/code/project-2", name: "Courier" },
	]);
	expect(name(folder)).toBe("모모");
	expect(name(folder, "host")).toBe("Other-2");
	expect(name("c:\\user\\.omp\\bots\\OLD\\", "pc")).toBe("스풋");
	expect(name(folder, "other")).toBeUndefined();
	expect(name(`${folder}/project`)).toBeUndefined();
	expect(name("/code/project-2")).toBeUndefined();
	expect(name("/other/.momo/bots/모모-2")).toBeUndefined();
});
