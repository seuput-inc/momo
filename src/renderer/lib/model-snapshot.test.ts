import { afterEach, beforeAll, beforeEach, describe, expect, it } from "vitest";
import { CODEX_PROBE_TIMEOUT, codexPickerSequence, hasCodexProbe } from "../../../scripts/tooling/test-codex-picker";
import type { ModelInfo } from "../../shared/rpc-types";
import { createModelStore } from "../stores/model";
import { seedModelStore, writeModelSnapshot } from "./model-snapshot";
import { resetSnapshotsForTest, snapshots } from "./snapshot-cache";

class Memory {
	readonly map = new Map<string, string>();
	get length() {
		return this.map.size;
	}
	key(i: number) {
		return [...this.map.keys()][i] ?? null;
	}
	getItem(k: string) {
		return this.map.get(k) ?? null;
	}
	setItem(k: string, v: string) {
		this.map.set(k, v);
	}
	removeItem(k: string) {
		this.map.delete(k);
	}
}

const model = (id: string): ModelInfo => ({ id, name: id, provider: "p" }) as ModelInfo;

beforeEach(() => {
	Object.defineProperty(globalThis, "localStorage", { configurable: true, value: new Memory() });
	resetSnapshotsForTest();
});
afterEach(() => {
	Reflect.deleteProperty(globalThis, "localStorage");
	resetSnapshotsForTest();
});

describe("model snapshot", () => {
	// Stock's discovery runs in a Bun process of its own: once, here, not inside a test's own timeout.
	beforeAll(() => void (hasCodexProbe && codexPickerSequence()), CODEX_PROBE_TIMEOUT);

	it("seeds an empty store with the last catalog and the session's last selection, never the catalog generation", () => {
		const live = createModelStore();
		live.setState({ availableModels: [model("a"), model("b")], model: model("a"), catalogGeneration: 7 });
		writeModelSnapshot(undefined, "path:/s.jsonl", live.getState());
		const next = createModelStore();
		seedModelStore(next, undefined, "path:/s.jsonl");
		expect(next.getState().availableModels.map(m => m.id)).toEqual(["a", "b"]);
		expect(next.getState().model?.id).toBe("a");
		expect(next.getState().catalogGeneration).toBe(0);
	});

	it("restores the selected model, but not the last account's confirmation for the picker", () => {
		const selected = { provider: "openai-codex", id: "shared" };
		const verified = { ...selected, pickerAvailability: "account-verified" } as const;
		const local = { provider: "local-api", id: "shared" };
		const live = createModelStore();
		live.setState({ availableModels: [verified, local], model: selected });
		writeModelSnapshot(undefined, "path:/s", live.getState());

		const next = createModelStore();
		seedModelStore(next, undefined, "path:/s");
		expect(next.getState().model).toEqual(selected);
		expect(next.getState().availableModels).toEqual([
			{ ...selected, pickerAvailability: "account-unverified" },
			local,
		]);
	});

	it.skipIf(!hasCodexProbe)("does not restore an account A mixed route as authority after removing its key", () => {
		const { mixed } = codexPickerSequence();
		for (const row of mixed) expect(row).not.toHaveProperty("accountAccess");
		const alternate = { provider: "openai", id: "fixture-private" };
		const old = createModelStore();
		old.setState({ availableModels: [...mixed, alternate] });
		writeModelSnapshot(undefined, null, old.getState());
		const restored = createModelStore();
		seedModelStore(restored, undefined, null);
		expect(
			restored.getState().availableModels.filter(row => row.pickerAvailability !== "account-unverified"),
		).toEqual([alternate]);
	});

	it("marks legacy Codex subscription rows without hiding independent routes to the same model", () => {
		const subscription = {
			provider: "openai-codex",
			api: "openai-codex-responses",
			baseUrl: "https://chatgpt.com/backend-api",
			id: "shared",
			accountAccess: { fixture: {} },
		};
		const custom = { ...subscription, api: "openai-responses", baseUrl: "http://localhost:8080/v1" };
		const otherProvider = { ...subscription, provider: "local-api" };
		snapshots().write("models", "local", "catalog", {
			availableModels: [subscription, custom, otherProvider],
			providers: [],
		});

		const next = createModelStore();
		seedModelStore(next, undefined, null);
		expect(next.getState().availableModels.map(row => [row.provider, row.id, row.pickerAvailability])).toEqual([
			["openai-codex", "shared", "account-unverified"],
			["openai-codex", "shared", undefined],
			["local-api", "shared", undefined],
		]);
	});

	it("withholds old numbered Claude catalogs until a fresh key lookup without changing the saved selection", () => {
		const saved = { provider: "anthropic-api-key-2", id: "old-seed" };
		const live = createModelStore();
		live.setState({ availableModels: [saved], model: saved });
		writeModelSnapshot(undefined, "path:/explicit", live.getState());
		const next = createModelStore();
		seedModelStore(next, undefined, "path:/explicit");
		expect(next.getState().availableModels[0].pickerAvailability).toBe("account-unverified");
		expect(next.getState().model).toEqual(saved);
	});

	it("keeps selections per session and catalogs per host", () => {
		const live = createModelStore();
		live.setState({ availableModels: [model("a")], model: model("a") });
		writeModelSnapshot(undefined, "path:/one", live.getState());
		live.setState({ model: model("b") });
		writeModelSnapshot("dev-1", "path:/two", live.getState());
		const local = createModelStore();
		seedModelStore(local, undefined, "path:/two");
		expect(local.getState().model).toBeNull();
		expect(local.getState().availableModels.map(m => m.id)).toEqual(["a"]);
		const host = createModelStore();
		seedModelStore(host, "dev-1", "path:/two");
		expect(host.getState().model?.id).toBe("b");
		const other = createModelStore();
		seedModelStore(other, "dev-2", "path:/two");
		expect(other.getState().availableModels).toEqual([]);
	});

	it("does not overwrite what a store already shows", () => {
		const live = createModelStore();
		live.setState({ availableModels: [model("a")], model: model("a") });
		writeModelSnapshot(undefined, "path:/s", live.getState());
		const shown = createModelStore();
		shown.setState({ availableModels: [model("z")], model: model("z") });
		seedModelStore(shown, undefined, "path:/s");
		expect(shown.getState().availableModels.map(m => m.id)).toEqual(["z"]);
		expect(shown.getState().model?.id).toBe("z");
	});

	it("keeps the person's model, not a fallback that answers, for the session's next first frame", () => {
		const live = createModelStore();
		live.setState({ availableModels: [model("a"), model("b")], model: model("b"), chosenModel: model("a") });
		writeModelSnapshot(undefined, "path:/s", live.getState());
		const next = createModelStore();
		seedModelStore(next, undefined, "path:/s");
		expect(next.getState().model?.id).toBe("a");
		expect(next.getState().chosenModel).toBeNull();
	});
});
