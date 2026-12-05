/** A host's test switches never cross into an agent or its shell. */
export function withoutTestEnv<T>(env: Record<string, T>): Record<string, T> {
	return Object.fromEntries(Object.entries(env).filter(([key]) => !key.toUpperCase().startsWith("MOMO_TEST_")));
}
