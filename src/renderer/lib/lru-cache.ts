/** Window-local reusable results. Bound both the number of keys and, for large strings, the
 * total retained characters. Eviction never invalidates a result a mounted view still uses. */
export class LruCache<T> {
	readonly #entries = new Map<string, { value: T; weight: number }>();
	#weight = 0;

	readonly #limit: number;
	readonly #budget: number;

	constructor(limit: number, budget = Infinity) {
		this.#limit = limit;
		this.#budget = budget;
	}

	get(key: string): T | undefined {
		const entry = this.#entries.get(key);
		if (!entry) return undefined;
		this.#entries.delete(key);
		this.#entries.set(key, entry);
		return entry.value;
	}

	delete(key: string): void {
		const entry = this.#entries.get(key);
		if (entry) this.#weight -= entry.weight;
		this.#entries.delete(key);
	}

	set(key: string, value: T, weight = 1): void {
		this.delete(key);
		if (weight > this.#budget) return;
		this.#entries.set(key, { value, weight });
		this.#weight += weight;
		while (this.#entries.size > this.#limit || this.#weight > this.#budget) {
			const oldest = this.#entries.keys().next();
			if (oldest.done) break;
			this.delete(oldest.value);
		}
	}
}
