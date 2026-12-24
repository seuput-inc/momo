import type { Mesh } from "three";
import { describe, expect, it } from "vitest";
import { parseModel } from "./formats";

const stl = (normal: string) =>
	new TextEncoder().encode(
		`solid part\nfacet normal ${normal}\nouter loop\nvertex 0 0 0\nvertex 1 0 0\nvertex 0 1 0\nendloop\nendfacet\nendsolid part\n`,
	);

async function normals(facet: string): Promise<number[]> {
	const { root } = await parseModel({
		format: "stl",
		bytes: stl(facet).buffer,
		name: "part.stl",
		side: async () => new Uint8Array(),
	});
	return [...(root as Mesh).geometry.getAttribute("normal").array];
}

describe("an STL's facets", () => {
	it("work out which way they face when the file writes 0 0 0, so the part is lit and not black", async () => {
		expect(await normals("0 0 0")).toEqual([0, 0, 1, 0, 0, 1, 0, 0, 1]);
	});

	it("keep the way the file says they face", async () => {
		expect(await normals("0 1 0")).toEqual([0, 1, 0, 0, 1, 0, 0, 1, 0]);
	});
});
