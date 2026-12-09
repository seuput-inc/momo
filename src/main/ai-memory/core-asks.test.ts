/**
 * How main tells the core to start omp for a model call (`ompLaunchOf`): the Credit use switch goes with every such
 * omp (omp-launch.ts `creditSpendRun`), read at each launch, because none of them has a bridge to apply it.
 */
import { join } from "node:path";
import { describe, expect, it } from "vitest";
import { creditSpendRun } from "../omp-launch";
import { configureModelRuns, ompLaunchOf } from "./core-asks";

describe("ompLaunchOf", () => {
	it("starts omp as it did until main names the switch, then carries its extension and its state as it stands", () => {
		const bare = ompLaunchOf("/bin/omp");
		expect(bare.bin).toBe("/bin/omp");
		expect(bare.args).toBeUndefined();
		// The core lays the spawn environment, omp's folders on PATH and telemetry off under it (`omp_run_env`).
		expect(bare.env.PATH).toBeUndefined();
		expect(bare.env.OTEL_SDK_DISABLED).toBeUndefined();

		let enabled = false;
		configureModelRuns(() => creditSpendRun("/bridge", enabled));
		const off = ompLaunchOf("/bin/omp");
		expect(off.args).toEqual(["-e", join("/bridge", "credit-spend-run.ts")]);
		expect(off.env.MOMO_CREDIT_SPEND).toBe("0");
		enabled = true;
		expect(ompLaunchOf("/bin/omp").env.MOMO_CREDIT_SPEND).toBe("1");
	});
});
