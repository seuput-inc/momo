/** A binary glTF of one tetrahedron. */
export function tetrahedron(): Buffer {
	const points = [0, 1, 0, -1, -1, 1, 1, -1, 1, 0, -1, -1];
	const faces = [0, 1, 2, 0, 2, 3, 0, 3, 1, 1, 3, 2];
	const bin = Buffer.alloc(points.length * 4 + faces.length * 2);
	points.forEach((value, index) => {
		bin.writeFloatLE(value, index * 4);
	});
	faces.forEach((value, index) => {
		bin.writeUInt16LE(value, points.length * 4 + index * 2);
	});
	const json = JSON.stringify({
		asset: { version: "2.0" },
		scene: 0,
		scenes: [{ nodes: [0] }],
		nodes: [{ mesh: 0 }],
		meshes: [{ primitives: [{ attributes: { POSITION: 0 }, indices: 1 }] }],
		accessors: [
			{ bufferView: 0, componentType: 5126, count: 4, type: "VEC3", min: [-1, -1, -1], max: [1, 1, 1] },
			{ bufferView: 1, componentType: 5123, count: faces.length, type: "SCALAR" },
		],
		bufferViews: [
			{ buffer: 0, byteOffset: 0, byteLength: points.length * 4 },
			{ buffer: 0, byteOffset: points.length * 4, byteLength: faces.length * 2 },
		],
		buffers: [{ byteLength: bin.length }],
	});
	const text = Buffer.from(json.padEnd(Math.ceil(json.length / 4) * 4));
	const chunk = (type: number, data: Buffer) => {
		const head = Buffer.alloc(8);
		head.writeUInt32LE(data.length, 0);
		head.writeUInt32LE(type, 4);
		return Buffer.concat([head, data]);
	};
	const body = Buffer.concat([chunk(0x4e4f534a, text), chunk(0x004e4942, bin)]);
	const head = Buffer.alloc(12);
	head.writeUInt32LE(0x46546c67, 0);
	head.writeUInt32LE(2, 4);
	head.writeUInt32LE(12 + body.length, 8);
	return Buffer.concat([head, body]);
}
