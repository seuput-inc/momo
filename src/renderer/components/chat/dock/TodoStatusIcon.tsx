import { AlertCircle, CheckCircle2, Circle, XCircle } from "lucide-react";
import type { TodoTask } from "../../../../shared/rpc-types";
import { StatusDot } from "../../common";

/** Each task state's word: read beside its mark, which is decorative. */
export const TODO_STATUS_LABEL_KEY: Record<TodoTask["status"], string> = {
	pending: "todoPanel.status.pending",
	in_progress: "todoPanel.status.inProgress",
	completed: "todoPanel.status.completed",
	blocked: "todoPanel.status.blocked",
	abandoned: "todoPanel.status.abandoned",
};

/** A task's state as a shape as well as a colour: a dashed ring, the live dot, a check, a warning, a cross. */
export function TodoStatusIcon({ status }: { status: TodoTask["status"] }) {
	if (status === "in_progress") return <StatusDot decorative pulse={false} size="md" tone="working" />;
	if (status === "completed")
		return <CheckCircle2 aria-hidden="true" className="size-(--sc-icon-md) text-(--sc-text-muted)" />;
	if (status === "blocked")
		return <AlertCircle aria-hidden="true" className="size-(--sc-icon-md) text-(--sc-warning)" />;
	if (status === "abandoned") return <XCircle aria-hidden="true" className="size-(--sc-icon-md) text-(--sc-danger)" />;
	return (
		<Circle aria-hidden="true" className="size-(--sc-icon-md) text-(--sc-text-subtle)" strokeDasharray="2.5 2.5" />
	);
}
