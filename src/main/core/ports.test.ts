/**
 * Binary IPC framing over `CorePort` and `momo-core`'s `ipc.call`: verifies zero-overhead JSON pass-through and
 * exact `Uint8Array` round-trips (including empty `Uint8Array(0)` and nested buffers) against the real core binary.
 */
import { afterEach, describe, expect, it } from "vitest";
import { nativeBinPath } from "../native-bin";
import { IPC_POLICY } from "../web/ipc-policy";
import type { CoreIpcPortCall } from "../web/ipc-registry";
import { CorePort, packBinRefs, unpackBinRefs } from "./ports";
import { CoreProcess } from "./process";

const TEST_POLICY = {
	...IPC_POLICY,
	"test:ipc.record": { dir: "send", permission: "workspace", mode: "pass" },
	"test:ipc.recorded": { dir: "invoke", permission: "workspace", mode: "pass" },
	"test:ipc.echo-bin": { dir: "invoke", permission: "workspace", mode: "pass" },
};

describe("packBinRefs / unpackBinRefs", () => {
	it("leaves pure JSON payloads untouched with undefined bin", () => {
		const payload = { ok: true, items: [1, "two", null, { nested: false }] };
		const packed = packBinRefs(payload);
		expect(packed.bin).toBeUndefined();
		expect(packed.value).toBe(payload);
	});

	it("round-trips single, multiple, empty, Buffer, and ArrayBuffer binary leaves as exact Uint8Array", () => {
		const bytesA = new Uint8Array([0, 1, 127, 128, 255]);
		const bytesB = Buffer.from([10, 20, 30]);
		const empty = new Uint8Array(0);
		const ab = new Uint8Array([42, 43]).buffer;
		const payload = { ok: true, a: bytesA, nested: [{ b: bytesB, empty, ab }] };

		const packed = packBinRefs(payload);
		expect(packed.bin).toBeInstanceOf(Uint8Array);
		expect([...(packed.bin as Uint8Array)]).toEqual([0, 1, 127, 128, 255, 10, 20, 30, 42, 43]);
		expect(packed.value).toEqual({
			ok: true,
			a: { $binRef: [0, 5] },
			nested: [{ b: { $binRef: [5, 3] }, empty: { $binRef: [8, 0] }, ab: { $binRef: [8, 2] } }],
		});

		const unpacked = unpackBinRefs(packed.value, packed.bin as Uint8Array) as {
			ok: boolean;
			a: Uint8Array;
			nested: Array<{ b: Uint8Array; empty: Uint8Array; ab: Uint8Array }>;
		};
		expect(unpacked.ok).toBe(true);
		expect(unpacked.a).toBeInstanceOf(Uint8Array);
		expect([...unpacked.a]).toEqual([0, 1, 127, 128, 255]);
		expect(unpacked.nested[0]?.b).toBeInstanceOf(Uint8Array);
		expect([...(unpacked.nested[0]?.b ?? [])]).toEqual([10, 20, 30]);
		expect(unpacked.nested[0]?.empty).toBeInstanceOf(Uint8Array);
		expect(unpacked.nested[0]?.empty.byteLength).toBe(0);
		expect(unpacked.nested[0]?.ab).toBeInstanceOf(Uint8Array);
		expect([...(unpacked.nested[0]?.ab ?? [])]).toEqual([42, 43]);
	});

	it("preserves empty Uint8Array(0) with a 0-byte bin tail", () => {
		const packed = packBinRefs({ ok: false, data: new Uint8Array(0) });
		expect(packed.bin).toBeInstanceOf(Uint8Array);
		expect(packed.bin?.byteLength).toBe(0);
		expect(packed.value).toEqual({ ok: false, data: { $binRef: [0, 0] } });
		const unpacked = unpackBinRefs(packed.value, packed.bin as Uint8Array) as { ok: boolean; data: Uint8Array };
		expect(unpacked.data).toBeInstanceOf(Uint8Array);
		expect(unpacked.data.byteLength).toBe(0);
	});
});

