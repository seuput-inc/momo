/** Shared hooks, helpers, and UI shells for `components/settings/`. */

import { ArrowDown, ArrowUp, Eye, EyeOff, RefreshCw, X } from "lucide-react";
import {
	type DependencyList,
	type FormEvent,
	type HTMLAttributes,
	type KeyboardEvent,
	type MutableRefObject,
	type ReactNode,
	useCallback,
	useEffect,
	useId,
	useRef,
	useState,
} from "react";
import { z } from "zod";
import { ROLE_ORDER } from "../../../../resources/gui-bridge/model-role-contracts";
import type { ModelRoleEntry, ModelRolesResult, RpcResponse, SettingProvenance } from "../../../shared/rpc-types";
import type { UiLanguage } from "../../../shared/ui-language";
import { useActiveTabRouteReady } from "../../hooks/use-active-tab-route";
import { useShellInput } from "../../hooks/use-shell-mode";
import { saveGuiPreference } from "../../lib/display-preferences";
import { copyText, copyTextWhenRead, cx } from "../../lib/format";
import { useT } from "../../lib/i18n";
import { isImeKeyEvent } from "../../lib/ime";
import { THIS_COMPUTER_TAB } from "../../lib/local-files";
import { type TabRpc, useTabRpc } from "../../lib/tab-rpc";
import { useSessionStore } from "../../stores/session";
import { useTabsStore } from "../../stores/tabs";
import { toast, toastError } from "../../stores/toast";
import {
	Banner,
	Button,
	type ButtonVariant,
	Checkbox,
	type CheckboxProps,
	ErrorDetail,
	IconButton,
	InlineNotice,
	Input,
	type InputProps,
	Modal,
	type ModalSize,
	SkeletonRows,
} from "../common";
import { modelRoleName } from "./schema-i18n";
import { useSettingsData } from "./settings-data";

export type Translate = ReturnType<typeof useT>;
export const HAIRLINE_LIST = "divide-y divide-(--sc-line) border-y border-(--sc-line)";
const DEFAULT_SKELETON_WIDTHS = [60, 44, 70, 52] as const;

export function groupByKey<T>(items: readonly T[], keyOf: (item: T) => string): Array<[string, T[]]> {
	const groups = new Map<string, T[]>();
	for (const item of items) {
		const key = keyOf(item);
		const bucket = groups.get(key);
		if (bucket) bucket.push(item);
		else groups.set(key, [item]);
	}
	return [...groups.entries()].sort((a, b) => a[0].localeCompare(b[0]));
}

export function moveListItem<T>(list: readonly T[], index: number, delta: -1 | 1): T[] {
	const target = index + delta;
	if (index < 0 || index >= list.length || target < 0 || target >= list.length) return [...list];
	const next = [...list];
	const [item] = next.splice(index, 1);
	next.splice(target, 0, item);
	return next;
}

export async function readLocalTextFile(file: string, maxBytes: number, fallbackError: string): Promise<string> {
	const read = await window.omp.fs.read(file, maxBytes, THIS_COMPUTER_TAB);
	if (!read.ok || read.binary || read.truncated) throw new Error(read.error ?? fallbackError);
	return read.content;
}

export function useAsyncAction() {
	const [busy, setBusy] = useState(false);
	const run = useCallback(async (action: () => Promise<unknown>, errorTitle?: string): Promise<boolean> => {
		setBusy(true);
		try {
			await action();
			return true;
		} catch (error) {
			if (errorTitle) toastError({ title: errorTitle, error });
			return false;
		} finally {
			setBusy(false);
		}
	}, []);
	return { busy, run };
}

export function useBusyAction<K extends string | number = string>() {
	const [busy, setBusy] = useState<K | null>(null);
	const run = useCallback(
		async <T,>(
			key: K,
			action: () => Promise<T>,
			errorTitle?: string | ((error: unknown) => string),
		): Promise<T | undefined> => {
			setBusy(key);
			try {
				return await action();
			} catch (error) {
				if (errorTitle)
					toastError({ title: typeof errorTitle === "function" ? errorTitle(error) : errorTitle, error });
				return undefined;
			} finally {
				setBusy(null);
			}
		},
		[],
	);
	return { busy, run };
}

