/**
 * Shared pure hooks and helpers for side-panel views: RPC unwrapping, cached reads,
 * dialog async loads, latest-value refs, and small immutable collection helpers.
 */
import { type DependencyList, type RefObject, useCallback, useEffect, useRef, useState } from "react";
import type { RpcResponse } from "../../../shared/rpc-types";
import { errorDetail } from "../../lib/error-detail";
import { lastRead, rememberRead } from "../../lib/last-read";

export function causeMessage(cause: unknown): string {
	return cause instanceof Error ? cause.message : String(cause);
}

/** Keeps a ref synchronously aligned with the latest rendered value. */
export function useLatest<T>(value: T): RefObject<T> {
	const ref = useRef(value);
	ref.current = value;
	return ref;
}

export function toggleSetItem<T>(previous: Set<T>, item: T): Set<T> {
	const next = new Set(previous);
	if (next.has(item)) next.delete(item);
	else next.add(item);
	return next;
}

export function joinPath(root: string, relative: string): string {
	return `${root.replace(/[\\/]+$/, "")}/${relative}`;
}

export function omitKey<T>(record: Record<string, T>, key: string): Record<string, T> {
	if (!(key in record)) return record;
	const { [key]: _, ...rest } = record;
	return rest;
}

/** Resolves an RPC response's `data` or throws a clear error message. */
export async function unwrapRpc<T>(promise: Promise<RpcResponse>, fallback: string): Promise<T> {
	const response = await promise;
	if (!response.success) throw new Error(response.error ?? fallback);
	return response.data as T;
}

export interface CachedRpcOptions<T> {
	enabled?: boolean;
	device?: string;
	cacheKey?: string;
	persist?: boolean;
	/** Keep already-shown data while reloading the same cache key (avoids flicker on refresh). */
	keepOnSameKey?: boolean;
	/** Optional gate on writing the resolved value to the last-read cache. */
	shouldRemember?: (data: T) => boolean;
	/** Called when the read fails; defaults to setting `error` to `errorDetail(cause)`. */
	formatError?: (cause: unknown) => string;
	fetcher: () => Promise<T>;
	deps: DependencyList;
}

export interface CachedRpcState<T> {
	data: T | null;
	setData: React.Dispatch<React.SetStateAction<T | null>>;
	loading: boolean;
	error: string | null;
	setError: React.Dispatch<React.SetStateAction<string | null>>;
}

/**
 * Reads an async resource (typically an RPC command), seeding immediately from the last-read
 * snapshot cache when `cacheKey` is supplied and replacing it in place when the live read settles.
 */
export function useCachedRpc<T>({
	enabled = true,
	device,
	cacheKey,
	persist,
	keepOnSameKey = false,
	shouldRemember,
	formatError,
	fetcher,
	deps,
}: CachedRpcOptions<T>): CachedRpcState<T> {
	const [data, setData] = useState<T | null>(() =>
		enabled && cacheKey ? (lastRead<T>(device, cacheKey) ?? null) : null,
	);
	const [loading, setLoading] = useState(false);
	const [error, setError] = useState<string | null>(null);
	const lastKeyRef = useRef<string | undefined>(cacheKey);
	const fetcherRef = useLatest(fetcher);
	const shouldRememberRef = useLatest(shouldRemember);
	const formatErrorRef = useLatest(formatError);

	// biome-ignore lint/correctness/useExhaustiveDependencies: callers pass explicit deps; refs hold latest callbacks.
	useEffect(() => {
		const sameKey = lastKeyRef.current === cacheKey;
		lastKeyRef.current = cacheKey;
		if (!enabled) {
			setLoading(false);
			return;
		}
		let active = true;
		if (!(keepOnSameKey && sameKey)) setData(cacheKey ? (lastRead<T>(device, cacheKey) ?? null) : null);
		setError(null);
		setLoading(true);
		void fetcherRef
			.current()
			.then(value => {
				if (!active) return;
				setData(value);
				if (cacheKey && (!shouldRememberRef.current || shouldRememberRef.current(value))) {
					rememberRead(device, cacheKey, value, persist);
				}
			})
			.catch(cause => {
				if (!active) return;
				setError(formatErrorRef.current ? formatErrorRef.current(cause) : errorDetail(cause));
			})
			.finally(() => {
				if (active) setLoading(false);
			});
		return () => {
			active = false;
		};
	}, [enabled, device, cacheKey, persist, keepOnSameKey, ...deps]);

	return { data, setData, loading, error, setError };
}

/** Loads data when a dialog/sheet opens and exposes a reload callback. */
export function useDialogData<T>(open: boolean, fetcher: () => Promise<T>) {
	const [data, setData] = useState<T | null>(null);
	const [error, setError] = useState<unknown>(null);
	const fetcherRef = useLatest(fetcher);
	const seqRef = useRef(0);

	const load = useCallback(async () => {
		const seq = ++seqRef.current;
		setError(null);
		try {
			const next = await fetcherRef.current();
			if (seq === seqRef.current) setData(next);
		} catch (cause) {
			if (seq === seqRef.current) setError(cause);
		}
	}, [fetcherRef]);

	useEffect(() => {
		if (open) void load();
	}, [open, load]);

	return { data, setData, error, setError, load };
}
