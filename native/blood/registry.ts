import { ipcBackendKey, ipcBackendsEqual } from "../../src/shared/account-channels";
import {
	type AccountModelDescriptor,
	enabledAccounts,
	type RegisteredAccount,
	withServableModels,
} from "../../src/shared/accounts";
import gated from "../momo/crates/agent/src/accounts/omp-registration-gated.json";
import { backends, registered } from "./routes";
import type { Compare } from "./verify";

export function verifyRegistry(compare: Compare) {
	const values = [null, ...backends];
	compare(
		"registry_backend",
		values.flatMap(a => values.map(b => ({ a, b }))),
		({ a, b }) => ({ key: a ? ipcBackendKey(a) : null, equal: ipcBackendsEqual(a, b) }),
	);
	type Row = Pick<RegisteredAccount, "backend" | "id" | "cachedModels" | "enabled" | "ompProviders" | "modelsSource">;
	const account = (row: Row): RegisteredAccount => ({ ...registered(row), ...row });
	const routes = ["omp", "google", "openai-codex", ...gated];
	const models: AccountModelDescriptor[] = routes.flatMap(provider =>
		[undefined, "", ...gated].map(subProvider => ({
			id: "nova",
			name: "Nova",
			provider,
			...(subProvider !== undefined && { subProvider }),
		})),
	);
	const legacy: AccountModelDescriptor[] = [
		{ id: "@default", name: "Role", provider: "omp" },
		{ id: "별", name: "기본 모델", provider: "demo", aliases: ["default"] },
	];
	const catalogs = [
		[],
		legacy,
		...models.map(model => [model]),
		[...models.slice(0, 5), ...legacy, ...models.slice(-3)],
	];
	const registrations = [undefined, [], ...gated.map(id => [id]), gated, ["google", "google"]];
	const samples = backends.filter(b => b.kind === "omp" || b.provider === "codex" || b.provider === "google");
	const rows: Row[] = samples.flatMap(backend =>
		registrations.flatMap(ompProviders =>
			catalogs.map(cachedModels => ({ id: "test", enabled: true, backend, ompProviders, cachedModels })),
		),
	);
	compare(
		"registry_models",
		rows.map(row => ({ row, gated })),
		({ row }) => {
			const original = account(row);
			const next = withServableModels(original);
			return { models: next.cachedModels, changed: next !== original };
		},
	);
	const stock = { kind: "omp" } as const;
	const cli = { kind: "provider_cli", provider: "codex" } as const;
	const api = { kind: "direct_api", provider: "open_ai" } as const;
	const roster: Row[] = [
		{ id: "first", backend: stock, enabled: true, cachedModels: [...legacy, ...models.slice(1, 4)] },
		{ id: "second", backend: cli, enabled: true, cachedModels: legacy },
		{ id: "third", backend: api, enabled: true, cachedModels: [models[0]] },
		{ id: "fourth", backend: stock, enabled: true, cachedModels: [], ompProviders: [] },
	];
	const batches: Row[][] = [
		[],
		...registrations.flatMap(ompProviders =>
			Array.from({ length: 1 << roster.length }, (_, mask) =>
				roster.map((row, i) => ({ ...row, enabled: Boolean(mask & (1 << i)), ...(i === 0 && { ompProviders }) })),
			),
		),
	];
	compare(
		"registry_enabled",
		batches.map(accounts => ({ accounts, gated })),
		({ accounts }) => {
			const originals = accounts.map(account);
			return enabledAccounts(originals).map(row => ({
				id: row.id,
				result: { models: row.cachedModels, changed: !originals.includes(row) },
			}));
		},
	);
}
