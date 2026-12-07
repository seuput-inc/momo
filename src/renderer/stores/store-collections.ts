export function appendToGroup<T>(groups: Map<string, T[]>, id: string, value: T): void {
	const group = groups.get(id);
	if (group) group.push(value);
	else groups.set(id, [value]);
}

export function withoutKey<T>(entries: Readonly<Record<string, T>>, key: string): Record<string, T> {
	const { [key]: _removed, ...rest } = entries;
	return rest;
}
