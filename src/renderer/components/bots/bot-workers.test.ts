import { afterEach, expect, it } from "vitest";
import type { HostView, RemoteState } from "../../../shared/ipc-types";
import { useRemoteStore } from "../../stores/remote";
import { resolveWorkerOpenTarget } from "./bot-workers";

const host = (deviceId: string): HostView => ({ deviceId, name: deviceId, state: "online", platform: "darwin" });

afterEach(() => useRemoteStore.setState({ state: null }));

it("opens a worker on the computer it runs on, never at its path on another one (#762)", () => {
	const worker = { session: "/s/work.jsonl", cwd: "/w/755" };
	const open = (device?: string) => ({
		kind: "open",
		cwd: worker.cwd,
		sessionPath: worker.session,
		...(device && { device }),
	});
	useRemoteStore.setState({ state: { hosts: [host("desk"), host("mini")] } as RemoteState });
	// This computer's bot: its workers run here or on a computer it opened them on.
	expect(resolveWorkerOpenTarget(worker, {})).toEqual(open());
	expect(resolveWorkerOpenTarget({ ...worker, device: "mini" }, {})).toEqual(open("mini"));
	// A paired computer's bot: its workers run there or on a third one, which must be paired with this one too.
	expect(resolveWorkerOpenTarget(worker, { device: "desk" })).toEqual(open("desk"));
	expect(resolveWorkerOpenTarget({ ...worker, device: "mini" }, { device: "desk" })).toEqual(open("mini"));
	expect(resolveWorkerOpenTarget({ ...worker, device: "studio" }, { device: "desk" })).toBeNull();
});
