/**
 * The model catalog (the picker's list, the provider rows) and a session's model selection (the composer chip),
 * kept as snapshots (`lib/snapshot-cache.ts`, kind `models`) so the picker opens on its last list and the chip
 * names the model before the tab's omp has answered `get_state`. The live reads replace them in place; the
 * catalog generation is never restored, so a live read always wins the generation check.
 */
import { isClaudeKeyProvider } from "../../../resources/gui-bridge/claude-key-id";
import { codexAccountAccess } from "../../../resources/gui-bridge/codex-picker-contracts";
import { concreteModel, concreteModels } from "../../shared/model-restore";
import type { ModelInfo, ProviderInfo } from "../../shared/rpc-types";
import { chosenModelOf, type ModelSelection, type ModelStore } from "../stores/model";
import { type SnapshotWrite, snapshotNs, snapshots } from "./snapshot-cache";

export const MODEL_WRITE_DELAY_MS = 1500;

interface CatalogSnapshot {
	availableModels: ModelInfo[];
	providers: ProviderInfo[];
}

type SeedTarget = { getState(): ModelStore; setState(patch: Partial<ModelStore>): void };

const SELECTION_FIELDS = [
	"model",
	"thinkingLevel",
	"thinkingConfigured",
	"availableThinkingLevels",
	"fastModeSupported",
	"fastModeEnabled",
	"fastModeActive",
	"ultrafastSupported",
	"ultrafastEnabled",
	"slowModeSupported",
	"slowModeEnabled",
	"slowModeScope",
] as const satisfies readonly (keyof ModelSelection)[];

const selectionKey = (sessionKey: string) => `sel:${sessionKey}`;

/** One synchronous tab listing shares immutable catalog rows per machine. Never retain this across listings. */
export type ModelSeedBatch = Map<string, CatalogSnapshot | null>;

function readCatalog(ns: string): CatalogSnapshot | null {
	const catalog = snapshots().read<CatalogSnapshot>("models", ns, "catalog")?.value;
	if (!catalog || !Array.isArray(catalog.availableModels)) return null;
	return {
		availableModels: concreteModels(catalog.availableModels).map(row =>
			row.pickerAvailability || codexAccountAccess(row) || isClaudeKeyProvider(row.provider)
				? { ...row, pickerAvailability: "account-unverified" }
				: row,
		),
		providers: Array.isArray(catalog.providers) ? catalog.providers : [],
	};
}

/** Paint the last catalog and (when the session is known) its last selection into a store nothing has filled. */
export function seedModelStore(
	store: SeedTarget,
	device: string | undefined,
	sessionKey: string | null,
	batch?: ModelSeedBatch,
): void {
	const state = store.getState();
	const ns = snapshotNs(device);
	if (state.availableModels.length === 0 && state.providers.length === 0) {
		let catalog = batch?.get(ns);
		if (catalog === undefined) {
			catalog = readCatalog(ns);
			batch?.set(ns, catalog);
		}
		if (catalog) store.setState(catalog);
	}
	if (state.model === null && sessionKey) {
		const selection = snapshots().read<Partial<ModelSelection>>("models", ns, selectionKey(sessionKey))?.value;
		const model = concreteModel(selection?.model);
		if (model) store.setState({ ...selection, model });
	}
}

export function writeModelSnapshot(device: string | undefined, sessionKey: string | null, state: ModelStore): void {
	const ns = snapshotNs(device);
	const writes: SnapshotWrite<CatalogSnapshot | Partial<ModelSelection>>[] = [];
	if (state.availableModels.length > 0) {
		const catalog = {
			availableModels: concreteModels(state.availableModels),
			providers: state.providers,
		};
		writes.push({ kind: "models", ns, key: "catalog", value: catalog });
	}
	const chosen = concreteModel(chosenModelOf(state));
	if (sessionKey && chosen) {
		const selection: Partial<ModelSelection> = {};
		for (const field of SELECTION_FIELDS) Object.assign(selection, { [field]: state[field] });
		// A fallback that answers is never what the session reopens on: the next first frame names the person's model.
		selection.model = chosen;
		writes.push({ kind: "models", ns, key: selectionKey(sessionKey), value: selection });
	}
	if (writes.length) snapshots().writeBatch(writes);
}
