/**
 * The core files paired pages' windows by device id (`web/layouts.rs`). A restored window gets a new negative
 * id. Check each snapshot with the pool's normal tab rules before dropping any orphaned layouts.
 */
import { hub } from "../core/hub";
import { type PersistedTabLayout, sanitizePersistedTabLayout } from "../tab-layout";
import { webStores } from "./web-stores-client";

interface Profile {
	userData: string;
	file: string;
}

export class WebTabLayouts {
	readonly #profile: () => Profile;
	readonly #sanitize: (value: unknown) => PersistedTabLayout | null;

	constructor(
		profile: () => Profile,
		sanitize: (value: unknown) => PersistedTabLayout | null = value => sanitizePersistedTabLayout(value),
	) {
		this.#profile = profile;
		this.#sanitize = sanitize;
	}

	/** The device's window tabs changed. No tab left, or a revoked device, forgets them. */
	save(deviceId: string, layout: PersistedTabLayout | null): void {
		hub().callOnce(webStores, "layouts", { ...this.#profile(), action: "save", deviceId, layout });
	}

	drop(deviceId: string): void {
		this.save(deviceId, null);
	}

	restorable(): Array<{ deviceId: string; layout: PersistedTabLayout }> {
		const profile = this.#profile();
		const { layouts, prune } = hub().callOnce<{ layouts: Record<string, unknown>; prune: boolean }>(
			webStores,
			"layouts",
			{ ...profile, action: "read" },
		);
		const restored: Array<{ deviceId: string; layout: PersistedTabLayout }> = [];
		for (const [deviceId, value] of Object.entries(layouts)) {
			const layout = this.#sanitize(value);
			if (layout && layout.tabs.length > 0) restored.push({ deviceId, layout });
		}
		if (prune) hub().callOnce(webStores, "layouts", { ...profile, action: "prune" });
		return restored;
	}
}
