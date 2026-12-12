/**
 * Agent settings data for the Settings page: the schema, current values,
 * and provenance from the gui-bridge (get_settings_schema / get_settings),
 * loaded once per page visit and on sidecar reconnect, refreshed on
 * config_update. Sections read it through `useSettingsData()`; schema rows
 * write through set_setting themselves and report back via `onCommitted`.
 */

import { createContext, useCallback, useContext, useEffect, useMemo, useState } from "react";
import type { SettingProvenance, SettingsSchemaResult } from "../../../shared/rpc-types";
import { useTabPollKey } from "../../hooks/use-tab-poll";
import { useT } from "../../lib/i18n";
import { useTabRpc } from "../../lib/tab-rpc";
import { useMessagesStore } from "../../stores/messages";
import { useSessionStore } from "../../stores/session";
import { focusedSessionRuntime } from "../../stores/session-runtime-context";
import { toastError } from "../../stores/toast";

export type LoadState = "loading" | "error" | "ready";

interface SettingsResponseData {
	values?: Record<string, unknown>;
	provenance?: Record<string, SettingProvenance>;
	advisorEnabled?: boolean;
	advisorActive?: boolean;
}

export interface SettingsData {
	schema: SettingsSchemaResult | null;
	values: Record<string, unknown>;
	loadState: LoadState;
	loadError: string | null;
	sidecarReady: boolean;
	/** A turn, compaction, or foreground execution is running: never restart under it. */
	sidecarBusy: boolean;
	advisorActive: boolean | undefined;
	onCommitted: (path: string, value: unknown) => void;
	/** Re-read schema and values (and restart a dead sidecar). */
	retry: () => void;
}

const SettingsDataContext = createContext<SettingsData | null>(null);
export const SettingsDataProvider = SettingsDataContext.Provider;

export function useSettingsData(): SettingsData {
	const data = useContext(SettingsDataContext);
	if (!data) throw new Error("useSettingsData() outside SettingsPage");
	return data;
}

/** Bash/eval bubbles are the live execution signal and vanish only after their RPC settles. */
export function useSidecarBusy(): boolean {
	const sessionBusy = useSessionStore(state => state.isStreaming || state.isCompacting);
	const executionBusy = useMessagesStore(state =>
		state.messages.some(
			message =>
				(message.role === "bashExecution" || message.role === "pythonExecution") && message.running === true,
		),
	);
	return sessionBusy || executionBusy;
}

/**
 * The last schema and values read for each tab, held in memory only (a setting's value can be a secret the snapshot
 * cache must never hold): Settings opened again, or switched between sections, shows its rows at once and reads
 * in place, instead of a skeleton on every visit.
 */
const lastRead = new Map<
	string,
	{ schema: SettingsSchemaResult; values: Record<string, unknown>; advisorActive?: boolean }
>();

type SettingsRead = Pick<SettingsData, "schema" | "values" | "advisorActive" | "loadState" | "loadError">;
const pending: SettingsRead = {
	schema: null,
	values: {},
	advisorActive: undefined,
	loadState: "loading",
	loadError: null,
};

