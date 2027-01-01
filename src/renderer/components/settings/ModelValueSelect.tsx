import { Check, ChevronDown, RefreshCw, Search, TriangleAlert } from "lucide-react";
import { type KeyboardEvent, useCallback, useEffect, useMemo, useRef, useState } from "react";
import type { ProvidersResult } from "../../../shared/rpc-types";
import { cx } from "../../lib/format";
import { useT } from "../../lib/i18n";
import { isImeKeyEvent } from "../../lib/ime";
import { useModelStore } from "../../stores/model";
import { Button, OptionRow, Spinner } from "../common";
import { isTopmostDialog, registerDialogLayer } from "../common/dialog-layer";
import { OverlayPortal } from "../common/OverlayPortal";
import { ProviderMark } from "./providers/ProviderMark";
import { modelDisplayName } from "./providers/provider-catalog";
import {
	accountProviderName,
	type CompactModelLabel,
	compactModelLabel,
	compactModelLabels,
	compareProviderNames,
	groupModelsByProvider,
	type ModelRef,
	stockModelCompany,
	stockModelKey,
	stockModelService,
	uniqueStockModels,
} from "./providers/provider-marks";

export type SettingRefKind = "model" | "provider";

export function settingRefKind(path: string): SettingRefKind | null {
	const segment = path.slice(path.lastIndexOf(".") + 1);
	if (/model$/i.test(segment)) return "model";
	if (/provider$/i.test(segment)) return "provider";
	return null;
}

export interface ModelValueOption {
	value: string;
	alternates?: ModelValueOption[];
	label?: string;
	suffix?: string;
	provider?: string;
	fullName?: string;
	detail?: string;
	disabled?: boolean;
}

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

export function modelValueGroups(
	models: readonly ModelRef[],
	providers: readonly { id: string; name: string }[],
	labels?: ReadonlyMap<string, CompactModelLabel>,
): ModelValueGroup[] {
	const selectors = new Map<string, Map<string, ModelRef>>();
	for (const model of models) {
		const key = stockModelKey(model);
		const values = selectors.get(key) ?? new Map<string, ModelRef>();
		values.set(`${model.provider}/${model.id}`, model);
		selectors.set(key, values);
	}
	const unique = uniqueStockModels(models);
	const named = labels ?? compactModelLabels(unique);
	const routeOption = (model: ModelRef) => {
		const option = modelValueOption(model, named);
		const service = stockModelService(model.provider);
		if (service) option.suffix = [service, option.suffix].filter(Boolean).join(" · ");
		return option;
	};
	return groupModelsByProvider(unique, providers).map(group => ({
		label: group.name,
		options: group.models.map(model => {
			const option = routeOption(model);
			const values = selectors.get(stockModelKey(model));
			if (values && values.size > 1)
				option.alternates = [...values]
					.filter(([value]) => value !== option.value)
					.map(([, route]) => routeOption(route));
			return option;
		}),
	}));
}

type FetchState = "idle" | "loading" | "error" | "ready";

async function modelOptions(read: () => Promise<ProvidersResult>): Promise<ModelValueGroup[]> {
	const { models, providers } = await read();
	return modelValueGroups(models, providers);
}

async function providerOptions(read: () => Promise<ProvidersResult>): Promise<ModelValueGroup[]> {
	const { providers } = await read();
	const company = (id: string) => accountProviderName(stockModelCompany(id));
	const options = [...providers]
		.sort(
			(a, b) =>
				compareProviderNames(company(a.id), company(b.id)) ||
				compareProviderNames(a.name, b.name) ||
				compareProviderNames(a.id, b.id),
		)
		.map(p => ({ value: p.id, provider: p.id, detail: p.name, disabled: p.disabled }));
	return [{ label: "", options }];
}

const matches = (option: ModelValueOption, needle: string) =>
	[
		option.value,
		option.label,
		option.fullName,
		option.detail,
		option.suffix,
		...(option.alternates?.map(route => route.value) ?? []),
	].some(text => (text ?? "").toLowerCase().includes(needle));
const optionTitle = (option: ModelValueOption) =>
	option.fullName === undefined ? undefined : `${option.fullName} · ${option.value}`;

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
const PANEL_MARGIN = 8;

