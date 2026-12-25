/**
 * What a session row's menu does with a port its tab listens on (`session-menu.ts`), for this computer's rows and a
 * paired host's alike: the tab's own computer reads and ends its processes, and a host's server opens through the
 * stand-in here (`lib/session-port-actions.ts`, loaded on first use).
 */
import type { SessionPortProcess } from "../../../../shared/rpc-types";
import { toast, toastError } from "../../../stores/toast";

type Translate = (key: string, params?: Record<string, string | number>) => string;

const actions = () => import("../../../lib/session-port-actions");

/** `worktree` is the linked worktree the session runs in on this computer, whose servers open under its own name. */
export function portMenuActions(tabId: string, t: Translate, worktree?: string | null) {
	return {
		openPort: (port: number) =>
			void actions()
				.then(module => module.openSessionPort(tabId, port, worktree))
				.catch((error: unknown) => toastError({ title: t("sidebar.ports.openFailed"), error })),
		stopPort: (process: SessionPortProcess, port: number) =>
			void actions()
				.then(module => module.endSessionPort(tabId, process))
				.then(
					ended =>
						toast(
							ended
								? { variant: "success", message: t("sidebar.ports.stopped", { port }) }
								: { variant: "warning", message: t("sidebar.ports.stopFailed", { port }) },
						),
					(error: unknown) => toastError({ title: t("sidebar.ports.stopFailed", { port }), error }),
				),
	};
}
