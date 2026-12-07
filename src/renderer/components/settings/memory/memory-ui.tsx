/** Small pieces the Memory tabs share: the write wrapper (toast + bump), the list frame, a read-error line. */
import type { ReactNode } from "react";
import { useCallback, useState } from "react";
import {
	AI_MEMORY_TIMEOUT_MESSAGE,
	type AiMemoryProject,
	type AiMemoryProjectRef,
	type AiMemoryState,
} from "../../../../shared/ai-memory";
import { useT } from "../../../lib/i18n";
import { useMemoryPageStore } from "../../../stores/memory-page";
import { toast, toastError } from "../../../stores/toast";
import { MasterDetail, SkeletonRows } from "../../common";
import { RetryNotice, type Translate } from "../shared";

/**
 * Runs one write through `window.omp.aiMemory`: `busy` names the running action (buttons show it), a success toasts
 * `done` and bumps the page's version so every list reads again, a failure toasts the cause.
 */
export function useMemoryAction() {
	const t = useT();
	const [busy, setBusy] = useState<string | null>(null);
	const run = useCallback(
		async <T,>(name: string, work: () => Promise<T>, done?: string): Promise<T | undefined> => {
			setBusy(name);
			try {
				const result = await work();
				useMemoryPageStore.getState().bump();
				if (done) toast({ variant: "success", message: done });
				return result;
			} catch (error) {
				toastError({ title: t("memory.actionFailed"), error });
				return undefined;
			} finally {
				setBusy(null);
			}
		},
		[t],
	);
	return { busy, run };
}

/** The bounded frame a list/detail pair sits in on the Settings page (the phone shows one pane at a time). */
export function MemoryFrame({ children }: { children: ReactNode }) {
	return (
		<div className="flex h-[min(34rem,70vh)] min-h-64 flex-col overflow-hidden rounded-(--sc-radius-md) border border-(--sc-line)">
			{children}
		</div>
	);
}

export function ReadError({ error, onRetry }: { error: string | null; onRetry?: () => void }) {
	const t = useT();
	if (!error) return null;
	return (
		<RetryNotice
			detail={error}
			onRetry={onRetry}
			retryIcon={false}
			title={t("memory.readFailed")}
			tone="danger"
			variant="secondary"
		/>
	);
}

/** One muted line (empty list, nothing found). */
export function MutedLine({
	children,
	...rest
}: { children: ReactNode } & Record<`data-${string}`, string | undefined>) {
	return (
		<p className="px-1 py-2 text-sc-sm text-(--sc-text-muted)" {...rest}>
			{children}
		</p>
	);
}

/** Shared read error + skeleton + empty line for `useMemoryRead` consumers. */
export function MemoryReadState({
	read,
	empty,
	emptyText,
	widths = [70, 55],
}: {
	read: { data: unknown; error: string | null; refresh: () => void };
	empty?: boolean;
	emptyText?: string;
	widths?: readonly number[];
}) {
	const t = useT();
	return (
		<>
			<ReadError error={read.error} onRetry={read.refresh} />
			{read.data === undefined && !read.error && <SkeletonRows label={t("common.loading")} widths={[...widths]} />}
			{empty && emptyText && <MutedLine data-memory-empty>{emptyText}</MutedLine>}
		</>
	);
}

/** Shared bounded master-detail shell used by Pages, Sessions and Handoffs. */
export function MemoryMasterDetail({
	backLabel,
	detail,
	label,
	list,
	onBack,
	open,
	pickText,
}: {
	backLabel: string;
	detail: ReactNode | null;
	label: string;
	list: ReactNode;
	onBack: () => void;
	open: boolean;
	pickText: string;
}) {
	return (
		<MemoryFrame>
			<MasterDetail
				backLabel={backLabel}
				detail={detail ?? <MutedLine data-memory-pick>{pickText}</MutedLine>}
				label={label}
				list={list}
				onBack={onBack}
				open={open}
			/>
		</MemoryFrame>
	);
}

export function projectLabel(project: AiMemoryProjectRef): string {
	return project.workspace === "default" || project.workspace === project.project
		? project.project
		: `${project.workspace} / ${project.project}`;
}

export function isNothingRemembered(
	listed: boolean,
	projects: readonly AiMemoryProject[],
	stats: AiMemoryState["stats"],
): boolean {
	return (
		listed &&
		projects.length === 0 &&
		stats !== null &&
		stats.pages === 0 &&
		stats.sessions === 0 &&
		stats.observations === 0
	);
}

export function projectsErrorKey(error: string): string {
	return error.includes(AI_MEMORY_TIMEOUT_MESSAGE) ? "memory.overview.scope.timeout" : "memory.overview.scope.failed";
}

export function knownLabel(t: Translate, prefix: string, known: ReadonlySet<string>, value: string): string {
	return known.has(value) ? t(`${prefix}.${value}`) : value;
}

/** Momo wires only omp, so naming it on every row or header says nothing; another agent is still named. */
export const HOME_AGENT = "omp";

/** The tier a page of each kind usually has (ai-memory files a page without one as semantic). */
const USUAL_TIER: Record<string, string> = { procedure: "procedural", session: "episodic" };

/** A page's tier when it is not its kind's usual one (an episodic decision), else null: the kind already says it. */
export function unusualTier(page: { kind?: string; tier?: string | null }): string | null {
	if (!page.tier) return null;
	return page.tier === (USUAL_TIER[page.kind ?? ""] ?? "semantic") ? null : page.tier;
}
