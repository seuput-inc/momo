import { type ReactNode, useContext } from "react";
import { ipcErrorCode } from "../../../../shared/ipc-error-codes";
import { cx } from "../../../lib/format";
import { useT } from "../../../lib/i18n";
import { useLinkMenu } from "../../../lib/link-menu";
import { useRuntimeTabId, useWorkspaceAccess } from "../../../stores/session-runtime-context";
import { toastError } from "../../../stores/toast";
import { useUiStore } from "../../../stores/ui";
import { LinkButton, Tooltip } from "../../common";
import { FileLinkContext } from "./file-actions";

/**
 * A file path rendered as an editor-open link. Reads as plain monospace text
 * inside tool-card headers; hover reveals the affordance, and the whole path is
 * its tooltip (hover, keyboard focus, a long press). Opening goes through
 * the main process (`system:open-path`) for the tab the link belongs to:
 * relative paths resolve against that tab's workspace, failures fall back to
 * revealing the file, only hard failures toast. A remote tab's file lives on
 * its host, which no native app here can open (`remote_path_native`): it
 * opens in the in-app file preview instead, whose reads are forwarded to the
 * host. Events stop at the link so a surrounding disclosure row does not
 * toggle when the user meant to open the file. Right-click opens the link
 * menu (viewer, default app, Finder/Explorer, copy path).
 */
export function PathLink({
	path,
	children,
	className,
	preview,
}: {
	path: string;
	preview?: boolean;
	children?: ReactNode;
	className?: string;
}) {
	const t = useT();
	const tabId = useRuntimeTabId();
	const linkMenu = useLinkMenu(tabId);
	const openLink = useContext(FileLinkContext);
	if (!useWorkspaceAccess() || !path) return <span className={className}>{children ?? path}</span>;

	const onFailure = (code: string | undefined, error: unknown) => {
		if (code === "remote_path_native") useUiStore.getState().openFilePreview(path);
		else toastError({ title: t("tools.path.openFailed"), error });
	};

	const open = async () => {
		try {
			const result = await (tabId ? window.omp.system.openPath(path, tabId) : window.omp.system.openPath(path));
			if (!result?.ok) onFailure(result?.code, result?.error ? result : path);
		} catch (cause) {
			onFailure(ipcErrorCode(cause), cause);
		}
	};

	return (
		<>
			<Tooltip content={path} describe={children !== undefined}>
				<LinkButton
					className={cx("inline-block max-w-full min-w-0 align-bottom", className)}
					onClick={event => {
						event.stopPropagation();
						if (preview && openLink) openLink(path, false);
						else void open();
					}}
					onContextMenu={event => {
						event.stopPropagation();
						linkMenu.onContextMenu(event, { kind: "path", path, dir: false });
					}}
					tone="inherit"
				>
					{children ?? path}
				</LinkButton>
			</Tooltip>
			{linkMenu.menu}
		</>
	);
}
