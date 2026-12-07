/**
 * Shared UI shells for side-panel views: expand toggle, retry banners/notices,
 * inline confirm buttons, search-option toggles, and confirm-dialog state.
 */
import { CaseSensitive, Check, Maximize2, Minimize2, Regex, RotateCw, WholeWord, X } from "lucide-react";
import type { ReactNode } from "react";
import { useState } from "react";
import { cx } from "../../lib/format";
import { useT } from "../../lib/i18n";
import { Banner, Button, ConfirmDialog, ErrorDetail, IconButton, InlineNotice } from "../common";

export function PanelExpandButton({
	expanded,
	onToggle,
	className,
}: {
	expanded: boolean;
	onToggle: () => void;
	className?: string;
}) {
	const t = useT();
	return (
		<IconButton
			className={className}
			icon={expanded ? <Minimize2 /> : <Maximize2 />}
			label={t(expanded ? "fileViewer.collapse" : "fileViewer.expand")}
			onClick={onToggle}
			pressed={expanded}
			size="sm"
		/>
	);
}

export function PanelErrorBanner({
	title,
	error,
	onRetry,
	retrying,
	className = "mx-3 mt-3",
}: {
	title: string;
	error: unknown;
	onRetry: () => void;
	retrying?: boolean;
	className?: string;
}) {
	const t = useT();
	return (
		<Banner
			actions={
				<Button icon={<RotateCw />} loading={retrying} onClick={onRetry} size="sm" variant="secondary">
					{t("common.retry")}
				</Button>
			}
			className={className}
			live
			title={title}
			variant="danger"
		>
			<ErrorDetail error={error} />
		</Banner>
	);
}

export function PanelRetryNotice({
	title,
	detail,
	onRetry,
	retryLabel,
	retryDisabled,
	retryDisabledReason,
	copyLabel,
	className,
}: {
	title: string;
	detail?: unknown;
	onRetry?: () => void;
	retryLabel?: string;
	retryDisabled?: boolean;
	retryDisabledReason?: string;
	copyLabel?: string;
	className?: string;
}) {
	const t = useT();
	return (
		<InlineNotice
			action={
				onRetry ? (
					<Button
						disabled={retryDisabled}
						disabledReason={retryDisabledReason}
						icon={<RotateCw />}
						onClick={onRetry}
						size="sm"
						variant="secondary"
					>
						{retryLabel ?? t("common.retry")}
					</Button>
				) : undefined
			}
			className={className}
			copyLabel={copyLabel}
			detail={detail}
			live
			title={title}
			tone="danger"
		/>
	);
}

export function InlineConfirm({
	confirmLabel,
	cancelLabel,
	confirmVariant = "primary",
	loading,
	disabled,
	onConfirm,
	onCancel,
	className,
}: {
	confirmLabel: string;
	cancelLabel?: string;
	confirmVariant?: "primary" | "danger";
	loading?: boolean;
	disabled?: boolean;
	onConfirm: () => void;
	onCancel: () => void;
	className?: string;
}) {
	const t = useT();
	return (
		<div className={cx("flex items-center gap-0.5", className)}>
			<IconButton
				disabled={disabled}
				icon={<Check />}
				label={confirmLabel}
				loading={loading}
				onClick={onConfirm}
				size="sm"
				variant={confirmVariant}
			/>
			<IconButton
				disabled={loading || disabled}
				icon={<X />}
				label={cancelLabel ?? t("common.cancel")}
				onClick={onCancel}
				size="sm"
			/>
		</div>
	);
}

export interface SearchOptionItem {
	kind: "case" | "word" | "regex";
	label: string;
	pressed: boolean;
	onToggle: () => void;
}

const SEARCH_OPTION_ICON: Record<SearchOptionItem["kind"], ReactNode> = {
	case: <CaseSensitive />,
	word: <WholeWord />,
	regex: <Regex />,
};

export function SearchOptionToggles({ items }: { items: SearchOptionItem[] }) {
	return (
		<>
			{items.map(item => (
				<IconButton
					icon={SEARCH_OPTION_ICON[item.kind]}
					key={item.kind}
					label={item.label}
					onClick={item.onToggle}
					pressed={item.pressed}
					size="sm"
				/>
			))}
		</>
	);
}

export interface ConfirmRequestSpec {
	title: string;
	body?: ReactNode;
	consequence?: ReactNode;
	confirmLabel?: string;
	cancelLabel?: string;
	busy?: boolean;
	onConfirm: () => void;
}

/** Manages an optional confirmation request and renders its `<ConfirmDialog>`. */
export function useConfirmDialog() {
	const [request, setRequest] = useState<ConfirmRequestSpec | null>(null);
	const dialog = (
		<ConfirmDialog
			busy={request?.busy}
			cancelLabel={request?.cancelLabel}
			confirmLabel={request?.confirmLabel}
			consequence={request?.consequence}
			onCancel={() => setRequest(null)}
			onConfirm={() => {
				const target = request;
				setRequest(null);
				target?.onConfirm();
			}}
			open={request !== null}
			title={request?.title ?? ""}
		>
			{request?.body}
		</ConfirmDialog>
	);
	return { confirm: setRequest, dialog };
}
