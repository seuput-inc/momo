import { describe, expect, it } from "vitest";
import type { IpcFsReadImageResult } from "../../shared/ipc-types";
import { DevicesRig, showPeerTab } from "./test-devices";

describe("a paired host's reply pictures on this device", () => {
	it("revalidates on the selected host, evicts failures and passes through older hosts", async ({
		onTestFinished,
	}) => {
		const rig = new DevicesRig();
		onTestFinished(() => rig.dispose());
		const { a, b, hostId } = await rig.connected();
		const tab = await showPeerTab(a.userData, hostId, "/work");
		onTestFinished(tab.close);
		const read = async () => (await tab.invoke<IpcFsReadImageResult>("fs:read-image", "shot.png")).value;
		const asked: unknown[] = [];
		const file = { ok: true, mime: "image/png", size: 4, mtimeMs: 1000, dataUrl: "data:image/png;base64,AAAA" };
		b.services.call.mockImplementation(async (_peer, method, params) => {
			expect(method).toBe("fs.readImage");
			expect(params).toMatchObject({ rtab: "t1", cwd: "/work", path: "shot.png" });
			asked.push(params.known);
			return params.known?.mtimeMs === file.mtimeMs
				? { ok: true, unchanged: true, size: 4, dataUrl: null, mime: null }
				: file;
		});
		expect(await read()).toEqual(file);
		expect(await read()).toEqual(file);
		expect(asked).toEqual([undefined, { mtimeMs: 1000, size: 4 }]);
		Object.assign(file, { mtimeMs: 2000, dataUrl: "data:image/png;base64,BBBB" });
		expect(await read()).toEqual(file);
		expect(await read()).toEqual(file);
		expect(asked.at(-1)).toEqual({ mtimeMs: 2000, size: 4 });
		b.services.call.mockResolvedValueOnce({ ok: false, dataUrl: null, mime: null, size: 0, code: "file_not_found" });
		expect((await read()).ok).toBe(false);
		expect(await read()).toEqual(file);
		expect(asked.at(-1)).toBeUndefined();
		b.services.call.mockResolvedValueOnce({ ...file, mtimeMs: undefined });
		expect((await read()).mtimeMs).toBeUndefined();
		expect(await read()).toEqual(file);
		expect(asked.at(-1)).toBeUndefined();
	});
});
