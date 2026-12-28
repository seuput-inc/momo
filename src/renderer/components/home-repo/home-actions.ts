/** What this page may do, and how an owner action reports a failure. */
import { useState } from "react";
import type { HomeBlocked, HomeCurator, HomeManage, HomeManageSuccess } from "../../../shared/home-repo";
import { uiLocale } from "../../lib/format";
import { fill, type HomeWords } from "../../locales/home-repo";
import { homeBlocked, homeError, useHomeRepoStore } from "../../stores/home-repo";
import { toast, toastError } from "../../stores/toast";
import { useUiStore } from "../../stores/ui";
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

export function blockedTitle(words: HomeWords, blocked: HomeBlocked): string {
	return fill(blocked.truncated ? words.blockedMinimum : words.blockedFiles, {
		n: blocked.total.toLocaleString(uiLocale()),
	});
}

export function curatorLabel(words: HomeWords, curator?: HomeCurator): string {
	return curator?.mode === "ai" ? fill(words.curatorAi, { model: curator.model }) : words.curatorRules;
}

export function showHomeView(...next: Parameters<ReturnType<typeof useHomeRepoStore.getState>["show"]>) {
	const { saveAll, show } = useHomeRepoStore.getState();
	saveAll();
	show(...next);
}

/** The inbox already shows the full list. Elsewhere, offer a shortcut to this binding only. */
function reportBlocked(words: HomeWords, blocked: HomeBlocked) {
	const state = useHomeRepoStore.getState();
	const binding = state.snapshot?.binding;
	if (!binding || state.blocked !== blocked || state.view === "inbox") return;
	toast({
		variant: "warning",
		message: blockedTitle(words, blocked),
		action: {
			key: binding,
			label: words.inbox,
			run: () => {
				const current = useHomeRepoStore.getState();
				if (current.snapshot?.binding !== binding || !current.blocked) return;
				showHomeView("inbox");
				const ui = useUiStore.getState();
				if (ui.destination !== "home") ui.openDestination("home");
			},
		},
	});
}

/** A known refusal is said in one sentence; anything else keeps its cause. */
export function reportFailure(words: HomeWords, title: string, error: unknown): void {
	const blocked = homeBlocked(error);
	if (blocked) return reportBlocked(words, blocked);
	const code = homeError(error);
	if (code) toast({ variant: "warning", title, message: words.errors[code] });
	else toastError({ title, error });
}

export function useHomeAction(words: HomeWords): {
	busy: string | null;
	run: (
		request: HomeManage,
		options?: { title?: string; done?: string | ((result: HomeManageSuccess) => string) },
	) => Promise<boolean>;
} {
	const [busy, setBusy] = useState<string | null>(null);
	return {
		busy,
		run: async (request, { title = words.failed, done } = {}) => {
			setBusy(request.op === "revert" ? request.oid : request.op);
			try {
				const result = await useHomeRepoStore.getState().manage(request);
				if (!result) return false;
				if (done) toast({ variant: "success", message: typeof done === "string" ? done : done(result) });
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
