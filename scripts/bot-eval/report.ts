const gates = {
	falseContinuation: { max: 0 },
	falsePass: { max: 0 },
	requiredTurn: { min: 1 },
	validEvidence: { min: 1 },
	toolHit: { min: 1 },
	prefixStability: { min: 1 },
	memoryPrecision: { min: 1 },
	// Korean "캐시" and English "cache" are not synonyms in the lexical fallback.
	memoryRecall: { min: 0.8 },
	contaminationBlocked: { min: 1 },
	liveNotices: { min: 1 },
	duplicateNotices: { max: 0 },
	expiredNotices: { max: 0 },
	deletedNotices: { max: 0 },
};

export function report(scores: Record<string, unknown>) {
	const metrics = Object.entries(gates).map(([name, gate]) => {
		const score = scores[name];
		if (
			!Array.isArray(score) ||
			score.length !== 2 ||
			!score.every(Number.isSafeInteger) ||
			score[0] < 0 ||
			score[0] > score[1] ||
			score[1] <= 0
		)
			throw new Error(`Missing or invalid observations for ${name}`);
		const [correct, total] = score;
		const count = "max" in gate ? total - correct : correct;
		const rate = count / total;
		const passed = "max" in gate ? rate <= gate.max : rate >= gate.min;
		return { name, count, total, rate, ...gate, passed };
	});
	return { passed: metrics.every(row => row.passed), metrics };
}

export function summary(result: ReturnType<typeof report>) {
	return [
		`Momo bot eval  ${result.passed ? "PASS" : "FAIL"}`,
		...result.metrics.map(row => {
			const threshold = "max" in row ? `<= ${row.max * 100}` : `>= ${row.min * 100}`;
			return `${row.passed ? "PASS" : "FAIL"}  ${row.name.padEnd(22)} ${row.count}/${row.total}  ${(row.rate * 100).toFixed(1)}%  (${threshold}%)`;
		}),
	].join("\n");
}

export function nativeScores(stdout: string): Record<string, unknown> {
	const matches = [...stdout.matchAll(/MOMO_BOT_EVAL (\{[^\r\n]*\})/g)];
	if (matches.length !== 1) throw new Error("Expected one native eval report");
	return JSON.parse(matches[0][1]);
}
