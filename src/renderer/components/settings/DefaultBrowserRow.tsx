/**
 * Settings › Agent behavior › Default browser: which browser agents use (prefs `defaultBrowser`,
 * src/shared/default-browser.ts). The list is what this computer has: ego-browser and each Chromium browser found.
 * Main resolves the pick against it and pushes a change to every open local session, effective from its next turn.
 * Stock's native-host relay cannot verify a Chromium browser's profile, so picking one leaves agents without a
 * browser and the row says so, offering to install the extension where stock registers its native host. The row
 * looks again when the window regains focus: the person installs a browser or ego-browser, then comes back.
 */

import { type ReactNode, useCallback, useEffect, useState } from "react";
import {
	type AgentBrowserStatus,
	CHROMIUM_BROWSER_NAMES,
	type ChromiumBrowserId,
	chromiumBrowserOf,
	DEFAULT_BROWSER_PREF,
	type DefaultBrowserPref,
	isDefaultBrowserPref,
	parseDefaultBrowser,
} from "../../../shared/default-browser";
import { useT } from "../../lib/i18n";
import { toast } from "../../stores/toast";
import { Button } from "../common";
import { SettingsSelectRow } from "./SettingsLayout";
import { useAsyncAction, usePreference } from "./shared";

/** How long the three setup steps stay up: the person reads them while switching to the browser. */
const STEPS_TOAST_MS = 30_000;

export function DefaultBrowserRow() {
	const t = useT();
	const [pref, setPref] = usePreference<DefaultBrowserPref, null>(DEFAULT_BROWSER_PREF, {
		initial: null,
		parse: parseDefaultBrowser,
		fallback: "auto",
		loadErrorTitle: t("settings.gui.defaultBrowserLoadFailed"),
	});
	const [status, setStatus] = useState<AgentBrowserStatus | null>(null);
	const installAction = useAsyncAction();

	const probe = useCallback(() => {
		let live = true;
		window.omp.prefs
			.defaultBrowserStatus()
			.then(next => {
				if (live) setStatus(next);
			})
			// The notes and the browser list just stay as they were.
			.catch(() => {});
		return () => {
			live = false;
		};
	}, []);

	useEffect(() => {
		const stop = probe();
		// The extension is loaded in the browser's own window: look again when the person comes back.
		const onFocus = () => {
			probe();
		};
		window.addEventListener("focus", onFocus);
		return () => {
			stop();
			window.removeEventListener("focus", onFocus);
		};
	}, [probe]);

	const picked = pref === null ? undefined : chromiumBrowserOf(pref);
	const pickedBrowser = status?.browsers.find(browser => browser.id === picked);

	const options = [
		{
			value: "auto",
			// What automatic picks on this computer, once known.
			label: status?.auto
				? t("settings.gui.defaultBrowser.autoResolved", {
						browser: t(
							status.auto.kind === "ego"
								? "settings.gui.defaultBrowser.ego"
								: "settings.gui.defaultBrowser.builtin",
						),
					})
				: t("settings.gui.defaultBrowser.auto"),
		},
		{
			value: "ego",
			label:
				status && !status.egoInstalled
					? t("settings.gui.defaultBrowser.notInstalled", { name: t("settings.gui.defaultBrowser.ego") })
					: t("settings.gui.defaultBrowser.ego"),
		},
		...(status?.browsers ?? []).map(browser => ({ value: `chromium:${browser.id}`, label: browser.name })),
		// A stored pick whose browser is gone still reads as itself.
		...(picked && status && !pickedBrowser
			? [
					{
						value: `chromium:${picked}`,
						label: t("settings.gui.defaultBrowser.notInstalled", { name: CHROMIUM_BROWSER_NAMES[picked] }),
					},
				]
			: []),
		{ value: "builtin", label: t("settings.gui.defaultBrowser.builtin") },
	];

	const install = (browser: ChromiumBrowserId) =>
		void installAction.run(async () => {
			await window.omp.prefs.installBrowserRelay(browser);
			toast({
				variant: "info",
				title: t("settings.gui.defaultBrowserStepsTitle", { name: CHROMIUM_BROWSER_NAMES[browser] }),
				message: t("settings.gui.defaultBrowserSteps"),
				durationMs: STEPS_TOAST_MS,
			});
		}, t("settings.gui.defaultBrowserInstallFailed"));

	let note: ReactNode = null;
	if (status && pref === "ego" && !status.egoInstalled) {
		note = <span data-default-browser-missing="true">{t("settings.gui.defaultBrowserMissing")}</span>;
	} else if (status && picked) {
		note = (
			<span className="inline-flex flex-wrap items-center gap-2" data-default-browser-unverified="true">
				{t("settings.gui.defaultBrowserRelayUnverified", { name: CHROMIUM_BROWSER_NAMES[picked] })}
				{pickedBrowser && status.nativeHostBrowsers.includes(picked) && (
					<Button loading={installAction.busy} onClick={() => install(picked)} size="sm" variant="secondary">
						{t("settings.gui.defaultBrowserInstall")}
					</Button>
				)}
			</span>
		);
	}

	return (
		<SettingsSelectRow
			description={note ?? undefined}
			disabled={pref === null}
			id="setting-gui-defaultBrowser"
			label={t("settings.gui.defaultBrowser")}
			onValueChange={next => {
				if (isDefaultBrowserPref(next)) setPref(next);
			}}
			options={options}
			value={pref ?? "auto"}
		/>
	);
}
