/** A locked-down profile can throw even when accessing the storage object. */
export function localStore(): Storage | null {
	try {
		return globalThis.localStorage ?? null;
	} catch {
		return null;
	}
}

export function sessionStore(): Storage | undefined {
	try {
		return globalThis.sessionStorage;
	} catch {
		return undefined;
	}
}

export function readEntries<T>(store: Storage | undefined, key: string, isEntry: (value: unknown) => value is T): T[] {
	try {
		const raw = store?.getItem(key);
		const parsed: unknown = raw ? JSON.parse(raw) : null;
		return Array.isArray(parsed) ? parsed.filter(isEntry) : [];
	} catch {
		return [];
	}
}

/** Call after reinserting the newest key. Keep the same bound in memory even when the write fails. */
export function saveSessionHistory(key: string, entries: Map<string, unknown> | Set<string>, limit: number): void {
	for (const oldest of entries.keys()) {
		if (entries.size <= limit) break;
		entries.delete(oldest);
	}
	try {
		sessionStore()?.setItem(key, JSON.stringify([...entries]));
	} catch {
		// The page still has the entries in memory.
	}
}
