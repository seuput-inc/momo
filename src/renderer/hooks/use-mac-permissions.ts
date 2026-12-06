import { useCallback, useEffect, useRef, useState } from "react";
import type { MacPermission, MacPermissionStatus } from "../../shared/mac-permissions";

export function useMacPermissions(device?: string) {
	const [status, setStatus] = useState<MacPermissionStatus | null>();
	const [asking, setAsking] = useState<MacPermission | null>(null);
	const [readFailed, setReadFailed] = useState(false);
	const version = useRef(0);
	const refresh = useCallback(async () => {
		const at = ++version.current;
		try {
			const next = await window.omp.prefs.macPermissionsStatus(device);
			if (at === version.current) {
				setReadFailed(false);
				setStatus(next);
			}
		} catch {
			if (at === version.current) {
				setReadFailed(true);
				setStatus(undefined);
			}
		}
	}, [device]);

	useEffect(() => {
		void refresh();
		window.addEventListener("focus", refresh);
		return () => {
			version.current++;
			window.removeEventListener("focus", refresh);
		};
	}, [refresh]);

	const request = async (permission: MacPermission, paneOnly = false) => {
		setAsking(permission);
		try {
			const next = await window.omp.prefs.requestMacPermission(permission, { device, paneOnly });
			version.current++;
			setReadFailed(false);
			setStatus(next);
		} finally {
			setAsking(null);
		}
	};

	return { status, asking, request, refresh, readFailed };
}
export type MacPermissionsView = ReturnType<typeof useMacPermissions>;
