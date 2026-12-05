/**
 * Searchable settings dropdown: values that reference a model or a provider,
 * and caller-owned value lists (shell paths, plugin enums).
 *
 * Two sources of options:
 * - Fetched (`kind`, no `groups`): string-typed settings such as
 *   mnemopi.llmModel. Options are fetched (forced) on every open through the
 *   model store, so credential and models.yml changes never leave a
 *   process-lifetime cache. Custom values stay allowed: the current value is
 *   pinned when it is not in the fetched list, and the search text can be
 *   committed verbatim.
 * - Static `groups`: a caller-owned candidate pool (model roles, shells),
 *   grouped under headings when labelled. No fetch; free-text entry only with
 *   `allowCustom`. A saved value outside the pool is still pinned so it stays
 *   visible and clearable.
 *
 * Models are grouped under their provider's name (`groupModelsByProvider`, as every model list) and show their
 * provider's mark and compact name (`compactModelLabels`); the full name and `provider/id` are the row's tooltip and
 * still match a search.
 * Commits go through the caller (`""` clears).
 */

import { Check, ChevronDown, RefreshCw, Search, TriangleAlert } from "lucide-react";
import { type KeyboardEvent, type ReactNode, useCallback, useEffect, useMemo, useRef, useState } from "react";
import { createPortal } from "react-dom";
import type { ProvidersResult } from "../../../shared/rpc-types";
import { cx } from "../../lib/format";
import { useT } from "../../lib/i18n";
import { isImeKeyEvent } from "../../lib/ime";
import { useModelStore } from "../../stores/model";
import { Button, OptionRow, Spinner } from "../common";
import { isTopmostDialog, registerDialogLayer } from "../common/dialog-layer";
import { ProviderMark } from "./providers/ProviderMark";
import { modelDisplayName } from "./providers/provider-catalog";
import {
	type CompactModelLabel,
	compactModelLabel,
	compactModelLabels,
	groupModelsByProvider,
	type ModelRef,
} from "./providers/provider-marks";

export type SettingRefKind = "model" | "provider";

/**
 * Classify a setting path as a model/provider reference. Conservative by
 * design: only the last path segment is inspected, so `model.loopGuard.*`
 * (a namespace, and boolean/number-typed anyway) or `stt.language` never
 * match. Callers apply this to string-typed, non-secret entries only.
 */
export function settingRefKind(path: string): SettingRefKind | null {
	const segment = path.slice(path.lastIndexOf(".") + 1);
	if (/model$/i.test(segment)) return "model";
	if (/provider$/i.test(segment)) return "provider";
	return null;
}

export interface ModelValueOption {
	/** Committed value (`provider/id` for models, provider id for providers). */
	value: string;
	/** Display name; the value itself is shown when absent. */
	label?: string;
	/** Muted tail telling this model from another with the same label (`CompactModelLabel.suffix`). */
	suffix?: string;
	/** A model's provider: its mark leads the row. */
	provider?: string;
	/** A model's full name: tooltip with the value, and a search match. */
	fullName?: string;
	/** Secondary text (a provider's name). */
	detail?: string;
	disabled?: boolean;
}

/** A model as a row: compact label from `labels` (computed over the whole list, so collisions get a suffix). */
export function modelValueOption(model: ModelRef, labels: ReadonlyMap<string, CompactModelLabel>): ModelValueOption {
	const value = `${model.provider}/${model.id}`;
	const { name, suffix } = labels.get(value) ?? compactModelLabel(model);
	return {
		value,
		label: name,
		provider: model.provider,
		fullName: modelDisplayName(model),
		...(suffix ? { suffix } : {}),
	};
}

export interface ModelValueGroup {
	label: string;
	options: readonly ModelValueOption[];
}

/**
 * Models as option groups, one per provider (`groupModelsByProvider`); a model listed twice is kept once. `labels`
 * defaults to these models' own; a caller naming the same models elsewhere passes the labels it uses there.
 */
export function modelValueGroups(
	models: readonly ModelRef[],
	providers: readonly { id: string; name: string }[],
	labels?: ReadonlyMap<string, CompactModelLabel>,
): ModelValueGroup[] {
	const seen = new Set<string>();
	const unique = models.filter(model => {
		const selector = `${model.provider}/${model.id}`;
		if (seen.has(selector)) return false;
		seen.add(selector);
		return true;
	});
	const named = labels ?? compactModelLabels(unique);
	return groupModelsByProvider(unique, providers).map(group => ({
		label: group.name,
		options: group.models.map(model => modelValueOption(model, named)),
	}));
}

