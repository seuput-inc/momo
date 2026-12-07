function storage(): Storage | null {
	try {
		return typeof localStorage === "undefined" ? null : localStorage;
	} catch {
		return null;
	}
}

/** Every window of this origin shares the list. A missing store leaves the in-memory list usable. */
export function storedList<T>(key: string, isEntry: (value: unknown) => value is T) {
	return {
		read(): T[] | null {
			const store = storage();
			if (!store) return null;
			try {
				const parsed: unknown = JSON.parse(store.getItem(key) ?? "[]");
				return Array.isArray(parsed) ? parsed.filter(isEntry) : [];
			} catch {
				return [];
			}
		},
		write(list: T[], forStorage?: (entry: T) => T): boolean {
			try {
				const store = storage();
				if (store) {
					if (list.length === 0) store.removeItem(key);
					else store.setItem(key, JSON.stringify(forStorage ? list.map(forStorage) : list));
				}
				return true;
			} catch {
				return false;
			}
		},
		onChange(reload: () => void) {
			if (typeof window === "undefined" || typeof window.addEventListener !== "function") return;
			window.addEventListener("storage", event => {
				if (event.key === key || event.key === null) reload();
			});
		},
	};
}