// A phone keyboard can shrink and pan the visual viewport without resizing the window.
function panelPlacement(rect: DOMRect) {
	const viewport = window.visualViewport;
	const left = (viewport?.offsetLeft ?? 0) + PANEL_MARGIN;
	const top = (viewport?.offsetTop ?? 0) + PANEL_MARGIN;
	const width = Math.max(0, (viewport?.width ?? window.innerWidth) - 2 * PANEL_MARGIN);
	const height = Math.max(0, (viewport?.height ?? window.innerHeight) - 2 * PANEL_MARGIN);
	const panelWidth = Math.min(PANEL_WIDTH, width);
	const maxHeight = Math.min(PANEL_MAX_HEIGHT, height);
	const below = rect.bottom + 4;
	const above = rect.top - maxHeight - 4;
	const preferred = below + maxHeight > top + height && above >= top ? above : below;
	return {
		left: Math.max(left, Math.min(rect.right - panelWidth, left + width - panelWidth)),
		top: Math.max(top, Math.min(preferred, top + height - maxHeight)),
		width: panelWidth,
		maxHeight,
	};
}

const ROW_CLASS =
	"gap-2 rounded-(--sc-radius-sm) px-2 text-sc-md text-(--sc-text) transition-colors duration-(--sc-duration-instant) focus-visible:bg-(--sc-hover) disabled:cursor-not-allowed";
const GROUP_LABEL_CLASS =
	"px-2 pt-2 pb-0.5 text-sc-2xs font-semibold tracking-wide text-(--sc-text-muted) uppercase first:pt-1";

interface ModelValueSelectBaseProps {
	value: string;
	disabled?: boolean;
	onCommit: (value: string) => void;
	/** Keep a rejected custom selection open for correction, preserving the saved value. */
	parseValue?: (input: string) => { value: string } | { error: string };
	placeholder?: string;
	searchPlaceholder?: string;
	noun?: string;
	ariaLabel?: string;
	labelSuffix?: string;
	id?: string;
	title?: string;
	clearLabel?: string;
	clearable?: boolean;
	compact?: boolean;
	notice?: string;
	device?: string | null;
}

type ModelValueSelectProps = ModelValueSelectBaseProps &
	(
		| { kind: SettingRefKind; groups?: undefined; allowCustom?: undefined }
		| { kind?: SettingRefKind; groups: readonly ModelValueGroup[]; allowCustom?: boolean }
	);

