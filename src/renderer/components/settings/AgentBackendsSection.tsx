/**
 * Lazy-loaded Settings section wiring `AgentBackendsPanel` to the core's direct `Route::Core`
 * `window.omp.agentBackends` IPC (`agent:list-backends`, `agent:detect-backends`, `agent:health-check`).
 */

import { useCallback, useEffect, useState } from "react";
import { DEFAULT_AGENT_BACKEND_PREF } from "../../../shared/agent-backend-channels";
import {
	type BackendId,
	type BackendSummary,
	backendKey,
	DEFAULT_PREFERENCE_ORDER,
	type HealthCheckResponse,
	parseBackendId,
	parseDetectBackendsResponse,
	parseHealthCheckResponse,
	parseListBackendsResponse,
	redactBackendSecrets,
} from "../../../shared/agent-backends";
import { useCurrentLang } from "../../lib/i18n";
import { AgentBackendsPanel } from "../agent-backends/AgentBackendsPanel";
import { getAgentBackendsCopy } from "../agent-backends/copy";
import { SettingsSection } from "./SettingsLayout";

export default function AgentBackendsSection() {
	const lang = useCurrentLang();
	const copy = getAgentBackendsCopy(lang);
	const api = typeof window !== "undefined" ? window.omp?.agentBackends : undefined;

	const [backends, setBackends] = useState<BackendSummary[]>([]);
	const [preferenceOrder, setPreferenceOrder] = useState<readonly BackendId[]>(DEFAULT_PREFERENCE_ORDER);
	const [defaultBackend, setDefaultBackend] = useState<BackendId | null>(null);
	const [healthByBackend, setHealthByBackend] = useState<Record<string, HealthCheckResponse>>({});
	const [checkingBackendKey, setCheckingBackendKey] = useState<string | null>(null);
	const [detecting, setDetecting] = useState(false);
	const [scannedAtMs, setScannedAtMs] = useState<number | null>(null);
	const [error, setError] = useState<string | null>(null);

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
				if (savedDefault != null) {
					try {
						setDefaultBackend(parseBackendId(savedDefault));
					} catch {
						// Ignore corrupt or legacy stored values cleanly.
					}
				}
			} catch (err) {
				if (!active) return;
				setError(redactBackendSecrets(err instanceof Error ? err.message : String(err)));
			}
		})();
		return () => {
			active = false;
		};
	}, [api]);

	const handleDetect = useCallback(async () => {
		if (!api) return;
		setDetecting(true);
		setError(null);
		try {
			const raw = await api.detect({ probeVersions: true });
			const parsed = parseDetectBackendsResponse(raw);
			setBackends(parsed.backends);
			setScannedAtMs(parsed.scannedAtMs);
		} catch (err) {
			setError(redactBackendSecrets(err instanceof Error ? err.message : String(err)));
		} finally {
			setDetecting(false);
		}
	}, [api]);

	const handleHealthCheck = useCallback(
		async (backend: BackendId) => {
			if (!api) return;
			const key = backendKey(backend);
			setCheckingBackendKey(key);
			setError(null);
			try {
				const raw = await api.healthCheck(backend);
				const parsed = parseHealthCheckResponse(raw);
				setHealthByBackend(prev => ({ ...prev, [key]: parsed }));
			} catch (err) {
				setError(redactBackendSecrets(err instanceof Error ? err.message : String(err)));
			} finally {
				setCheckingBackendKey(current => (current === key ? null : current));
			}
		},
		[api],
	);

	const handleSelectDefault = useCallback(async (backend: BackendId) => {
		setDefaultBackend(backend);
		setError(null);
		try {
			await window.omp?.prefs?.set(DEFAULT_AGENT_BACKEND_PREF, backend);
		} catch (err) {
			setError(redactBackendSecrets(err instanceof Error ? err.message : String(err)));
		}
	}, []);

	if (!api) return null;

	return (
		<SettingsSection id="settings-agent-backends" scope="app" title={copy.panelTitle}>
			<AgentBackendsPanel
				backends={backends}
				checkingBackendKey={checkingBackendKey}
				defaultBackend={defaultBackend}
				detecting={detecting}
				error={error}
				healthByBackend={healthByBackend}
				lang={lang}
				onDetect={handleDetect}
				onHealthCheck={handleHealthCheck}
				onSelectDefault={handleSelectDefault}
				preferenceOrder={preferenceOrder}
				scannedAtMs={scannedAtMs}
			/>
		</SettingsSection>
	);
}
