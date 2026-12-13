/** Round once for display, after averaging. Even a positive sample can round to zero. */
export function roundedBotRate(rate: number | undefined): number | undefined {
	if (rate === undefined || !Number.isFinite(rate)) return undefined;
	const rounded = Math.round(rate);
	return rounded > 0 ? rounded : undefined;
}