export function ModelValueSelect({
	kind,
	device,
	value,
	disabled,
	onCommit,
	parseValue,
	placeholder,
	searchPlaceholder,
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
	const [query, setQuery] = useState("");
	const [inputError, setInputError] = useState<string>();
	const [fetched, setFetched] = useState<readonly ModelValueGroup[]>([]);
	const [fetchState, setFetchState] = useState<FetchState>("idle");
	const [fetchError, setFetchError] = useState<string | null>(null);
	const [placement, setPlacement] = useState<ReturnType<typeof panelPlacement> | null>(null);
	const open = placement !== null;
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
			setPlacement(null);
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
		if (disabled) setPlacement(null);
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
			setPlacement(null);
		};
		const viewport = window.visualViewport;
		const reposition = (event: Event) => {
			const trigger = triggerRef.current;
			// The transcript behind a sheet can scroll when the keyboard opens.
			if (!trigger || (event.target instanceof Element && !event.target.contains(trigger))) return;
			const rect = trigger.getBoundingClientRect();
			// Panning the visual viewport to the focused search field can hide the trigger.
			// Only scrolling the underlying page or sheet should dismiss the dropdown.
			if (event.type === "scroll" && event.target !== viewport) {
				const bounds =
					event.target instanceof Element
						? event.target.getBoundingClientRect()
						: { top: 0, bottom: window.innerHeight };
				if (rect.bottom <= bounds.top || rect.top >= bounds.bottom) {
					setPlacement(null);
					return;
				}
			}
			const next = panelPlacement(rect);
			setPlacement(current => current && next);
		};
		window.addEventListener("resize", reposition);
		viewport?.addEventListener("resize", reposition);
		viewport?.addEventListener("scroll", reposition);
		document.addEventListener("mousedown", onMouseDown);
		document.addEventListener("scroll", reposition, true);
		return () => {
			window.removeEventListener("resize", reposition);
			viewport?.removeEventListener("resize", reposition);
			viewport?.removeEventListener("scroll", reposition);
			document.removeEventListener("mousedown", onMouseDown);
			document.removeEventListener("scroll", reposition, true);
		};
	}, [open]);

	const openPanel = () => {
		const rect = triggerRef.current?.getBoundingClientRect();
		if (rect) setPlacement(panelPlacement(rect));
		setQuery("");
		setInputError(undefined);
	};

	const choose = (next: string) => {
		const parsed = parseValue?.(next) ?? { value: next };
		if ("error" in parsed) {
			setInputError(parsed.error);
			searchRef.current?.focus();
			return;
		}
		setPlacement(null);
		setQuery("");
		triggerRef.current?.focus();
		if (parsed.value !== value) onCommit(parsed.value);
	};

	// An existing selection may name a different route to the same model. Keep that value on its one row.
	const sourceGroups = useMemo(
		() =>
			(groups ?? fetched).map(group => ({
				...group,
				options: group.options.map(option => {
					const selected = option.alternates?.find(route => route.value === value);
					if (!selected || !option.alternates) return option;
					const { alternates, ...first } = option;
					return { ...selected, alternates: [first, ...alternates.filter(route => route !== selected)] };
				}),
			})),
		[groups, fetched, value],
	);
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
		!allOptions.some(
			option =>
				option.value.toLowerCase() === loweredQuery ||
				option.alternates?.some(other => other.value.toLowerCase() === loweredQuery),
		);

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
		if (currentOption || value === "") return currentOption;
		if (kind === "provider") return { value, provider: value };
		if (device !== undefined || kind !== "model") return undefined;
		const known = storeModels.find(model => `${model.provider}/${model.id}` === value);
		return known ? modelValueOption(known, compactModelLabels(storeModels)) : undefined;
	}, [currentOption, device, kind, storeModels, value]);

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
		// A typed provider/model can be a prefix of a different route, e.g. vendor/model:free.
		if (allowCustom && parseValue && kind === "model" && (trimmedQuery.includes("/") || trimmedQuery.includes(":"))) {
			choose(trimmedQuery);
			return;
		}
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
				onClick={() => (open ? setPlacement(null) : openPanel())}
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
			{placement && (
				<OverlayPortal
					className="no-drag fixed z-(--sc-z-popover) flex flex-col overflow-hidden rounded-(--sc-radius-lg) border border-(--sc-line) bg-(--sc-surface-popover) shadow-(--sc-shadow-md)"
					onKeyDown={onListKeyDown}
					ref={panelRef}
					style={placement}
				>
					<div className="flex items-center gap-2 border-b border-(--sc-line) px-2.5 py-2">
						<Search aria-hidden className="size-(--sc-icon-sm) shrink-0 text-(--sc-text-muted)" />
						<input
							aria-invalid={inputError ? true : undefined}
							aria-label={t("modelValue.searchAria", { noun })}
							className="min-w-0 flex-1 bg-transparent text-sc-md text-(--sc-text) outline-none placeholder:text-(--sc-text-subtle)"
							onChange={event => {
								setInputError(undefined);
								setQuery(event.target.value);
							}}
							onKeyDown={onSearchKeyDown}
							placeholder={searchPlaceholder ?? t("modelValue.searchPlaceholder", { noun })}
							ref={searchRef}
							value={query}
						/>
					</div>
					{inputError && (
						<p role="alert" className="px-2.5 py-1 text-sc-sm text-(--sc-danger)">
							{inputError}
						</p>
					)}
					{notice !== undefined && (
						<p
							className="border-b border-(--sc-line) px-2.5 py-1.5 text-sc-md text-(--sc-warning)"
							data-model-value-notice
						>
							{notice}
						</p>
					)}
					<div className="min-h-0 flex-1 overflow-y-auto p-1" ref={listRef} role={ready ? "listbox" : undefined}>
						{!ready && fetchState === "error" ? (
							<div className="flex flex-col items-center gap-2 py-6">
								<span className="px-3 text-center text-sc-sm text-(--sc-danger)">
									{fetchError ?? t("modelValue.loadFailed", { noun })}
								</span>
								<Button icon={<RefreshCw />} onClick={() => void fetchOptions()} size="sm" variant="secondary">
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
				</OverlayPortal>
			)}
		</div>
	);
}
