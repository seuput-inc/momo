/**
 * The pieces the bot surfaces repeat: an action's busy state and failure toast, a list's "Show N more", a row's
 * leading icon, opening a worker's session, and the dialogs' form shell (Cancel and submit in the footer, the failure
 * line last) with its submit's busy state and a radio or checkbox row with its two lines.
 */
import type { LucideIcon } from "lucide-react";
import { type ComponentProps, type FormEvent, type KeyboardEvent, type ReactNode, useId, useState } from "react";
import type { BotWorker } from "../../../shared/bots";
import { useT } from "../../lib/i18n";
import { useTabsStore } from "../../stores/tabs";
import { toastError } from "../../stores/toast";
import { useUiStore } from "../../stores/ui";
import { Button, Modal } from "../common";

export { toastFailure } from "./bot-launch";

/** An action's busy state: `run` holds it while `work` runs and toasts a failure under `failTitle` (undefined back). */
export function useBusy() {
	const [busy, setBusy] = useState(false);
	const run = async <T,>(work: () => Promise<T>, failTitle?: string): Promise<T | undefined> => {
		setBusy(true);
		try {
			return await work();
		} catch (error) {
			if (failTitle) toastError({ title: failTitle, error });
			return undefined;
		} finally {
			setBusy(false);
		}
	};
	return [busy, run] as const;
}

/** The first `limit` rows until "Show N more" (`more`, drawn while some are left out) shows them all. */
export function useShowMore<T>(rows: readonly T[], limit: number, className = "self-start") {
	const t = useT();
	const [all, setAll] = useState(false);
	const shown = all ? rows : rows.slice(0, limit);
	const more = rows.length > shown.length && (
		<Button className={className} onClick={() => setAll(true)} size="sm" variant="ghost">
			{t("bots.showMore", { count: rows.length - shown.length })}
		</Button>
	);
	return { shown, more };
}

/** A row's leading icon at the row's size, muted. */
export function RowIcon({
	icon: Icon,
	className = "text-(--sc-text-muted)",
}: {
	icon: LucideIcon;
	className?: string;
}) {
	return <Icon aria-hidden className={`size-(--sc-icon-md) ${className}`} />;
}

/** Whether a worker's session can open here: its tab, or its saved file. */
export const workerOpens = (worker: BotWorker) =>
	Boolean(worker.tabId) || worker.session.includes("/") || worker.session.includes("\\");

/** Open a worker's session: its tab while one holds it, else its saved file. */
export function openWorker(worker: BotWorker): void {
	useUiStore.getState().closeDestination();
	const tabs = useTabsStore.getState();
	if (worker.tabId) void tabs.switchTab(worker.tabId).catch(() => {});
	else if (workerOpens(worker))
		void tabs.openTab({ cwd: worker.cwd, sessionPath: worker.session, kind: "agent" }).catch(() => {});
}

/** A failure's own words, for a dialog's error line. */
export const failureText = (failure: unknown) => (failure instanceof Error ? failure.message : String(failure));

/** A dialog form's submit: busy while it runs, its failure in words for the dialog's error line (`fail` words it). */
export function useFormAction() {
	const [busy, setBusy] = useState(false);
	const [error, setError] = useState<string | null>(null);
	const run = async (work: () => Promise<unknown>, fail: (failure: unknown) => string = failureText) => {
		if (busy) return;
		setBusy(true);
		setError(null);
		try {
			await work();
		} catch (failure) {
			setError(fail(failure));
		} finally {
			setBusy(false);
		}
	};
	return { busy, error, setError, run };
}

/** A dialog that is one form: Cancel and the submit button in its footer (`footerStart` before them), its error last. */
export function FormDialog({
	title,
	submitLabel,
	busy,
	error,
	disabled,
	disabledReason,
	submitProps,
	footerStart,
	formProps,
	size = "md",
	className = "flex flex-col gap-3",
	onKeyDown,
	onSubmit,
	onClose,
	children,
}: {
	title: string;
	submitLabel: string;
	busy?: boolean;
	error?: string | null;
	disabled?: boolean;
	disabledReason?: string;
	submitProps?: Record<`data-${string}`, string | boolean>;
	footerStart?: ReactNode;
	/** The form's `data-*` hook. */
	formProps: Record<`data-${string}`, string | boolean>;
	size?: "sm" | "md";
	className?: string;
	onKeyDown?: (event: KeyboardEvent<HTMLFormElement>) => void;
	onSubmit: () => void;
	onClose: () => void;
	children: ReactNode;
}) {
	const t = useT();
	const formId = useId();
	return (
		<Modal
			footer={
				<>
					{footerStart}
					<Button onClick={onClose} type="button" variant="ghost">
						{t("common.cancel")}
					</Button>
					<Button
						{...submitProps}
						disabled={disabled}
						disabledReason={disabledReason}
						form={formId}
						loading={busy}
						type="submit"
						variant="primary"
					>
						{submitLabel}
					</Button>
				</>
			}
			onClose={onClose}
			open
			size={size}
			title={title}
		>
			<form
				{...formProps}
				className={className}
				id={formId}
				onKeyDown={onKeyDown}
				onSubmit={(event: FormEvent) => {
					event.preventDefault();
					onSubmit();
				}}
			>
				{children}
				{error && (
					<p className="text-sc-sm text-(--sc-danger)" role="alert">
						{error}
					</p>
				)}
			</form>
		</Modal>
	);
}

/** A radio or checkbox with what it picks in one or two lines (`leading` between them, a face or a mark). */
export function ChoiceLabel({
	control,
	leading,
	title,
	detail,
	wrap = false,
	className,
	...props
}: {
	control: ReactNode;
	leading?: ReactNode;
	title: ReactNode;
	detail?: ReactNode;
	/** The second line wraps instead of being cut. */
	wrap?: boolean;
	className?: string;
} & Omit<ComponentProps<"label">, "title">) {
	return (
		<label data-check-label className={className ?? "flex items-center gap-2"} {...props}>
			{control}
			{leading}
			<span className="flex min-w-0 flex-col">
				<span className="text-sc-sm text-(--sc-text)">{title}</span>
				{detail !== undefined && (
					<span
						className={wrap ? "text-sc-xs text-(--sc-text-muted)" : "truncate text-sc-xs text-(--sc-text-muted)"}
					>
						{detail}
					</span>
				)}
			</span>
		</label>
	);
}
