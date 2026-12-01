/**
 * Settings › General › Window › the Preview's home page and search engine (Orca's browser home page and default
 * search engine settings, `settings/browser/BrowserHomePageSetting.tsx`, `BrowserSearchEngineSetting.tsx`, MIT;
 * no Kagi, the owner's decision of 1 Dec 2026). The home page opens in each new Preview tab and leads the start
 * page; the engine searches what the address field does not read as an address. A field saves on Enter or when it
 * loses focus, only a value main would keep (`shared/preview-search.ts`), so a bad one stays a red field, never a pref.
 */
import { House, Search, UserRound } from "lucide-react";
import { lazy, Suspense, useEffect, useId, useState } from "react";
import { previewAddress } from "../../../shared/preview";
import {
	PREVIEW_HOME_PREF,
	PREVIEW_SEARCH_ENGINES,
	PREVIEW_SEARCH_PLACEHOLDER,
	PREVIEW_SEARCH_PREF,
	type PreviewSearch,
	type PreviewSearchEngine,
	previewHomePage,
	previewSearchLabel,
	previewSearchTemplate,
} from "../../../shared/preview-search";
import { saveGuiPreference } from "../../lib/display-preferences";
import { useT } from "../../lib/i18n";
import { isImeKeyEvent } from "../../lib/ime";
import { chromePlatform } from "../../lib/window-chrome";
import { ensurePreviewNavigation, usePreviewNavigationStore } from "../../stores/preview-navigation";
import { Button, Input, Select } from "../common";
import { SettingsRow } from "./SettingsLayout";

/** A text field that keeps its draft until Enter or leaving it saves, and Escape puts the saved value back. */
function useDraft(saved: string) {
	const [draft, setDraft] = useState(saved);
	useEffect(() => setDraft(saved), [saved]);
	return [draft, setDraft] as const;
}

export function PreviewHomePageRow() {
	const t = useT();
	const id = useId();
	useEffect(ensurePreviewNavigation, []);
	const saved = usePreviewNavigationStore(s => s.home) ?? "";
	const [draft, setDraft] = useDraft(saved);
	const trimmed = draft.trim();
	// Typed as in the address field: `example.com` and `localhost:3000` count, plain words and other schemes do not;
	// `previewHomePage` holds it to what main keeps (its length included).
	const next = trimmed === "" ? "" : previewHomePage(previewAddress(trimmed));
	const commit = () => {
		if (next === null || next === saved) return;
		void saveGuiPreference(PREVIEW_HOME_PREF, next, () => {
			usePreviewNavigationStore.setState({ home: next || null });
			setDraft(next);
		});
	};
	return (
		<SettingsRow
			control={
				<Input
					error={next === null ? t("settings.gui.previewHomeInvalid") : undefined}
					id={id}
					inputMode="url"
					onBlur={commit}
					onChange={event => setDraft(event.target.value)}
					onKeyDown={event => {
						if (isImeKeyEvent(event)) return;
						if (event.key === "Enter") commit();
						if (event.key === "Escape") setDraft(saved);
					}}
					placeholder="https://example.com"
					spellCheck={false}
					value={draft}
				/>
			}
			description={t("settings.gui.previewHomeDesc")}
			htmlFor={id}
			icon={<House />}
			id="setting-gui-previewHomePage"
			label={t("settings.gui.previewHome")}
		/>
	);
}

export function PreviewSearchRow() {
	const t = useT();
	const id = useId();
	const templateId = useId();
	useEffect(ensurePreviewNavigation, []);
	const search = usePreviewNavigationStore(s => s.search);
	/** Custom is picked but has no usable address yet: the field shows, nothing is stored until it is valid. */
	const [pickingCustom, setPickingCustom] = useState(false);
	const engine: PreviewSearchEngine = pickingCustom ? "custom" : search.engine;
	const [draft, setDraft] = useDraft(search.template ?? "");
	const template = previewSearchTemplate(draft);
	const save = (next: PreviewSearch) =>
		void saveGuiPreference(PREVIEW_SEARCH_PREF, next, () => {
			usePreviewNavigationStore.setState({ search: next });
			setPickingCustom(false);
		});
	const commitTemplate = () => {
		if (template === null || (search.engine === "custom" && template === search.template)) return;
		save({ engine: "custom", template });
	};
	return (
		<SettingsRow
			control={
				<Select
					id={id}
					onChange={event => {
						const picked = PREVIEW_SEARCH_ENGINES.find(value => value === event.target.value);
						if (!picked) return;
						if (picked !== "custom") save({ engine: picked });
						else if (template !== null) save({ engine: "custom", template });
						else setPickingCustom(true);
					}}
					options={PREVIEW_SEARCH_ENGINES.map(value => ({
						value,
						label: previewSearchLabel(value) ?? t("settings.gui.previewSearch.custom"),
					}))}
					value={engine}
				/>
			}
			description={t("settings.gui.previewSearchDesc")}
			footer={
				engine === "custom" && (
					<div className="pt-1">
						<label className="sr-only" htmlFor={templateId}>
							{t("settings.gui.previewSearchTemplate")}
						</label>
						<Input
							error={
								draft.trim() && template === null ? t("settings.gui.previewSearchTemplateInvalid") : undefined
							}
							id={templateId}
							inputMode="url"
							mono
							onBlur={commitTemplate}
							onChange={event => setDraft(event.target.value)}
							onKeyDown={event => {
								if (isImeKeyEvent(event)) return;
								if (event.key === "Enter") commitTemplate();
								if (event.key === "Escape") setDraft(search.template ?? "");
							}}
							placeholder={`https://search.example/?q=${PREVIEW_SEARCH_PLACEHOLDER}`}
							spellCheck={false}
							value={draft}
						/>
					</div>
				)
			}
			htmlFor={id}
			icon={<Search />}
			id="setting-gui-previewSearch"
			label={t("settings.gui.previewSearch")}
		/>
	);
}

/** Persistent profiles' management (the Preview's Page options › Profiles… too): loaded only when opened. */
const PreviewProfilesDialog = lazy(() => import("../panels/PreviewProfilesDialog"));

/**
 * Settings › General › Window › Preview profiles (absorb item 77 unit 19): tabs stay temporary by default; this opens the
 * persistent profiles and their extensions. This computer's own window only: a paired page has no such row (main
 * refuses its calls as well).
 */
export function PreviewProfilesRow() {
	const t = useT();
	const [open, setOpen] = useState(false);
	if (chromePlatform() === "web") return null;
	return (
		<>
			<SettingsRow
				control={
					<Button onClick={() => setOpen(true)} size="sm" variant="secondary">
						{t("settings.gui.previewProfilesManage")}
					</Button>
				}
				description={t("settings.gui.previewProfilesDesc")}
				icon={<UserRound />}
				id="setting-gui-previewProfiles"
				label={t("settings.gui.previewProfiles")}
			/>
			{open && (
				<Suspense fallback={null}>
					<PreviewProfilesDialog onClose={() => setOpen(false)} open />
				</Suspense>
			)}
		</>
	);
}
