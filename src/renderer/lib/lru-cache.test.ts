import { expect, it } from "vitest";
import { LruCache } from "./lru-cache";

it("drops least recently read entries to meet both limits, accounting for replacements and failures", () => {
	const cache = new LruCache<string>(2, 10);
	cache.set("a", "first", 4);
	cache.set("b", "second", 3);
	expect(cache.get("a")).toBe("first");
	cache.set("c", "third", 2);
	expect(cache.get("b")).toBeUndefined();
	cache.set("a", "new", 8);
	expect(cache.get("c")).toBe("third");
	cache.set("d", "fourth", 9);
	expect(cache.get("a")).toBeUndefined();
	expect(cache.get("c")).toBeUndefined();
	cache.set("excess", "large", 11);
	expect(cache.get("excess")).toBeUndefined();
	expect(cache.get("d")).toBe("fourth");
	cache.delete("d");
	cache.set("a", "last", 10);
	expect(cache.get("a")).toBe("last");
});
