/**
 * Theme picker: searchable overlay of the five theme sets (system, light, dark).
 */

import { Check } from "lucide-react";
import { type ReactNode, useEffect, useMemo, useState } from "react";
import { THEME_SETS } from "../../../shared/theme-names";
import { useT } from "../../lib/i18n";
import {
	applyThemeSet,
	getPersistedThemeSelection,
	THEMES,
	type ThemeSetChoice,
	themeSetChoice,
} from "../../lib/themes";
import { toast } from "../../stores/toast";
import { useUiStore } from "../../stores/ui";
import { EmptyState, OptionRow, SearchField } from "../common";
import { ThemePreview, ThemeSetPreview } from "../settings/ThemePicker";
import { PickerModal, usePickerNav } from "./picker-shell";

interface ThemeEntry {
	id: string;
	choice: ThemeSetChoice;
	preview: ReactNode;
	label: string;
}

export function ThemePickerDialog() {
	const t = useT();
	const open = useUiStore(s => s.themePickerOpen);
	const close = useUiStore(s => s.closeThemePicker);
	const setTheme = useUiStore(s => s.setTheme);
	const [query, setQuery] = useState("");
	const [current, setCurrent] = useState<ThemeSetChoice | null>(null);

	const entries = useMemo<ThemeEntry[]>(
		() =>
			THEME_SETS.flatMap(set => [
				{
					id: set.id,
					choice: { set: set.id, mode: "system" },
					preview: <ThemeSetPreview set={set} />,
					label: t(`themePicker.set.${set.id}.label`),
				},
				...(["light", "dark"] as const).map(mode => ({
					id: set[mode],
					choice: { set: set.id, mode },
					preview: <ThemePreview theme={THEMES[set[mode]]} />,
					label: t(`themePicker.theme.${set[mode]}.label`),
				})),
			]),
		[t],
	);

	const filtered = useMemo(() => {
		const q = query.trim().toLowerCase();
		return q ? entries.filter(e => e.label.toLowerCase().includes(q)) : entries;
	}, [entries, query]);

	const select = (entry: ThemeEntry) => {
		applyThemeSet(entry.choice);
		setTheme(entry.choice.mode);
		setCurrent(entry.choice);
		toast({ variant: "success", message: t("themePicker.applied", { name: entry.label }) });
		close();
	};

	const nav = usePickerNav({
		open,
		count: filtered.length,
		optionAttr: "data-index",
		onSelect: index => {
			const entry = filtered[index];
			if (entry) select(entry);
		},
	});

	// biome-ignore lint/correctness/useExhaustiveDependencies: reset selection on open.
	useEffect(() => {
		if (!open) return;
		let cancelled = false;
		setQuery("");
		nav.setActiveIndex(0);
		void getPersistedThemeSelection().then(sel => {
			if (cancelled) return;
			const choice = themeSetChoice(sel);
			setCurrent(choice);
			const row = ["system", "light", "dark"].indexOf(choice.mode);
			nav.setActiveIndex(THEME_SETS.findIndex(set => set.id === choice.set) * 3 + row);
		});
		return () => {
			cancelled = true;
		};
	}, [open]);

	return (
		<PickerModal
			ariaLabel={t("themePicker.aria")}
			header={
				<SearchField
					{...nav.searchProps(query, setQuery, {
						label: t("themePicker.search"),
						resetOnChange: true,
						bindKeyDown: false,
					})}
				/>
			}
			listClassName="omp-command-list overflow-y-auto p-2"
			listLabel={t("themePicker.aria")}
			nav={nav}
			onClose={close}
			onKeyDown={nav.onKeyDown}
			open={open}
			showEsc={false}
			showOptions={filtered.length > 0}
		>
			{filtered.length === 0 && <EmptyState size="sm" title={t("themePicker.empty")} />}
			{filtered.map((entry, i) => (
				<OptionRow
					{...nav.rowProps(i)}
					className="gap-3"
					data-theme-entry={entry.id}
					key={entry.id}
					onClick={() => select(entry)}
					onMouseDown={event => event.preventDefault()}
					pointerMoves
				>
					<span
						aria-hidden="true"
						className="flex h-14 w-28 shrink-0 overflow-hidden rounded-(--sc-radius-md) border border-(--sc-line)"
					>
						{entry.preview}
					</span>
					<span className="min-w-0 flex-1">
						<span className="flex flex-wrap items-center gap-2 text-sc-md font-medium text-(--sc-text)">
							{entry.label}
							{entry.choice.set === current?.set && entry.choice.mode === current.mode && (
								<>
									<Check aria-hidden className="size-(--sc-icon-sm) text-(--sc-text-secondary)" />
									<span className="sr-only">{t("tabSwitcher.current")}</span>
								</>
							)}
						</span>
					</span>
				</OptionRow>
			))}
		</PickerModal>
	);
}
