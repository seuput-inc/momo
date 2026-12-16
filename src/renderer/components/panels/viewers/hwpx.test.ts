import JSZip from "jszip";
import { describe, expect, it } from "vitest";
import { readHwpx } from "./hwpx";
import { openPackage, parseXml } from "./ooxml";

async function archive(parts: Record<string, string | Uint8Array>) {
	const zip = new JSZip();
	for (const [path, data] of Object.entries(parts)) zip.file(path, data);
	return zip.generateAsync({ type: "uint8array", compression: "DEFLATE" });
}

const section = (body: string) => `<hs:sec><hp:p><hp:run>${body}</hp:run></hp:p></hs:sec>`;
const pic = (id: string) => `<hp:pic><hc:img binaryItemIDRef="${id}"/></hp:pic>`;
const paragraph = (text: string) => ({ kind: "paragraph", text });
const png = new Uint8Array([0x89, 0x50, 0x4e, 0x47, 13, 10, 26, 10]);

describe("HWPX", () => {
	it("reads runs, cell paragraphs and embedded images in numeric section order", async () => {
		const file = await archive({
			"Contents/section10.xml": section("<hp:t>끝</hp:t>"),
			"Contents/section2.xml": section(`
				<hp:t>안녕</hp:t></hp:run><hp:run><hp:t>하세요 &amp; <hp:lineBreak/>반가워요</hp:t>
				<hp:tbl><hp:tr>
					<hp:tc><hp:subList><hp:p><hp:run><hp:t>사진</hp:t></hp:run></hp:p>
						<hp:p><hp:run>${pic("photo")}</hp:run></hp:p></hp:subList></hp:tc>
					<hp:tc/>
				</hp:tr></hp:tbl>
				<hp:t>다음</hp:t>${pic("image2")}`),
			"Contents/content.hpf": '<opf:manifest><opf:item id="photo" href="BinData/example.png"/></opf:manifest>',
			"BinData/example.png": png,
			"BinData/image2.png": png,
			"Preview/PrvText.txt": "old preview",
		});
		expect(await readHwpx(file)).toEqual([
			paragraph("안녕하세요 & \n반가워요"),
			{
				kind: "table",
				rows: [[[paragraph("사진"), { kind: "image", name: "example.png", mime: "image/png", data: png }], []]],
			},
			paragraph("다음"),
			{ kind: "image", name: "image2.png", mime: "image/png", data: png },
			paragraph("끝"),
		]);
	});

	it("leaves markup inert and skips external, non-BinData and vector pictures", async () => {
		const file = await archive({
			"Contents/section0.xml": section(
				`<hp:t>&lt;html&gt;</hp:t><script>ignored</script>${pic("net")}${pic("other")}${pic("script")}`,
			),
			"Contents/content.hpf": `<opf:manifest>
				<opf:item id="net" href="https://example.com/net.png"/>
				<opf:item id="other" href="Other/other.png"/>
			</opf:manifest>`,
			"BinData/net.png": png,
			"Other/other.png": png,
			"BinData/script.svg": "<svg><script/></svg>",
		});
		expect(await readHwpx(file)).toEqual([paragraph("<html>")]);
	});

	it("prefers the text preview when a section fails and keeps surviving content if there is no preview", async () => {
		const parts = {
			"Contents/section0.xml": section("<hp:t>first</hp:t>"),
			"Contents/section1.xml": "<hs:sec><hp:p><hp:t>broken</hp:p>",
		};
		expect(
			await readHwpx(await archive({ ...parts, "Preview/PrvText.txt": "미리보기", "Preview/PrvImage.png": png })),
		).toEqual([paragraph("미리보기")]);
		expect(await readHwpx(await archive(parts))).toEqual([paragraph("first")]);
	});

	it("uses the preview image for an empty or deeply nested document", async () => {
		for (const xml of [
			section(""),
			`${section("<hp:t>partial</hp:t>")}<extra/>`,
			section(`${"<hp:run>".repeat(70)}<hp:t>nested</hp:t>${"</hp:run>".repeat(70)}`),
		]) {
			const file = await archive({
				"Contents/section0.xml": xml,
				"Preview/PrvText.txt": " ",
				"Preview/PrvImage.png": png,
			});
			expect(await readHwpx(file)).toEqual([{ kind: "image", name: "PrvImage.png", mime: "image/png", data: png }]);
		}
	});

	it("bounds repeated pictures without dropping the rest of the paragraph", async () => {
		const file = await archive({
			"Contents/section0.xml": section(`${pic("stamp").repeat(100)}<hp:t>끝</hp:t>`),
			"BinData/stamp.png": png,
		});
		const blocks = await readHwpx(file);
		expect(blocks.filter(block => block.kind === "image")).toHaveLength(64);
		expect(blocks.at(-1)).toEqual(paragraph("끝"));
	});

	it("falls back to text without any sections and to the image if the text is damaged", async () => {
		const file = await archive({ "Preview/PrvText.txt": "본문" });
		expect(await readHwpx(file)).toEqual([paragraph("본문")]);
		const damaged = await archive({ "Preview/PrvText.txt": new Uint8Array([0xff]), "Preview/PrvImage.png": png });
		expect(await readHwpx(damaged)).toMatchObject([{ kind: "image", data: png }]);
	});
});

describe("bounded Office parts", () => {
	it("counts both elements and text against one budget across trees", () => {
		const budget = { nodesLeft: 2, maxDepth: 4 };
		parseXml("<t>abc</t>", budget);
		expect(() => parseXml("<p/>", budget)).toThrow(RangeError);
	});

	it("keeps only the requested text prefix and rejects incomplete binary parts", async () => {
		const pkg = await openPackage(await archive({ "a.xml": "a".repeat(32_768), "b.png": png }));
		expect(await pkg.text("a.xml", 5)).toEqual({ text: "aaaaa", complete: false });
		expect(await pkg.bytes("a.xml", 100)).toBeNull();
		expect(await pkg.bytes("b.png", png.length - 1)).toBeNull();
		expect(await pkg.bytes("b.png", png.length)).toEqual(png);
	});
});
