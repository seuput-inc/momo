import { describe, expect, it } from "vitest";
import { itemParticleField, PARTICLE_FULL_RATE, particleEnergy, particleRichness } from "./item-particles";

describe("an item's particle field from its figures", () => {
	it("only breathes with no rate: zero, missing, below the row's floor, or not a number", () => {
		for (const rate of [0, undefined, 0.04, -5, Number.NaN, Number.POSITIVE_INFINITY]) {
			const field = itemParticleField(rate, 300_000);
			expect(field.energy).toBe(0);
			expect(field.flow).toBe("idle");
			expect(field.periodMs).toBe(120_000);
		}
	});

	it("drifts faster, brighter and with more glow as tok/s rises, and reads the same past the full rate", () => {
		const fields = [0, 10, 40, 80].map(rate => itemParticleField(rate, 300_000));
		for (let index = 1; index < fields.length; index += 1) {
			const slower = fields[index - 1];
			const faster = fields[index];
			expect(faster?.energy).toBeGreaterThan(slower?.energy ?? 1);
			expect(faster?.periodMs).toBeLessThan(slower?.periodMs ?? 0);
			expect(faster?.glow).toBeGreaterThan(slower?.glow ?? 1);
			expect(faster?.opacity).toBeGreaterThan(slower?.opacity ?? 1);
			expect(faster?.flow).toBe("flowing");
		}
		expect(particleEnergy(10)).toBeCloseTo(0.315, 2);
		expect(particleEnergy(40)).toBeCloseTo(0.732, 2);
		expect(particleEnergy(PARTICLE_FULL_RATE)).toBe(1);
		expect(fields[3]?.periodMs).toBe(9000);
		expect(itemParticleField(400, 300_000)).toEqual(fields[3]);
		// The rate never changes how full the field is.
		expect(new Set(fields.map(field => field.count)).size).toBe(1);
	});

	it("fills by the token total's logarithm: light under 50k, three depths and the most dots from 10M", () => {
		expect(particleRichness(undefined)).toBe(0);
		expect(particleRichness(0)).toBe(0);
		expect(particleRichness(50_000)).toBe(0);
		expect(particleRichness(100_000)).toBeCloseTo(0.131, 2);
		expect(particleRichness(1_000_000)).toBeCloseTo(0.565, 2);
		expect(particleRichness(10_000_000)).toBe(1);
		expect(particleRichness(900_000_000)).toBe(1);
		const fields = [20_000, 100_000, 1_000_000, 10_000_000].map(tokens => itemParticleField(36, tokens));
		expect(fields.map(field => field.count)).toEqual([4, 6, 12, 18]);
		expect(fields.map(field => field.layers)).toEqual([1, 2, 3, 3]);
		// The total never changes the pace.
		expect(new Set(fields.map(field => field.periodMs)).size).toBe(1);
		expect(itemParticleField(36, 1e12)).toEqual(fields[3]);
	});

	it("stays quiet enough to read over at its strongest", () => {
		const field = itemParticleField(1000, 1e12);
		expect(field.opacity).toBeLessThanOrEqual(0.45);
		expect(field.glow).toBeLessThanOrEqual(1);
		expect(itemParticleField(0, 0).opacity).toBeGreaterThan(0.1);
	});
});