describe("CorePort + momo-core binary IPC round-trip", () => {
	const cores: CoreProcess[] = [];
	const ports: CorePort[] = [];

	afterEach(async () => {
		for (const port of ports.splice(0)) port.close();
		await Promise.all(cores.splice(0).map(core => core.stop()));
	});

	function startCore(): CoreProcess {
		const core = new CoreProcess({ binary: () => nativeBinPath("momo-core"), log: () => {} });
		cores.push(core);
		return core;
	}

	it("round-trips Uint8Array payloads across fs:read-binary, fs:save-copy, fs:upload-to-host, and test:ipc.echo-bin", async () => {
		const core = startCore();
		await core.call("ipc.start", { policy: TEST_POLICY, testChannels: true });

		const uploaded: Array<{ name: string; bytes: number[]; isUint8Array: boolean }> = [];
		const port = new CorePort(
			{
				readBinary: (call: CoreIpcPortCall) => {
					const path = (call.args?.[0] as { path?: string } | undefined)?.path;
					if (path === "missing.bin") {
						return {
							ok: false,
							data: new Uint8Array(0),
							mime: "application/octet-stream",
							size: 0,
							truncated: false,
							error: "Missing",
						};
					}
					return {
						ok: true,
						data: new Uint8Array([0x89, 0x50, 0x4e, 0x47, 0x00, 0xff]),
						mime: "image/png",
						size: 6,
						truncated: false,
					};
				},
				saveCopy: () => ({
					ok: true,
					data: new Uint8Array([0x50, 0x4b, 0x03, 0x04]),
					mime: "application/zip",
					size: 4,
					truncated: false,
				}),
				uploadToHost: (call: CoreIpcPortCall) => {
					const payload = call.args?.[0] as { name: string; data: Uint8Array };
					uploaded.push({
						name: payload.name,
						bytes: [...payload.data],
						isUint8Array: payload.data instanceof Uint8Array,
					});
					return { ok: true, path: `/uploads/${payload.name}` };
				},
			},
			undefined,
			core,
		);
		ports.push(port);
		await core.call("fs.ipcPort", { port: port.id });

		const caller = { key: "w1", window: 1, connId: null, deviceId: null };

		// 1. fs:read-binary returning non-empty Uint8Array
		const readOk = await core.call<{ value: unknown }>("ipc.call", {
			caller,
			channel: "fs:read-binary",
			dir: "invoke",
			args: [{ path: "image.png" }],
		});
		expect(readOk.bin).toBeInstanceOf(Uint8Array);
		const readResult = unpackBinRefs(readOk.result.value, readOk.bin as Uint8Array) as {
			ok: boolean;
			data: Uint8Array;
			mime: string;
			size: number;
		};
		expect(readResult.ok).toBe(true);
		expect(readResult.mime).toBe("image/png");
		expect(readResult.data).toBeInstanceOf(Uint8Array);
		expect([...readResult.data]).toEqual([0x89, 0x50, 0x4e, 0x47, 0x00, 0xff]);

		// 2. fs:read-binary returning empty Uint8Array(0)
		const readEmpty = await core.call<{ value: unknown }>("ipc.call", {
			caller,
			channel: "fs:read-binary",
			dir: "invoke",
			args: [{ path: "missing.bin" }],
		});
		expect(readEmpty.bin).toBeInstanceOf(Uint8Array);
		expect(readEmpty.bin?.byteLength).toBe(0);
		const emptyResult = unpackBinRefs(readEmpty.result.value, readEmpty.bin as Uint8Array) as {
			ok: boolean;
			data: Uint8Array;
		};
		expect(emptyResult.ok).toBe(false);
		expect(emptyResult.data).toBeInstanceOf(Uint8Array);
		expect(emptyResult.data.byteLength).toBe(0);

		// 3. fs:save-copy returning binary bytes for a web caller
		const saveRes = await core.call<{ value: unknown }>("ipc.call", {
			caller: { key: "c1", window: -1, connId: "1", deviceId: "phone-1" },
			channel: "fs:save-copy",
			dir: "invoke",
			args: [{ path: "archive.zip" }],
		});
		expect(saveRes.bin).toBeInstanceOf(Uint8Array);
		const saved = unpackBinRefs(saveRes.result.value, saveRes.bin as Uint8Array) as { ok: boolean; data: Uint8Array };
		expect([...saved.data]).toEqual([0x50, 0x4b, 0x03, 0x04]);

		// 4. fs:upload-to-host sending Uint8Array in request bin tail -> handler receives genuine Uint8Array
		const uploadPacked = packBinRefs([{ name: "clip.bin", data: new Uint8Array([9, 8, 7, 0, 255]) }]);
		const uploadRes = await core.call<{ value: { ok: boolean; path: string } }>(
			"ipc.call",
			{
				caller,
				channel: "fs:upload-to-host",
				dir: "invoke",
				args: uploadPacked.value,
			},
			{ bin: uploadPacked.bin },
		);
		expect(uploadRes.bin).toBeNull();
		expect(uploadRes.result.value).toEqual({ ok: true, path: "/uploads/clip.bin" });
		expect(uploaded).toEqual([{ name: "clip.bin", bytes: [9, 8, 7, 0, 255], isUint8Array: true }]);

		// 5. test:ipc.echo-bin plumbing round-trip
		const echo = await core.call<{ value: unknown }>(
			"ipc.call",
			{ caller, channel: "test:ipc.echo-bin", dir: "invoke", args: [{ tag: "echo" }] },
			{ bin: new Uint8Array([1, 2, 3, 4]) },
		);
		expect(echo.result.value).toEqual([{ tag: "echo" }]);
		expect([...(echo.bin ?? [])]).toEqual([1, 2, 3, 4]);
	});
});
