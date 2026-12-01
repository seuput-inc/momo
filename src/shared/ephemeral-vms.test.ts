import { describe, expect, it } from "vitest";
import { EMPTY_VMS_STATE, parseVmsState, type VmInstance, type VmRecipe, vmActions } from "./ephemeral-vms";

const recipe: VmRecipe = {
	id: "lima",
	name: "Lima",
	source: "user",
	commands: { create: ["c"], destroy: ["d"], stop: ["s"], resume: ["r"], status: ["q"] },
	timeoutSecs: 600,
	maxInstances: 2,
	fingerprint: "f",
	trusted: true,
	owned: 1,
};

function vm(overrides: Partial<VmInstance>): VmInstance {
	return {
		id: "vm-0000000000000001",
		recipe: "lima",
		status: "running",
		generation: 2,
		owned: true,
		orphan: false,
		createdAt: 1,
		updatedAt: 1,
		...overrides,
	};
}

describe("parseVmsState", () => {
	it("keeps what the core sent and drops anything malformed", () => {
		const state = parseVmsState({
			recipes: [
				{ ...recipe, commands: { create: ["c", 3], destroy: ["d"] } },
				{ id: "", commands: {} },
				{ id: "nocommands" },
			],
			instances: [
				vm({ op: "create", status: "creating" }),
				{ ...vm({}), status: "exploded" },
				{ ...vm({}), op: "shell" },
				"junk",
			],
			owned: 1,
			maxOwned: 16,
		});
		expect(state.recipes.map(entry => entry.id)).toEqual(["lima"]);
		expect(state.recipes[0]?.commands).toEqual({
			create: ["c"],
			destroy: ["d"],
			status: undefined,
			stop: undefined,
			resume: undefined,
		});
		expect(state.instances.map(entry => [entry.status, entry.op])).toEqual([
			["creating", "create"],
			["running", undefined],
		]);
		expect(state.owned).toBe(1);
		expect(parseVmsState(null)).toEqual(EMPTY_VMS_STATE);
		expect(parseVmsState({ owned: -3, recipes: "x" })).toEqual(EMPTY_VMS_STATE);
	});
});

describe("vmActions", () => {
	it("offers only the steps the core would take", () => {
		expect(vmActions(vm({}), recipe)).toEqual({
			cancel: false,
			stop: true,
			resume: false,
			refresh: true,
			destroy: true,
			dismiss: false,
		});
		expect(vmActions(vm({ status: "stopped" }), recipe)).toMatchObject({ stop: false, resume: true });
		// A create in flight can only be cancelled or destroyed.
		expect(vmActions(vm({ status: "creating", op: "create" }), recipe)).toEqual({
			cancel: true,
			stop: false,
			resume: false,
			refresh: false,
			destroy: true,
			dismiss: false,
		});
		// A failed create that was cleaned up holds nothing: it is dismissed, not destroyed.
		expect(vmActions(vm({ status: "failed", owned: false }), recipe)).toEqual({
			cancel: false,
			stop: false,
			resume: false,
			refresh: false,
			destroy: false,
			dismiss: true,
		});
		// A recipe that lost its approval runs nothing until approved again (the destroy is refused by the core too).
		expect(vmActions(vm({}), { ...recipe, trusted: false })).toMatchObject({ stop: false, refresh: false });
		// Without stop and resume commands there is nothing to stop.
		const plain = { ...recipe, commands: { create: ["c"], destroy: ["d"] } };
		expect(vmActions(vm({}), plain)).toMatchObject({ stop: false, refresh: false, destroy: true });
		// An orphan of a late create is being destroyed: nothing else.
		expect(vmActions(vm({ orphan: true, status: "destroying", op: "destroy" }), recipe)).toMatchObject({
			stop: false,
			destroy: false,
			dismiss: false,
		});
	});
});
