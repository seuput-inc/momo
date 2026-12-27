/** What this page may do, and how an owner action reports a failure. */
import { useState } from "react";
import type { HomeManage } from "../../../shared/home-repo";
import type { HomeWords } from "../../locales/home-repo";
import { homeError, useHomeRepoStore } from "../../stores/home-repo";
import { toast, toastError } from "../../stores/toast";
import { pageMayUse, webRuntime } from "../../web/runtime";

/** Saving is a host change and managing an account one, as the native service checks for a paired page. */
export const maySave = (): boolean => pageMayUse("host-admin");
export const mayManage = (): boolean => maySave() && pageMayUse("accounts-admin");
/** Which repository this computer uses is decided at the computer: the service refuses a paired page. */
export const mayConnect = (): boolean => mayManage() && webRuntime() === null;

/** The contract's sentence for a failure, or `fallback` when the cause is not one of its codes. */
export function errorText(words: HomeWords, error: unknown, fallback = words.failed): string {
	const code = homeError(error);
	return code ? words.errors[code] : fallback;
}

/** A known refusal is said in one sentence; anything else keeps its cause. */
export function reportFailure(words: HomeWords, title: string, error: unknown): void {
	const code = homeError(error);
	if (code) toast({ variant: "warning", title, message: words.errors[code] });
	else toastError({ title, error });
}

export function useHomeAction(words: HomeWords): {
	busy: string | null;
	run: (request: HomeManage, options?: { title?: string; done?: string }) => Promise<boolean>;
} {
	const [busy, setBusy] = useState<string | null>(null);
	return {
		busy,
		run: async (request, { title = words.failed, done } = {}) => {
			setBusy(request.op === "revert" ? request.oid : request.op);
			try {
				await useHomeRepoStore.getState().manage(request);
				if (done) toast({ variant: "success", message: done });
				return true;
			} catch (error) {
				reportFailure(words, title, error);
				return false;
			} finally {
				setBusy(null);
			}
		},
	};
}