export function useConfirm<T>() {
	const [target, setTarget] = useState<T | null>(null);
	const ask = useCallback((next: T) => setTarget(next), []);
	const cancel = useCallback(() => setTarget(null), []);
	const confirm = useCallback(
		(onConfirmed: (value: T) => unknown) => {
			const current = target;
			setTarget(null);
			if (current !== null) void onConfirmed(current);
		},
		[target],
	);
	return { target, ask, cancel, confirm };
}

export function usePreference<T, Initial = T>(
	key: string,
	options: { parse: (stored: unknown) => T; initial?: Initial; fallback?: T; loadErrorTitle?: string },
): [T | Initial, (next: T) => void] {
	const [value, setValue] = useState<T | Initial>(() =>
		"initial" in options ? (options.initial as Initial) : (options.fallback as T),
	);
	const optsRef = useRef(options);
	optsRef.current = options;

	useEffect(() => {
		let live = true;
		void Promise.resolve()
			.then(() => window.omp.prefs?.get(key))
			.then(
				stored => live && setValue(optsRef.current.parse(stored)),
				error => {
					if (!live) return;
					if (optsRef.current.fallback !== undefined) setValue(optsRef.current.fallback);
					if (optsRef.current.loadErrorTitle) toastError({ title: optsRef.current.loadErrorTitle, error });
				},
			);
		return () => {
			live = false;
		};
	}, [key]);

	const set = useCallback((next: T) => void saveGuiPreference(key, next, () => setValue(next)), [key]);
	return [value, set];
}

export function useMainPreference(key: string, fallback = false): [boolean, (next: boolean) => void] {
	return usePreference<boolean>(key, { parse: stored => (typeof stored === "boolean" ? stored : fallback), fallback });
}

export function useAsyncRead<T>(read: () => Promise<T>, deps: DependencyList = []): T | undefined {
	const [value, setValue] = useState<T | undefined>(undefined);
	const readRef = useRef(read);
	readRef.current = read;
	useEffect(
		() => {
			let live = true;
			void Promise.resolve()
				.then(() => readRef.current())
				.then(
					result => live && setValue(result),
					() => undefined,
				);
			return () => {
				live = false;
			};
		},
		// biome-ignore lint/correctness/useExhaustiveDependencies: callers pass explicit deps for re-reading.
		deps,
	);
	return value;
}

export function useCopyFeedback(failedMessage?: string) {
	const t = useT();
	const [copied, setCopied] = useState(false);
	useEffect(() => {
		if (!copied) return;
		const timer = window.setTimeout(() => setCopied(false), 1500);
		return () => window.clearTimeout(timer);
	}, [copied]);

	const copy = useCallback(
		(text: string | (() => string | Promise<string>)) => {
			const value = typeof text === "function" ? text() : text;
			void (typeof value === "string" ? copyText(value) : copyTextWhenRead(value)).then(ok => {
				if (ok) setCopied(true);
				else toast({ variant: "error", message: failedMessage ?? t("common.copyFailed") });
			});
		},
		[failedMessage, t],
	);

	const liveRegion = (
		<span aria-live="polite" className="sr-only" role="status">
			{copied ? t("common.copied") : ""}
		</span>
	);
	return { copied, copy, liveRegion };
}

export function copyWithToast(text: string, successMessage: string, failedMessage: string): void {
	void copyText(text).then(ok =>
		toast({ variant: ok ? "success" : "error", message: ok ? successMessage : failedMessage }),
	);
}

export function onDraftKeyDown<E extends HTMLInputElement | HTMLTextAreaElement>(
	event: KeyboardEvent<E>,
	handlers: { onEnter?: (target: E) => void; onEscape?: (target: E) => void; discardRef?: MutableRefObject<boolean> },
): void {
	if (isImeKeyEvent(event)) return;
	if (event.key === "Enter" && handlers.onEnter) {
		event.preventDefault?.();
		handlers.onEnter(event.currentTarget);
	} else if (event.key === "Escape" && handlers.onEscape) {
		event.preventDefault?.();
		if (handlers.discardRef) handlers.discardRef.current = true;
		handlers.onEscape(event.currentTarget);
	}
}

/** Enter commits a draft field by blurring it (the field saves on blur). */
export const blurOnEnter = (event: KeyboardEvent<HTMLInputElement | HTMLTextAreaElement>) =>
	onDraftKeyDown(event, { onEnter: target => target.blur() });

