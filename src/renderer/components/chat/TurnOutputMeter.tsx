/** One decimal below 10 tokens/s ("4.7"), whole numbers above ("63"). */
export function formatTokenRate(rate: number): string {
	return rate < 10 ? rate.toFixed(1) : String(Math.round(rate));
}
