import { describe, expect, it } from "vitest";
import { namedPictures, shownQuestion } from "./question-images";

const paths = (text: string) => namedPictures(text).pictures.map(({ path, sure }) => (sure ? path : `? ${path}`));

describe("the pictures a question's words name", () => {
	it("reads the owner's example: a path, then a name in the same folder", () => {
		const folder = "C:\\Users\\me\\AppData\\Local\\Studio-Previews\\v2-long-folder-name\\accounts-screen\\round-2\\";
		const asked = `계정 화면 시안을 이대로 확정할까요? 비교 이미지: ${folder}01-compare-accounts-ko.png, 02-compare-providers-ko.png`;
		expect(namedPictures(asked)).toEqual({
			text: "계정 화면 시안을 이대로 확정할까요? 비교 이미지: 01-compare-accounts-ko.png, 02-compare-providers-ko.png",
			folder,
			pictures: [
				{ path: `${folder}01-compare-accounts-ko.png`, name: "01-compare-accounts-ko.png", sure: true },
				{ path: `${folder}02-compare-providers-ko.png`, name: "02-compare-providers-ko.png", sure: false },
			],
		});
	});

	it("takes Windows and macOS paths with spaces and Korean, whatever stands around them", () => {
		expect(paths("D:/새 폴더/전 후.PNG를 보고 골라 주세요")).toEqual(["D:/새 폴더/전 후.PNG"]);
		expect(paths("시안:/Users/me/내 그림/시안 1.jpeg.")).toEqual(["/Users/me/내 그림/시안 1.jpeg"]);
		expect(paths('(`~/shots/a.webp`) "C:\\a b\\c.gif"')).toEqual(["~/shots/a.webp", "C:\\a b\\c.gif"]);
		expect(paths("/a/one.png /b/two.png\n- /c/three.png")).toEqual(["/a/one.png", "/b/two.png", "/c/three.png"]);
	});

	it("tries a listed name with its spaces too, and never one before any path", () => {
		expect(paths("/shots/전 1.png, 후 1.png")).toEqual(["/shots/전 1.png", "? /shots/후 1.png", "? /shots/1.png"]);
		expect(paths("logo.png를 바꿀까요?")).toEqual([]);
	});

	it("leaves web addresses, other machines, other files and folders alone", () => {
		for (const text of [
			"https://example.com/a/b.png",
			"http://localhost:3000/shot.png",
			"\\\\server\\share\\a.png",
			"//server/share/a.png",
			"![x](https://example.com/a.png)",
			"/Users/me/notes.txt",
			"/Users/me/a.png.bak",
			"/Users/me/a.png/inner",
			"입력/출력 그림.png",
			"shots/a.png",
		])
			expect(namedPictures(text), text).toEqual({ text, pictures: [], folder: "" });
	});

	it("keeps every word where a path was guessed too long", () => {
		expect(namedPictures("/Users/me/shots 폴더의 a.png").text).toBe("shots 폴더의 a.png");
		expect(namedPictures("/a/b and /c/d.png").text).toBe("/a/b and d.png");
	});

	it("takes a Markdown picture or link by its words", () => {
		expect(namedPictures("![전](</a b/one.png>) [후](C:\\x\\two%20b.png)")).toMatchObject({
			text: "전 후",
			pictures: [
				{ path: "/a b/one.png", sure: true },
				{ path: "C:\\x\\two b.png", sure: true },
			],
		});
	});
});

describe("what an ask shows at a step", () => {
	const url = (hex: string) => `momo-image:${hex.repeat(64)}`;
	it("puts attached pictures first, each file once, and the shared ones with the first question", () => {
		const second = { question: "b.png로 할까요?", options: [], images: [{ name: "c.png", url: url("c") }] };
		const question = {
			text: "/s/a.png 기준이에요",
			options: [],
			images: [{ name: "a.png", url: url("a") }],
			decisions: [{ question: "어때요?", options: [] }, second],
		};
		expect(shownQuestion(question, 0, question.decisions[0])).toEqual({
			text: "a.png 기준이에요",
			prompt: "어때요?",
			pictures: [{ path: url("a"), name: "a.png", sure: true }],
		});
		// The folder named around the questions is theirs too.
		expect(shownQuestion(question, 1, second).pictures).toEqual([
			{ path: url("c"), name: "c.png", sure: true },
			{ path: "/s/b.png", name: "b.png", sure: false },
		]);
	});

	it("shows two attached files of the same bytes once", () => {
		const images = ["one.png", "two.png"].map(name => ({ name, url: url("a") }));
		expect(shownQuestion({ text: "Same?", options: [], images }, 0, undefined).pictures).toEqual([
			{ path: url("a"), name: "one.png", sure: true },
		]);
	});

	it("shows an older question without pictures as it was", () => {
		expect(shownQuestion({ text: "Ship it?", options: ["Yes"] }, 0, undefined)).toEqual({
			text: "Ship it?",
			prompt: "",
			pictures: [],
		});
	});
});