export function useDraftText(committed: string, onCommit: (draft: string) => void) {
	const [draft, setDraft] = useState(committed);
	const [editing, setEditing] = useState(false);
	const discardRef = useRef(false);

	useEffect(() => {
		if (!editing) setDraft(committed);
	}, [committed, editing]);

	const onFocus = () => {
		discardRef.current = false;
		setEditing(true);
	};
	const onBlur = () => {
		setEditing(false);
		if (discardRef.current) {
			discardRef.current = false;
			setDraft(committed);
			return;
		}
		onCommit(draft);
	};
	const onKeyDown = (event: KeyboardEvent<HTMLInputElement>) =>
		onDraftKeyDown(event, {
			discardRef,
			onEnter: target => target.blur(),
			onEscape: target => {
				setDraft(committed);
				setEditing(false);
				target.blur();
			},
		});

	const inputProps = {
		value: draft,
		onChange: (event: { target: { value: string } }) => setDraft(event.target.value),
		onFocus,
		onBlur,
		onKeyDown,
	};
	return { draft, setDraft, editing, onFocus, onBlur, onKeyDown, inputProps };
}

export function useTabRoute() {
	const sidecarReady = useSessionStore(state => state.status) === "ready";
	const cwd = useSessionStore(state => state.cwd);
	const activeTabId = useTabsStore(state => state.activeTabId);
	const routeReady = useActiveTabRouteReady();
	return { sidecarReady, routeReady, ready: sidecarReady && routeReady, routeKey: `${activeTabId ?? "none"}:${cwd}` };
}

export interface TabRpcResource<T> {
	data: T | null;
	error: string | null;
	loading: boolean;
	loaded: boolean;
	ready: boolean;
	refresh: () => Promise<void>;
}

export function useTabRpcResource<T>({
	active,
	fetcher,
	pick,
	notConnectedKey,
	retryOnRevisit = false,
	deferMicrotask = false,
}: {
	active: boolean;
	fetcher: (rpc: TabRpc) => Promise<RpcResponse>;
	pick?: (data: unknown) => T;
	notConnectedKey: string;
	retryOnRevisit?: boolean;
	deferMicrotask?: boolean;
}): TabRpcResource<T> {
	const client = useTabRpc();
	const t = useT();
	const { ready, routeReady, routeKey } = useTabRoute();
	const [data, setData] = useState<T | null>(null);
	const [error, setError] = useState<string | null>(null);
	const [loading, setLoading] = useState(false);
	const [loaded, setLoaded] = useState(false);
	const attemptedRef = useRef(false);
	const requestRef = useRef(0);
	const routeRef = useRef(routeKey);

	const load = useCallback(async () => {
		if (!ready) {
			setError(t(notConnectedKey));
			return;
		}
		const request = ++requestRef.current;
		const requestRoute = routeKey;
		setLoading(true);
		setError(null);
		try {
			const res = await fetcher(client);
			if (request !== requestRef.current || requestRoute !== routeRef.current) return;
			if (res.success) {
				setData(pick ? pick(res.data) : (res.data as T));
				setLoaded(true);
			} else {
				setError(res.error);
			}
		} catch (cause) {
			if (request === requestRef.current && requestRoute === routeRef.current) setError(String(cause));
		} finally {
			if (request === requestRef.current && requestRoute === routeRef.current) setLoading(false);
		}
	}, [ready, routeKey, fetcher, client, pick, t, notConnectedKey]);

	useEffect(() => {
		routeRef.current = routeKey;
		requestRef.current += 1;
		attemptedRef.current = false;
		setData(null);
		setError(null);
		setLoading(false);
		setLoaded(false);
	}, [routeKey]);

	useEffect(() => {
		if (!active || !routeReady) return;
		if (retryOnRevisit ? loaded : attemptedRef.current) return;
		attemptedRef.current = true;
		if (!deferMicrotask) {
			void load();
			return;
		}
		let cancelled = false;
		queueMicrotask(() => {
			if (!cancelled) void load();
		});
		return () => {
			cancelled = true;
		};
	}, [active, routeReady, retryOnRevisit, loaded, deferMicrotask, load]);

	return { data, error, loading, loaded, ready, refresh: load };
}

