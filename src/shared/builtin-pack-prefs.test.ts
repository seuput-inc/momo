import { readFileSync } from "node:fs";
import { join } from "node:path";
import { describe, expect, it } from "vitest";
import { ECC_PREF } from "./ecc";
import { PSTACK_PREF } from "./pstack";

describe("the built-in pack switches", () => {
	it("store under the keys the core reads when it launches a session", () => {
		expect(ECC_PREF).toBe("ecc");
		expect(PSTACK_PREF).toBe("pstack");
		// The core skips each of these packs whose pref of the same name is a stored `false`.
		const core = readFileSync(join(__dirname, "../../native/momo/crates/core/src/pool/desktop_launch.rs"), "utf8");
		const packs = /const OPTIONAL_PACKS: [^=]+= \[([^\]]*)\]/.exec(core)?.[1] ?? "";
		expect([...packs.matchAll(/"([^"]+)"/g)].map(match => match[1]).sort()).toEqual([ECC_PREF, PSTACK_PREF]);
	});
});
