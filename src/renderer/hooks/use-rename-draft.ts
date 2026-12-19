import { useRef, useState } from "react";
import { toast, toastError } from "../stores/toast";

/** Keep the editor mounted until its host accepts the name. Each opening has its own
 * target object, even when a second edit starts on the same row before a reply. */
export function useRenameDraft<T extends object>(failure: string) {
	const [draft, setDraft] = useState<{
		target: T;
		initialName: string;
		name: string;
		failedName?: string;
		saving?: boolean;
	} | null>(null);
	const active = useRef<T | null>(null);
	const saving = useRef<T | null>(null);
	const start = (target: T, initialName: string) => {
		active.current = target;
		setDraft({ target, initialName, name: initialName });
	};
	const change = (name: string) => {
		if (draft && active.current === draft.target && saving.current !== draft.target) setDraft({ ...draft, name });
	};
	const close = (onClose?: () => void) => {
		if (!draft || active.current !== draft.target) return;
		active.current = null;
		setDraft(null);
		onClose?.();
	};
	const commit = async (
		value: string,
		via: "enter" | "blur",
		save: ((name: string) => Promise<void>) | undefined,
		onClose?: () => void,
	) => {
		if (!draft || active.current !== draft.target || saving.current === draft.target) return;
		const name = value.trim();
		if (!name || name === draft.initialName.trim()) return close(onClose);
		if (!save) {
			if (via === "enter" || draft.failedName !== name) {
				setDraft({ ...draft, name: value, failedName: name });
				toast({ variant: "error", message: failure });
			}
			return;
		}
		saving.current = draft.target;
		setDraft({ ...draft, name: value, saving: true });
		try {
			await save(name);
			close(onClose);
		} catch (error) {
			if (active.current === draft.target) setDraft({ ...draft, name: value, failedName: name });
			toastError({ title: failure, error });
		} finally {
			if (saving.current === draft.target) saving.current = null;
		}
	};
	return { draft, start, change, close, commit };
}