/** Owns the agent-settings state for one mounted Settings page. */
export function useSettingsDataLoader(): SettingsData {
	const tabKey = useTabPollKey();
	// Even A → B → A gets a new owner: callbacks from the first visit must not update the second.
	const owner = useMemo(() => ({ tabKey, version: 0 }), [tabKey]);
	const tabRpc = useTabRpc();
	const t = useT();
	const sidecarStatus = useSessionStore(state => state.status);
	const sidecarReady = sidecarStatus === "ready";
	const sidecarBusy = useSidecarBusy();
	const [read, setRead] = useState<SettingsRead & { owner: typeof owner }>(() => {
		const known = lastRead.get(owner.tabKey);
		return { owner, ...pending, ...known, loadState: known ? "ready" : "loading" };
	});
	// On a switch, withhold all editors until the new tab answers, even with a shared RPC client.
	const current = read.owner === owner ? read : pending;
	const [reloadToken, setReloadToken] = useState(0);

	useEffect(() => {
		if (read.owner === owner && read.schema && read.loadState === "ready") {
			lastRead.set(owner.tabKey, { schema: read.schema, values: read.values, advisorActive: read.advisorActive });
		}
	}, [read, owner]);

	const retry = useCallback(() => {
		useSessionStore.getState().clearSidecarError();
		setReloadToken(token => token + 1);
		if (sidecarBusy || sidecarStatus === "ready" || sidecarStatus === "starting" || sidecarStatus === "restarting")
			return;
		const runtime = focusedSessionRuntime();
		const sessionFile = useSessionStore.getState().sessionFile;
		void window.omp.sidecar
			.restart({ tabId: runtime?.tabId, sessionPath: sessionFile ?? undefined })
			.catch(error => toastError({ title: t("settings.connection.restartFailed"), error }));
	}, [sidecarBusy, sidecarStatus, t]);

	// biome-ignore lint/correctness/useExhaustiveDependencies: reloadToken is the explicit retry trigger.
	useEffect(() => {
		setRead(previous =>
			previous.owner === owner && sidecarReady && previous.schema ? previous : { owner, ...pending },
		);
		if (!sidecarReady) return;
		let cancelled = false;
		const version = ++owner.version;
		const fail = (loadError: string) => setRead({ owner, ...pending, loadState: "error", loadError });
		void (async () => {
			try {
				const [schemaRes, settingsRes] = await Promise.all([tabRpc.getSettingsSchema(), tabRpc.getSettings()]);
				if (cancelled) return;
				if (!schemaRes.success) return fail(schemaRes.error);
				if (!settingsRes.success) return fail(settingsRes.error);
				const schema = schemaRes.data as SettingsSchemaResult | undefined;
				const data = settingsRes.data as SettingsResponseData | undefined;
				if (!schema || !Array.isArray(schema.entries) || !Array.isArray(schema.tabs) || !data?.values)
					return fail(t("settings.schemaMalformed"));
				const values: Record<string, unknown> = {};
				for (const entry of schema.entries) values[entry.path] = entry.value;
				Object.assign(values, data.values);
				if (typeof data.advisorEnabled === "boolean") values["advisor.enabled"] = data.advisorEnabled;
				setRead(previous => ({
					owner,
					schema,
					loadError: null,
					loadState: "ready",
					values:
						version === owner.version || previous.owner !== owner ? values : { ...values, ...previous.values },
					advisorActive: data.advisorActive,
				}));
			} catch (err) {
				if (!cancelled) fail(String(err));
			}
		})();
		return () => {
			cancelled = true;
		};
	}, [reloadToken, sidecarReady, t, tabRpc, owner]);

	// External edits (composer controls, TUI, another window) push config_update:
	// refetch values only; per-row drafts win over `values`, so in-progress edits survive.
	useEffect(() => {
		let cancelled = false;
		const unsubscribe = window.omp.events.onConfigUpdate(() => {
			const version = ++owner.version;
			void tabRpc
				.getSettings()
				.then(res => {
					if (cancelled || version !== owner.version || !res.success) return;
					const data = res.data as SettingsResponseData | undefined;
					if (!data?.values) return;
					const nextValues = { ...data.values };
					if (typeof data.advisorEnabled === "boolean") nextValues["advisor.enabled"] = data.advisorEnabled;
					const provenance = data.provenance;
					setRead(previous => {
						if (previous.owner !== owner) return previous;
						const schema = previous.schema;
						return {
							...previous,
							values: { ...previous.values, ...nextValues },
							advisorActive: data.advisorActive,
							schema:
								schema && provenance
									? {
											...schema,
											entries: schema.entries.map(entry => ({
												...entry,
												provenance: provenance[entry.path] ?? entry.provenance,
											})),
										}
									: schema,
						};
					});
				})
				.catch(() => {});
		});
		return () => {
			cancelled = true;
			unsubscribe();
		};
	}, [tabRpc.getSettings, owner]);

	const onCommitted = useCallback(
		(path: string, value: unknown) => {
			owner.version++;
			setRead(previous =>
				previous.owner === owner ? { ...previous, values: { ...previous.values, [path]: value } } : previous,
			);
		},
		[owner],
	);

	return { ...current, sidecarReady, sidecarBusy, onCommitted, retry };
}
