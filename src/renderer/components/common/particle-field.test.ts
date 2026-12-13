import { describe, expect, it } from "vitest";
import { fieldParticles, logShare, particleLayers } from "./particle-field";

describe("a field's particles", () => {
	it("are the same for the same seed, differ between seeds, and stay inside the box", () => {
		const first = fieldParticles("item-a", 18);
		expect(fieldParticles("item-a", 18)).toEqual(first);
		expect(fieldParticles("item-b", 18)).not.toEqual(first);
		expect(first).toHaveLength(18);
		for (const particle of first) {
			expect(particle.x).toBeGreaterThanOrEqual(0);
			expect(particle.x).toBeLessThan(1);
			expect(particle.y).toBeGreaterThanOrEqual(0.12);
			expect(particle.y).toBeLessThanOrEqual(0.88);
			expect(particle.alpha).toBeGreaterThanOrEqual(0.55);
			expect(particle.alpha).toBeLessThanOrEqual(1);
		}
		expect(new Set(first.map(particle => particle.x)).size).toBe(18);
	});

	it("keep every earlier particle in place as the count grows, and clamp the count", () => {
		const few = fieldParticles("item-a", 5);
		const many = fieldParticles("item-a", 14);
		expect(many.slice(0, 5)).toEqual(few);
		expect(few.every(particle => particle.depth <= 1)).toBe(true);
		expect(fieldParticles("item-a", 400)).toHaveLength(18);
		expect(fieldParticles("item-a", -3)).toEqual([]);
	});
});

describe("a field's scales", () => {
	it("shares a figure between two marks by its logarithm, and counts the depths a count reaches", () => {
		expect(logShare(undefined, 10, 1000)).toBe(0);
		expect(logShare(10, 10, 1000)).toBe(0);
		expect(logShare(100, 10, 1000)).toBeCloseTo(0.5, 5);
		expect(logShare(5000, 10, 1000)).toBe(1);
		expect([0, 4, 5, 10, 18].map(particleLayers)).toEqual([1, 1, 2, 3, 3]);
	});
});