export function useRowMutation(refresh: () => Promise<void>, ready = true) {
	const [busyKey, setBusyKey] = useState<string | null>(null);
	const [overrides, setOverrides] = useState<Readonly<Record<string, boolean>>>({});

	const effective = useCallback((key: string, base: boolean): boolean => overrides[key] ?? base, [overrides]);
	const run = useCallback(
		async (
			key: string,
			next: boolean | null,
			action: () => Promise<RpcResponse>,
			errorTitle: string,
			options?: { onSuccess?: (res: RpcResponse) => void | Promise<void>; shouldReportError?: () => boolean },
		) => {
			if (!ready) return;
			setBusyKey(key);
			if (next !== null) setOverrides(prev => ({ ...prev, [key]: next }));
			const clearOverride = () =>
				setOverrides(prev => {
					if (!(key in prev)) return prev;
					const { [key]: _, ...rest } = prev;
					return rest;
				});
			const report = () => !options?.shouldReportError || options.shouldReportError();
			try {
				const res = await action();
				if (!res.success) {
					clearOverride();
					if (report()) toastError({ title: errorTitle, error: res });
					return;
				}
				await options?.onSuccess?.(res);
				if (report()) await refresh();
				clearOverride();
			} catch (cause) {
				clearOverride();
				if (report()) toastError({ title: errorTitle, error: cause });
			} finally {
				setBusyKey(null);
			}
		},
		[ready, refresh],
	);

	return { busyKey, effective, run };
}

export function runTabRpc<T>(
	call: () => Promise<{ success: boolean; data?: unknown; error?: string }>,
	failTitle: string,
): Promise<{ ok: true; data: T } | { ok: false }> {
	return call().then(
		response => {
			if (response.success) return { ok: true as const, data: response.data as T };
			toastError({ title: failTitle, error: response });
			return { ok: false as const };
		},
		cause => {
			toastError({ title: failTitle, error: cause });
			return { ok: false as const };
		},
	);
}

export function RpcSkeleton({
	widths = DEFAULT_SKELETON_WIDTHS,
	className = "py-2",
}: {
	widths?: readonly number[];
	className?: string;
}) {
	const t = useT();
	return <SkeletonRows className={className} label={t("common.loading")} widths={widths} />;
}

type ErrorBannerProps = {
	title: string;
	error: unknown;
	onRetry: () => void;
	retryDisabled?: boolean;
	retryDisabledReason?: string;
	retryTitle?: string;
	retryVariant?: ButtonVariant;
	retryIcon?: ReactNode;
	live?: boolean;
	className?: string;
};

export function SettingsErrorBanner(p: ErrorBannerProps) {
	const t = useT();
	return (
		<Banner
			actions={
				<Button
					disabled={p.retryDisabled}
					disabledReason={p.retryDisabledReason}
					icon={p.retryIcon}
					onClick={p.onRetry}
					size="sm"
					title={p.retryTitle}
					variant={p.retryVariant}
				>
					{t("common.retry")}
				</Button>
			}
			className={p.className}
			live={p.live}
			title={p.title}
			variant="danger"
		>
			<ErrorDetail error={p.error} />
		</Banner>
	);
}

export function SettingsLoadGate({
	ready,
	errorTitle,
	retryVariant = "secondary",
	retryIcon = <RefreshCw />,
	live = true,
	loadingFallback,
	skeletonWidths,
	children,
	...banner
}: Omit<ErrorBannerProps, "title"> & {
	ready: boolean;
	errorTitle: string;
	loadingFallback?: ReactNode;
	skeletonWidths?: readonly number[];
	children: ReactNode;
}) {
	if (ready) return <>{children}</>;
	if (banner.error) {
		return (
			<SettingsErrorBanner
				{...banner}
				live={live}
				retryIcon={retryIcon}
				retryVariant={retryVariant}
				title={errorTitle}
			/>
		);
	}
	return <>{loadingFallback ?? <RpcSkeleton widths={skeletonWidths} />}</>;
}

export function RetryNotice(p: {
	title: ReactNode;
	detail?: unknown;
	disabled?: boolean;
	onRetry?: () => void;
	live?: boolean;
	tone?: "danger" | "warning" | "info" | "pending";
	variant?: ButtonVariant;
	retryIcon?: boolean;
	className?: string;
}) {
	const t = useT();
	return (
		<InlineNotice
			action={
				p.onRetry ? (
					<Button
						disabled={p.disabled}
						icon={(p.retryIcon ?? true) ? <RefreshCw /> : undefined}
						onClick={p.onRetry}
						size="sm"
						variant={p.variant ?? "ghost"}
					>
						{t("common.retry")}
					</Button>
				) : undefined
			}
			className={p.className}
			detail={p.detail}
			live={p.live}
			title={p.title}
			tone={p.tone ?? "danger"}
		/>
	);
}

