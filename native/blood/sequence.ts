import { mock } from "bun:test";
import { strictEqual } from "node:assert/strict";
import { mkdirSync } from "node:fs";
import { join } from "node:path";
import type { TestSpecification, Vitest } from "vitest/node";
import * as stage from "../../scripts/vitest-native-stage";

interface Spec {
	native: boolean;
	failed: boolean;
	ms: number;
}

// Call the original sorter without letting its staging hint launch Cargo.
export async function sequenceCases(output: string) {
	const cases: { cold: boolean; specs: Spec[] }[] = [];
	const expected: number[][] = [];
	const startNativeStage = mock(() => {});
	const dependencies = { ...stage, startNativeStage };
	mock.module("../../scripts/vitest-native-stage", () => dependencies);
	mock.module("../../scripts/run-temp", () => ({ claimRunTemp: () => output }));
	try {
		const { CostSequencer } = await import("../../scripts/vitest-sequencer");
		for (const cold of [false, true]) {
			const root = join(output, cold ? "cold" : "warm");
			if (!cold) mkdirSync(join(root, ".cache", "momo-bin"), { recursive: true });
			for (let seed = 0; seed < 80; seed++) {
				const specs = Array.from({ length: seed % 13 }, (_, i) => ({
					native: (i + seed) % 3 === 0,
					failed: (i * 3 + seed) % 5 < 2,
					ms: ((i * seed) % 7) * 1.25,
				}));
				const files = specs.map(({ native }) => {
					const file = native ? "scripts/build-lock.test.ts" : "scripts/synthetic.test.ts";
					strictEqual(stage.needsNative(file, false), native);
					return { moduleId: join(root, file) } as TestSpecification;
				});
				const sequencer = new CostSequencer({
					config: { root },
					cache: {
						getTestSpecificationResult(file: TestSpecification) {
							const { failed, ms } = specs[files.indexOf(file)];
							return { failed, duration: ms };
						},
					},
				} as Vitest);
				startNativeStage.mockClear();
				const sorted = await sequencer.sort([...files]);
				strictEqual(startNativeStage.mock.calls.length, Number(specs.some(spec => spec.native)));
				expected.push(sorted.map(file => files.indexOf(file)));
				cases.push({ cold, specs });
			}
		}
	} finally {
		mock.restore();
	}
	return { cases, expected };
}
