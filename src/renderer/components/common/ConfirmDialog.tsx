/**
 * Destructive-action confirmation: the only place a user says "yes, really"
 * before something irreversible (hard file delete, discarded worktree). The
 * safe action is autofocused, so Enter never confirms by accident. Cancel is the
 * quiet `ghost` every dialog footer uses; the danger button is the one filled action.
 */

import { Trash2 } from "lucide-react";
import type { MouseEventHandler, ReactNode } from "react";
import { useT } from "../../lib/i18n";
import { Button } from "./Button";
import { Modal } from "./Modal";

export interface ConfirmDialogProps {
	open: boolean;
	title: string;
	consequence: ReactNode;
	children?: ReactNode;
	confirmLabel?: string;
	cancelLabel?: string;
	busy?: boolean;
	onConfirm: MouseEventHandler<HTMLButtonElement> | undefined;
	onCancel: (() => void) | null;
}

export function ConfirmDialog({
	open,
	title,
	consequence,
	children,
	confirmLabel,
	cancelLabel,
	busy = false,
	onConfirm,
	onCancel,
}: ConfirmDialogProps) {
	const t = useT();
	return (
		<Modal
			footer={
				<>
					<Button
						data-dialog-autofocus={onCancel ? "always" : undefined}
						disabled={!onCancel}
						onClick={onCancel ?? undefined}
						variant="ghost"
					>
						{cancelLabel ?? t("common.cancel")}
					</Button>
					<Button
						icon={confirmLabel ? undefined : <Trash2 aria-hidden />}
						disabled={busy || !onConfirm}
						loading={busy}
						onClick={onConfirm}
						variant="danger"
					>
						{confirmLabel ?? t("common.delete")}
					</Button>
				</>
			}
			onClose={onCancel}
			open={open}
			panelClassName="shadow-(--sc-shadow-md)!"
			size="sm"
			title={title}
		>
			<div className="space-y-2 text-sc-sm break-words whitespace-pre-wrap text-(--sc-text-secondary)">
				{children}
				{consequence && <div>{consequence}</div>}
			</div>
		</Modal>
	);
}