type FetchState = "idle" | "loading" | "error" | "ready";

/** Both readers force a catalog refresh: a non-forced read is answered by a
 * still-fresh cache row, which is exactly the stale provider/model list this
 * dropdown exists to avoid. They read through the model store so the committed
 * catalog and these options can never disagree. The provider read carries the
 * models too, and the providers' names head the model groups. */
async function modelOptions(read: () => Promise<ProvidersResult>): Promise<ModelValueGroup[]> {
	const { models, providers } = await read();
	return modelValueGroups(models, providers);
}

async function providerOptions(read: () => Promise<ProvidersResult>): Promise<ModelValueGroup[]> {
	const { providers } = await read();
	return [
		{
			label: "",
			options: providers.map(provider => ({
				value: provider.id,
				detail: provider.name,
				disabled: provider.disabled,
			})),
		},
	];
}

function matches(option: ModelValueOption, needle: string): boolean {
	return [option.value, option.label, option.fullName, option.detail].some(text =>
		(text ?? "").toLowerCase().includes(needle),
	);
}

/** A model row's tooltip: what the compact label leaves out. */
function optionTitle(option: ModelValueOption): string | undefined {
	return option.fullName === undefined ? undefined : `${option.fullName} · ${option.value}`;
}

/** Mark, compact name and suffix of a model option; the name alone (mono when it is the raw value) otherwise. */
function OptionLabel({ option }: { option: ModelValueOption }) {
	return (
		<>
			{option.provider !== undefined && (
				<ProviderMark className="size-4" provider={{ id: option.provider, name: option.provider }} />
			)}
			<span className="flex min-w-0 flex-1 items-baseline gap-1.5">
				<span className={cx("min-w-0 truncate", option.label === undefined && "font-mono text-sc-sm")}>
					{option.label ?? option.value}
				</span>
				{option.suffix !== undefined && (
					<span className="shrink-0 text-sc-xs text-(--sc-text-muted) tabular-nums">{option.suffix}</span>
				)}
			</span>
		</>
	);
}

const PANEL_WIDTH = 320;
const PANEL_MAX_HEIGHT = 288;

/** Panel position for a trigger rect: right-aligned to it, below unless only above has room. */
function panelPlacement(rect: DOMRect): { top: number; left: number } {
	const openUp = window.innerHeight - rect.bottom < PANEL_MAX_HEIGHT + 16 && rect.top > PANEL_MAX_HEIGHT + 16;
	return {
		left: Math.max(8, Math.min(rect.right - PANEL_WIDTH, window.innerWidth - PANEL_WIDTH - 8)),
		top: openUp ? Math.max(8, rect.top - PANEL_MAX_HEIGHT - 4) : rect.bottom + 4,
	};
}

const ROW_CLASS =
	"gap-2 rounded-(--sc-radius-sm) px-2 text-sc-md text-(--sc-text) transition-colors duration-(--sc-duration-instant) focus-visible:bg-(--sc-hover) disabled:cursor-not-allowed";

const GROUP_LABEL_CLASS =
	"px-2 pt-2 pb-0.5 text-sc-2xs font-semibold tracking-wide text-(--sc-text-muted) uppercase first:pt-1";

interface ModelValueSelectBaseProps {
	/** Current committed value; "" means unset. */
	value: string;
	disabled?: boolean;
	/** Commit a new value via the caller's flow ("" clears). */
	onCommit: (value: string) => void;
	/** Trigger text shown while value is "" (defaults to the unset label). */
	placeholder?: string;
	/** Plural noun for the search and empty-state copy (defaults to the kind's noun). */
	noun?: string;
	/** Accessible name of the trigger when no visible label names it. */
	ariaLabel?: string;
	/** Context appended to the trigger's visible value in its accessible name. */
	labelSuffix?: string;
	/** id of the trigger, so a field's `<label htmlFor>` names and focuses it. */
	id?: string;
	/** Trigger tooltip (e.g. why it is disabled). */
	title?: string;
	/** Label of the row that commits "" (defaults to "Clear (use default)"). */
	clearLabel?: string;
	/** Offer the row that commits "" while a value is set (default true). */
	clearable?: boolean;
	/**
	 * Chip-sized trigger with no field frame, for a toolbar or a dialog footer. Its list renders on `document.body`:
	 * a dialog's panel (`overflow-hidden`, its entry animation's transform) would clip and misplace it.
	 */
	compact?: boolean;
	/** A warning about the value (a remembered pick that is gone): a mark on the trigger, a line above the list. */
	notice?: string;
	/** A new bot reads the chosen computer's chat roles and their candidates. Null names this computer. */
	device?: string | null;
}