export function FormModal(p: {
	open: boolean;
	onClose: () => void;
	title: ReactNode;
	size?: ModalSize;
	saving?: boolean;
	submitLabel: ReactNode;
	submitDisabled?: boolean;
	submitVariant?: ButtonVariant;
	submitTestAttrs?: Record<string, string | boolean | undefined>;
	cancelLabel?: ReactNode;
	onSubmit: () => void | Promise<void>;
	formClassName?: string;
	formProps?: Omit<HTMLAttributes<HTMLFormElement>, "id" | "onSubmit" | "className"> &
		Record<`data-${string}`, string | boolean | undefined>;
	footerExtra?: ReactNode;
	children: ReactNode;
}) {
	const t = useT();
	const formId = useId();
	const saving = p.saving ?? false;
	const handleSubmit = (event: FormEvent<HTMLFormElement>) => {
		event.preventDefault();
		void p.onSubmit();
	};
	return (
		<Modal
			footer={
				<>
					{p.footerExtra}
					<Button disabled={saving} onClick={p.onClose} size="sm" variant="ghost">
						{p.cancelLabel ?? t("common.cancel")}
					</Button>
					<Button
						{...p.submitTestAttrs}
						disabled={p.submitDisabled || saving}
						loading={saving}
						onClick={() => void p.onSubmit()}
						size="sm"
						type="button"
						variant={p.submitVariant ?? "primary"}
					>
						{p.submitLabel}
					</Button>
				</>
			}
			onClose={p.onClose}
			open={p.open}
			size={p.size ?? "md"}
			title={p.title}
		>
			<form
				{...p.formProps}
				className={p.formClassName ?? "flex flex-col gap-3"}
				id={formId}
				onSubmit={handleSubmit}
			>
				{p.children}
			</form>
		</Modal>
	);
}

export function SecretInput({
	showLabel,
	hideLabel,
	disabled,
	...rest
}: Omit<InputProps, "type" | "trailing"> & { showLabel: string; hideLabel: string }) {
	const [show, setShow] = useState(false);
	return (
		<Input
			autoComplete="off"
			disabled={disabled}
			mono
			spellCheck={false}
			trailing={
				<IconButton
					disabled={disabled}
					icon={show ? <EyeOff /> : <Eye />}
					label={show ? hideLabel : showLabel}
					onClick={() => setShow(prev => !prev)}
					size="sm"
				/>
			}
			type={show ? "text" : "password"}
			{...rest}
		/>
	);
}

export function CheckRow({
	label,
	hint,
	className,
	labelClassName,
	...checkboxProps
}: Omit<CheckboxProps, "className"> & {
	label: ReactNode;
	hint?: ReactNode;
	className?: string;
	labelClassName?: string;
}) {
	return (
		<label
			className={cx(
				"flex cursor-pointer gap-2 text-sc-sm text-(--sc-text)",
				hint ? "items-start" : "items-center",
				className,
			)}
			data-check-label
		>
			<Checkbox className={hint ? "mt-0.5" : undefined} {...checkboxProps} />
			{hint ? (
				<span className="min-w-0">
					<span className={cx("block text-(--sc-text)", labelClassName)}>{label}</span>
					<span className="block text-sc-xs text-(--sc-text-muted)">{hint}</span>
				</span>
			) : (
				<span className={labelClassName}>{label}</span>
			)}
		</label>
	);
}

