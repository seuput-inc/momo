/**
 * Lazy-loaded composer toolbar wrapper wiring `AgentBackendSelector` to the core's direct
 * `Route::Core` `window.omp.agentBackends` IPC (`agent:list-backends`, `agent:detect-backends`,
 * `agent:resolve-backend`). Kept in its own async chunk so `src/shared/agent-backends.ts`
 * (`zod/mini` schemas) never increases the first-screen JS bundle.
 */

import { useCallback, useEffect, useState } from "react";
import { DEFAULT_AGENT_BACKEND_PREF } from "../../../../shared/agent-backend-channels";
import {
	type BackendId,
	type BackendSummary,
	DEFAULT_PREFERENCE_ORDER,
	parseBackendId,
	parseDetectBackendsResponse,
	parseListBackendsResponse,
	parseResolveBackendResponse,
	type ResolveBackendResponse,
} from "../../../../shared/agent-backends";
import { useCurrentLang } from "../../../lib/i18n";
import { useRuntimeTabId } from "../../../stores/session-runtime-context";
import { useTabsStore } from "../../../stores/tabs";
import { AgentBackendSelector } from "../../agent-backends/AgentBackendSelector";

export interface ComposerBackendSelectorProps {
	disabled?: boolean;
}

export default function ComposerBackendSelector({ disabled = false }: ComposerBackendSelectorProps) {
	const lang = useCurrentLang();
	const api = typeof window !== "undefined" ? window.omp?.agentBackends : undefined;
	const contextTabId = useRuntimeTabId();
	const activeTabId = useTabsStore(state => state.activeTabId);
	const currentTabId = contextTabId ?? activeTabId;
	const tabBackend = useTabsStore(state => {
		const id = contextTabId ?? state.activeTabId;
		return id ? state.tabs.find(tab => tab.id === id)?.backend : undefined;
	});

	const [backends, setBackends] = useState<BackendSummary[]>([]);
	const [preferenceOrder, setPreferenceOrder] = useState<readonly BackendId[]>(DEFAULT_PREFERENCE_ORDER);
	const [activeBackend, setActiveBackend] = useState<BackendId | null>(null);
	const [resolution, setResolution] = useState<ResolveBackendResponse | null>(null);
	const [loading, setLoading] = useState(false);

	useEffect(() => {
		if (!tabBackend) return;
		try {
			setActiveBackend(parseBackendId(tabBackend));
		} catch {
			// Ignore unrecognized backend payloads from tab snapshots.
		}
	}, [tabBackend]);

	useEffect(() => {
		if (!api) return;
		let active = true;
		void (async () => {
			try {
				const [rawList, savedDefault] = await Promise.all([
					api.list(),
					window.omp?.prefs?.get(DEFAULT_AGENT_BACKEND_PREF).catch(() => undefined),
				]);
				if (!active) return;
				const parsed = parseListBackendsResponse(rawList);
				setBackends(parsed.backends);
				if (parsed.defaultPreferenceOrder.length > 0) {
					setPreferenceOrder(parsed.defaultPreferenceOrder);
				}
				let preferred: BackendId | undefined;
				const initialSource = tabBackend ?? savedDefault;
				if (initialSource != null) {
					try {
						preferred = parseBackendId(initialSource);
						setActiveBackend(preferred);
					} catch {
						// Ignore invalid stored pref.
					}
				}
				const rawResolution = await api
					.resolve({ preferred, requireInstalled: true, allowFallback: true })
					.catch(() => null);
				if (!active || !rawResolution) return;
				const parsedResolution = parseResolveBackendResponse(rawResolution);
				setResolution(parsedResolution);
				if (!preferred) {
					setActiveBackend(parsedResolution.backend);
				}
			} catch {
				// Leave selector hidden until discovery succeeds.
			}
		})();
		return () => {
			active = false;
		};
	}, [api, tabBackend]);

	const handleSelect = useCallback(
		async (backend: BackendId) => {
			if (!api) return;
			setActiveBackend(backend);
			try {
				const raw = await api.resolve({
					preferred: backend,
					requireInstalled: true,
					allowFallback: true,
				});
				const parsed = parseResolveBackendResponse(raw);
				setResolution(parsed);
				setActiveBackend(parsed.backend);
				if (currentTabId) {
					await window.omp?.tabs?.setBackend?.(currentTabId, parsed.backend);
				}
				await window.omp?.prefs?.set(DEFAULT_AGENT_BACKEND_PREF, parsed.backend);
			} catch {
				// Keep optimistic selection if resolve fails transiently.
			}
		},
		[api, currentTabId],
	);

	const handleRefresh = useCallback(async () => {
		if (!api) return;
		setLoading(true);
		try {
			const raw = await api.detect({ probeVersions: true });
			const parsed = parseDetectBackendsResponse(raw);
			setBackends(parsed.backends);
		} catch {
			// Ignore transient refresh failures in the compact selector.
		} finally {
			setLoading(false);
		}
	}, [api]);

	if (!api || backends.length === 0) return null;

	return (
		<AgentBackendSelector
			activeBackend={activeBackend}
			backends={backends}
			disabled={disabled}
			lang={lang}
			loading={loading}
			onRefresh={handleRefresh}
			onSelect={handleSelect}
			placement="top-start"
			preferenceOrder={preferenceOrder}
			resolution={resolution}
			triggerClassName="omp-composer-chip omp-composer-fold-4"
			triggerVariant="ghost"
		/>
	);
}
