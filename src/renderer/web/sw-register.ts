export interface ServiceWorkerHost {
	serviceWorker?: {
		register(url: string, options?: { scope?: string }): Promise<ServiceWorkerRegistration>;
	};
}

/** Register `/sw.js` (HTTPS pages only). Null when the browser or the host has none; never throws. */
export async function registerServiceWorker(
	nav: ServiceWorkerHost = navigator,
	secure: boolean = typeof isSecureContext === "boolean" && isSecureContext,
): Promise<ServiceWorkerRegistration | null> {
	if (!secure || !nav.serviceWorker) return null;
	try {
		return await nav.serviceWorker.register("/sw.js", { scope: "/" });
	} catch {
		return null;
	}
}