export function OrderedItemControls(p: {
	index: number;
	length: number;
	disabled?: boolean;
	onMoveUp: () => void;
	onMoveDown: () => void;
	onRemove: () => void;
	moveUpLabel: string;
	moveDownLabel: string;
	removeLabel: string;
	removeIcon?: ReactNode;
	removeTone?: "danger";
	variant?: "ghost" | "secondary";
	containerAttrs?: Record<string, string | boolean | undefined>;
	removeAttrs?: Record<string, string | boolean | undefined>;
	className?: string;
}) {
	const touch = useShellInput() === "touch";
	return (
		<span
			{...p.containerAttrs}
			className={cx("flex shrink-0 items-center", touch ? "gap-3" : "gap-0.5", p.className)}
		>
			<IconButton
				disabled={p.disabled || p.index === 0}
				icon={<ArrowUp />}
				label={p.moveUpLabel}
				onClick={p.onMoveUp}
				size="sm"
				variant={p.variant}
			/>
			<IconButton
				disabled={p.disabled || p.index === p.length - 1}
				icon={<ArrowDown />}
				label={p.moveDownLabel}
				onClick={p.onMoveDown}
				size="sm"
				variant={p.variant}
			/>
			<IconButton
				{...p.removeAttrs}
				disabled={p.disabled}
				icon={p.removeIcon ?? <X />}
				label={p.removeLabel}
				onClick={p.onRemove}
				size="sm"
				tone={p.removeTone}
				variant={p.variant}
			/>
		</span>
	);
}

const schemaSettingResultSchema = z.object({
	value: z.unknown(),
	provenance: z
		.object({
			layers: z.array(z.enum(["global", "project", "overlay", "runtime"])),
			globalValue: z.unknown(),
			globalPath: z.string().optional(),
		})
		.optional(),
});

export function useSchemaSettingWriter(resetDeps: DependencyList) {
	const t = useT();
	const tabRpc = useTabRpc();
	const { onCommitted } = useSettingsData();
	const [saved, setSaved] = useState<Record<string, SettingProvenance>>({});
	const [saving, setSaving] = useState(false);

	useEffect(
		() => {
			setSaved({});
		},
		// biome-ignore lint/correctness/useExhaustiveDependencies: fresh schema provenance replaces the last saved one.
		resetDeps,
	);

	const write = useCallback(
		async (
			path: string,
			value: unknown,
			options?: { landed?: (effective: unknown) => boolean; overriddenMessage?: string },
		): Promise<boolean> => {
			setSaving(true);
			try {
				const res = await tabRpc.setSetting(path, value);
				if (!res.success) {
					toastError({ title: t("settings.saveFailed"), error: res });
					return false;
				}
				const data = schemaSettingResultSchema.safeParse(res.data);
				if (!data.success) throw new Error(t("settings.savedUnverified"));
				onCommitted(path, data.data.value);
				if (data.data.provenance) setSaved(prev => ({ ...prev, [path]: data.data.provenance! }));
				if (options?.landed && !options.landed(data.data.value)) {
					if (options.overriddenMessage) toast({ variant: "warning", message: options.overriddenMessage });
					return false;
				}
				return true;
			} catch (error) {
				toastError({ title: t("settings.saveFailed"), error });
				return false;
			} finally {
				setSaving(false);
			}
		},
		[onCommitted, t, tabRpc],
	);

	return { saved, saving, setSaving, write };
}

export function roleRank(roleId: string): number {
	const index = ROLE_ORDER.indexOf(roleId);
	return index >= 0 ? index : ROLE_ORDER.length;
}

export function resolveRoleName(roles: readonly ModelRoleEntry[], lang: UiLanguage, id: string): string {
	const entry = roles.find(role => role.id === id);
	return entry ? modelRoleName(lang, entry.name) : id;
}

export function useModelRoles(enabled = true) {
	const tabRpc = useTabRpc();
	const sidecarReady = useSessionStore(state => state.status) === "ready";
	const [roles, setRoles] = useState<ModelRoleEntry[]>([]);
	const [loaded, setLoaded] = useState(false);
	const [loading, setLoading] = useState(false);
	const [error, setError] = useState<string | null>(null);

	const load = useCallback(async () => {
		if (!enabled) return;
		if (!sidecarReady) {
			setError(null);
			setLoading(false);
			return;
		}
		setLoading(true);
		try {
			const res = await tabRpc.getModelRoles();
			if (res.success) {
				setRoles((res.data as ModelRolesResult).roles);
				setLoaded(true);
				setError(null);
			} else {
				setError(res.error);
			}
		} catch (cause) {
			setError(cause instanceof Error ? cause.message : String(cause));
		} finally {
			setLoading(false);
		}
	}, [enabled, sidecarReady, tabRpc.getModelRoles]);

	useEffect(() => {
		if (!enabled) return;
		void load();
		return window.omp.events.onConfigUpdate(() => void load());
	}, [enabled, load]);

	return { roles, loaded, loading, error, load, sidecarReady };
}
