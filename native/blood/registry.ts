import { ipcBackendKey, ipcBackendsEqual } from "../../src/shared/account-channels";
import { backends } from "./routes";
import type { Compare } from "./verify";

export function verifyRegistry(compare: Compare) {
	const values = [null, ...backends];
	compare(
		"registry_backend",
		values.flatMap(a => values.map(b => ({ a, b }))),
		({ a, b }) => ({ key: a ? ipcBackendKey(a) : null, equal: ipcBackendsEqual(a, b) }),
	);
}