type ModelValueSelectProps = ModelValueSelectBaseProps &
	(
		| { kind: SettingRefKind; groups?: undefined; allowCustom?: undefined }
		| {
				kind?: SettingRefKind;
				/** Caller-owned grouped options; replaces the catalog fetch. */
				groups: readonly ModelValueGroup[];
				/** Let the search text be committed verbatim (fetched mode always does). */
				allowCustom?: boolean;
		  }
	);

export function ModelValueSelect({
	kind,
	device,
	value,
	disabled,
	onCommit,
	placeholder,
	groups,
	allowCustom,
	noun: nounOverride,
	ariaLabel,
	labelSuffix,
	id,
	title,
	clearLabel,
	clearable = true,
	compact = false,
	notice,
}: ModelValueSelectProps) {
	const t = useT();
	const refreshProviders = useModelStore(state => state.refreshProviders);
	const storeModels = useModelStore(state => state.availableModels);
	const [open, setOpen] = useState(false);
	const [query, setQuery] = useState("");
	const [fetched, setFetched] = useState<readonly ModelValueGroup[]>([]);
	const [fetchState, setFetchState] = useState<FetchState>("idle");
	const [fetchError, setFetchError] = useState<string | null>(null);
	const [placement, setPlacement] = useState<{ top: number; left: number } | null>(null);
	const rootRef = useRef<HTMLDivElement>(null);
	const triggerRef = useRef<HTMLButtonElement>(null);
	const searchRef = useRef<HTMLInputElement>(null);
	const panelRef = useRef<HTMLDivElement>(null);
	const listRef = useRef<HTMLDivElement>(null);
	const requestIdRef = useRef(0);
	const isStatic = groups !== undefined;

	const fetchOptions = useCallback(() => {
		const requestId = ++requestIdRef.current;
		setFetchState("loading");
		setFetchError(null);
		const load =
			device !== undefined
				? window.omp.bots.createModels(device ?? undefined).then(({ roles }) => {
						const chat = roles.filter(role => role.section === "chat" && !role.hidden);
						return [
							{
								label: t("settings.models.roles"),
								options: chat.flatMap(role =>
									role.origin !== "momo" && role.effective?.model
										? [{ value: `@${role.id}`, label: role.name, detail: role.effective.model }]
										: [],
								),
							},
							...modelValueGroups(
								chat.flatMap(role => role.candidates.filter(model => model.kind === "chat")),
								[],
							),
						];
					})
				: kind === "model"
					? modelOptions(refreshProviders)
					: providerOptions(refreshProviders);
		return load
			.then(result => {
				if (requestIdRef.current !== requestId) return;
				setFetched(result);
				setFetchState("ready");
			})
			.catch((cause: unknown) => {
				if (requestIdRef.current !== requestId) return;
				setFetchError(cause instanceof Error ? cause.message : String(cause));
				setFetchState("error");
			});
	}, [device, kind, refreshProviders, t]);

	// Fetch on every open. A provider/model edit can happen while this settings
	// row remains mounted, so retaining a previous "ready" result is stale.
	useEffect(() => {
		if (!open || isStatic) return;
		void fetchOptions();
		return () => {
			requestIdRef.current++;
		};
	}, [fetchOptions, isStatic, open]);

	// Focus the filter input once the panel is up.
	useEffect(() => {
		if (!open) return;
		requestAnimationFrame(() => searchRef.current?.focus());
	}, [open]);

	// Register the dropdown as an interaction layer before handling Escape.
	// Capture listeners run in registration order, so propagation alone cannot
	// protect it from an earlier Sheet/Modal listener on the same document.
	useEffect(() => {
		if (!open) return;
		const panel = panelRef.current;
		const unregister = registerDialogLayer(panel);
		const onKey = (event: globalThis.KeyboardEvent) => {
			if (event.key !== "Escape" || isImeKeyEvent(event) || !isTopmostDialog(panel)) return;
			event.preventDefault();
			event.stopImmediatePropagation();
			setOpen(false);
			triggerRef.current?.focus();
		};
		document.addEventListener("keydown", onKey, true);
		return () => {
			document.removeEventListener("keydown", onKey, true);
			unregister();
		};
	}, [open]);

	// A control that becomes unusable (sidecar dropped) must not keep offering
	// commits from an already-open panel.
	useEffect(() => {
		if (disabled) setOpen(false);
	}, [disabled]);

	// Close on outside click. A scroll re-places the viewport-fixed panel under
	// its trigger instead of closing it: opening the panel refreshes the
	// catalog, the provider list above a settings row grows, and the column's
	// scroll anchoring then scrolls and shifts the row by a few pixels, all
	// while the user is typing into the panel. Only a trigger scrolled out of
	// its scroller (or the viewport) closes the panel.
	useEffect(() => {
		if (!open) return;
		const onMouseDown = (event: MouseEvent) => {
			if (!(event.target instanceof Node)) return;
			if (rootRef.current?.contains(event.target) || panelRef.current?.contains(event.target)) return;
			setOpen(false);
		};
		const onScroll = (event: Event) => {
			if (listRef.current && event.target instanceof Node && listRef.current.contains(event.target)) return;
			const rect = triggerRef.current?.getBoundingClientRect();
			const bounds =
				event.target instanceof Element
					? event.target.getBoundingClientRect()
					: { top: 0, bottom: window.innerHeight };
			if (!rect || rect.bottom <= bounds.top || rect.top >= bounds.bottom) {
				setOpen(false);
				return;
			}
			setPlacement(panelPlacement(rect));
		};
		document.addEventListener("mousedown", onMouseDown);
		document.addEventListener("scroll", onScroll, true);
		return () => {
			document.removeEventListener("mousedown", onMouseDown);
			document.removeEventListener("scroll", onScroll, true);
		};
	}, [open]);

	const openPanel = () => {
		const rect = triggerRef.current?.getBoundingClientRect();
		if (rect) setPlacement(panelPlacement(rect));
		setQuery("");
		setOpen(true);
	};

	const choose = (next: string) => {
		setOpen(false);
		setQuery("");
		triggerRef.current?.focus();
		if (next !== value) onCommit(next);
	};

	const sourceGroups = groups ?? fetched;
	const allOptions = useMemo(() => sourceGroups.flatMap(group => group.options), [sourceGroups]);
	const ready = isStatic || fetchState === "ready";

	const trimmedQuery = query.trim();
	const loweredQuery = trimmedQuery.toLowerCase();
	const filteredGroups = useMemo(
		() =>
			sourceGroups
				.map(group => ({
					label: group.label,
					options: loweredQuery ? group.options.filter(option => matches(option, loweredQuery)) : group.options,
				}))
				.filter(group => group.options.length > 0),
		[sourceGroups, loweredQuery],
	);
	const filteredCount = filteredGroups.reduce((sum, group) => sum + group.options.length, 0);

	// The current value is pinned as a custom row when the options do not
	// contain it (hand-written overrides stay selectable/clearable).
	const currentOption = allOptions.find(option => option.value === value);
	const currentIsCustom = value !== "" && ready && currentOption === undefined;
	// In fetched mode (or with `allowCustom`) the search text doubles as a
	// custom-value entry when it is not an exact known option.
	const queryIsCustom =
		(allowCustom ?? !isStatic) &&
		trimmedQuery !== "" &&
		!allOptions.some(option => option.value.toLowerCase() === loweredQuery);

	const noun =
		nounOverride ??
		(kind === "model"
			? t("modelValue.noun.models")
			: kind === "provider"
				? t("modelValue.noun.providers")
				: t("modelValue.noun.options"));
	// Before a fetched list loads, the store's catalog still names the saved model, so the closed field reads as the
	// open list will.
	const shownOption = useMemo(() => {
		if (currentOption || device !== undefined || kind !== "model" || value === "") return currentOption;
		const known = storeModels.find(model => `${model.provider}/${model.id}` === value);
		return known ? modelValueOption(known, compactModelLabels(storeModels)) : undefined;
	}, [currentOption, device, kind, storeModels, value]);
	const portal = (panel: ReactNode) => (compact ? createPortal(panel, document.body) : panel);

	const moveFocus = (direction: 1 | -1, edge?: "first" | "last") => {
		const options = listRef.current
			? Array.from(listRef.current.querySelectorAll<HTMLButtonElement>('[role="option"]:not(:disabled)'))
			: [];
		if (options.length === 0) return;
		const index = options.indexOf(document.activeElement as HTMLButtonElement);
		const next =
			edge === "first"
				? 0
				: edge === "last"
					? options.length - 1
					: index < 0
						? direction > 0
							? 0
							: options.length - 1
						: (index + direction + options.length) % options.length;
		options[next]?.focus();
	};

	const onListKeyDown = (event: KeyboardEvent<HTMLElement>) => {
		if (isImeKeyEvent(event)) return;
		if (event.key === "ArrowDown") {
			event.preventDefault();
			moveFocus(1);
		} else if (event.key === "ArrowUp") {
			event.preventDefault();
			moveFocus(-1);
		} else if (event.key === "Home" && event.target !== searchRef.current) {
			event.preventDefault();
			moveFocus(1, "first");
		} else if (event.key === "End" && event.target !== searchRef.current) {
			event.preventDefault();
			moveFocus(-1, "last");
		}
	};

	// Enter in the search field picks the first match (or the typed text when nothing matches); an empty search picks
	// nothing, so an Enter on open never changes the value.
	const onSearchKeyDown = (event: KeyboardEvent<HTMLInputElement>) => {
		if (event.key !== "Enter" || isImeKeyEvent(event) || trimmedQuery === "" || !ready) return;
		event.preventDefault();
		const first = filteredGroups.flatMap(group => group.options).find(option => option.disabled !== true);
		if (first) choose(first.value);
		else if (queryIsCustom) choose(trimmedQuery);
	};

	const renderOption = (option: ModelValueOption) => {
		const selected = option.value === value;
		// `disabled` is a recognition label, not a lock: choosing a disabled
		// provider for a `*Provider` setting only fails when something later
		// tries to call it.
		return (
			<OptionRow
				active={selected}
				className={ROW_CLASS}
				disabled={option.disabled === true}
				key={option.value}
				onClick={() => choose(option.value)}
				size="sm"
				title={optionTitle(option)}
			>
				<OptionLabel option={option} />
				{option.detail !== undefined && (
					<span className="min-w-0 shrink truncate text-sc-xs text-(--sc-text-muted)">
						{option.disabled ? t("modelValue.providerDisabled", { name: option.detail }) : option.detail}
					</span>
				)}
				{selected && <Check aria-hidden className="size-(--sc-icon-sm) shrink-0 text-(--sc-accent)" />}
			</OptionRow>
		);
	};

	return (
		<div className="relative" ref={rootRef}>
			{/* controls-ok: a combobox trigger that opens the searchable listbox below; Select is a native popup with no search */}
			<button
				aria-description={notice}
				aria-expanded={open}
				aria-haspopup="listbox"
				aria-label={ariaLabel}
				id={id}
				className={cx(
					"flex items-center gap-1.5 text-left transition-colors duration-(--sc-duration-instant) disabled:cursor-not-allowed disabled:opacity-50",
					compact
						? "h-(--sc-control-sm) max-w-56 rounded-(--sc-radius-sm) px-2 text-sc-sm hover:bg-(--sc-hover) [&>svg]:shrink-0"
						: "h-(--sc-control-md) w-full rounded-(--sc-radius-md) border border-(--sc-line-strong) bg-(--sc-surface-input) px-2.5 text-sc-md hover:border-(--sc-line-strong)",
				)}
				data-notice={notice !== undefined ? "" : undefined}
				disabled={disabled}
				onClick={() => (open ? setOpen(false) : openPanel())}
				ref={triggerRef}
				title={title ?? notice ?? (shownOption ? optionTitle(shownOption) : undefined)}
				type="button"
			>
				{value === "" ? (
					<span className="min-w-0 flex-1 truncate text-(--sc-text-subtle)">
						{placeholder ?? t("modelValue.unset")}
					</span>
				) : (
					<span className="flex min-w-0 flex-1 items-center gap-1.5 text-(--sc-text)">
						<OptionLabel option={shownOption ?? { value }} />
					</span>
				)}
				{labelSuffix && <span className="sr-only"> {labelSuffix}</span>}
				{notice !== undefined && (
					<TriangleAlert aria-hidden className="size-(--sc-icon-sm) shrink-0 text-(--sc-warning)" />
				)}
				<ChevronDown aria-hidden className="size-(--sc-icon-sm) shrink-0 text-(--sc-text-muted)" />
			</button>
			{open &&
				placement !== null &&
				portal(
					<div
						className="fixed z-(--sc-z-popover) flex flex-col overflow-hidden rounded-(--sc-radius-lg) border border-(--sc-line) bg-(--sc-surface-popover) shadow-(--sc-shadow-md)"
						onKeyDown={onListKeyDown}
						ref={panelRef}
						style={{ top: placement.top, left: placement.left, width: PANEL_WIDTH, maxHeight: PANEL_MAX_HEIGHT }}
					>
						<div className="flex items-center gap-2 border-b border-(--sc-line) px-2.5 py-2">
							<Search aria-hidden className="size-(--sc-icon-sm) shrink-0 text-(--sc-text-muted)" />
							<input
								aria-label={t("modelValue.searchAria", { noun })}
								className="min-w-0 flex-1 bg-transparent text-sc-md text-(--sc-text) outline-none placeholder:text-(--sc-text-subtle)"
								onChange={event => setQuery(event.target.value)}
								onKeyDown={onSearchKeyDown}
								placeholder={t("modelValue.searchPlaceholder", { noun })}
								ref={searchRef}
								value={query}
							/>
						</div>
						{notice !== undefined && (
							<p
								className="border-b border-(--sc-line) px-2.5 py-1.5 text-sc-xs text-(--sc-warning)"
								data-model-value-notice
							>
								{notice}
							</p>
						)}
						<div
							className="min-h-0 flex-1 overflow-y-auto p-1"
							ref={listRef}
							role={ready ? "listbox" : undefined}
						>
							{!ready && fetchState === "error" ? (
								<div className="flex flex-col items-center gap-2 py-6">
									<span className="px-3 text-center text-sc-sm text-(--sc-danger)">
										{fetchError ?? t("modelValue.loadFailed", { noun })}
									</span>
									<Button
										icon={<RefreshCw />}
										onClick={() => void fetchOptions()}
										size="sm"
										variant="secondary"
									>
										{t("common.retry")}
									</Button>
								</div>
							) : !ready ? (
								<div className="flex items-center justify-center py-6">
									<Spinner label={t("modelValue.loading", { noun })} size="sm" />
								</div>
							) : (
								<>
									{currentIsCustom && (
										<>
											<div className={GROUP_LABEL_CLASS}>{t("modelValue.currentCustom")}</div>
											{renderOption({ value })}
										</>
									)}
									{filteredGroups.map(group => (
										<div key={group.label || "options"} role="group" aria-label={group.label || undefined}>
											{group.label && <div className={GROUP_LABEL_CLASS}>{group.label}</div>}
											{group.options.map(renderOption)}
										</div>
									))}
									{filteredCount === 0 && !queryIsCustom && (
										<div className="px-2 py-6 text-center text-sc-sm text-(--sc-text-muted)">
											{allOptions.length === 0
												? t("modelValue.noneAvailable", { noun })
												: t("modelValue.noMatch", { noun, query: trimmedQuery })}
										</div>
									)}
									{queryIsCustom && (
										<OptionRow
											active={false}
											className={ROW_CLASS}
											onClick={() => choose(trimmedQuery)}
											size="sm"
										>
											<span className="min-w-0 flex-1 truncate">
												{t("modelValue.useCustom", { query: trimmedQuery })}
											</span>
										</OptionRow>
									)}
									{value !== "" && clearable && (
										<OptionRow
											active={false}
											className={cx(ROW_CLASS, "mt-0.5 rounded-t-none border-t border-(--sc-line)")}
											onClick={() => choose("")}
											size="sm"
										>
											<span className="min-w-0 flex-1 text-(--sc-text-muted)">
												{clearLabel ?? t("modelValue.clear")}
											</span>
										</OptionRow>
									)}
								</>
							)}
						</div>
					</div>,
				)}
		</div>
	);
}
