import { AppWindow, Globe } from "lucide-react";
import { extractImageDataUrls, resultDetails, resultText } from "../../../lib/format";
import { useT } from "../../../lib/i18n";
import { isExternalWebUrl, openExternal } from "../../../lib/open-external";
import { useWorkspaceAccess } from "../../../stores/session-runtime-context";
import { useUiStore } from "../../../stores/ui";
import { IconButton } from "../../common";
import { CaptureResult } from "../media/CaptureResult";
import type { ToolRendererProps } from "../ToolCard";
import { asString, effectiveResultFallback, firstNonEmpty } from "./tool-frame";

/** Browser automation: action description + screenshot thumbnail when present. */
export function BrowserRenderer(props: ToolRendererProps) {
	const { args, isError, isPartial, livePreview } = props;
	const t = useT();
	const workspace = useWorkspaceAccess();
	const effective = effectiveResultFallback(props);
	const details = resultDetails(effective);
	const action = firstNonEmpty(args, "action", "code") ?? "";
	const url = asString(details?.url) ?? asString(args.url) ?? "";

	return (
		<CaptureResult
			livePreview={livePreview}
			icon={<Globe className="size-(--sc-icon-sm) shrink-0 text-[var(--sc-md-link)]" />}
			action={livePreview && url ? "" : action}
			screenshot={extractImageDataUrls(effective).at(-1)}
			screenshotAlt={t("tools.browser.screenshotAlt")}
			imageClass="max-h-56"
			text={resultText(effective)}
			isError={isError}
			pendingLabel={isPartial ? t("tools.browser.navigating") : null}
		>
			{url && <span className="min-w-0 flex-1 truncate text-[var(--sc-md-link)]">{url}</span>}
			{/* The page the agent left, reopened in the Preview panel (http(s) only, like the panel). */}
			{(workspace ? /^https?:\/\//i.test(url) : isExternalWebUrl(url)) && !isPartial && (
				<IconButton
					className="shrink-0"
					data-browser-open-preview={workspace || undefined}
					icon={workspace ? <AppWindow /> : <Globe />}
					label={t(workspace ? "tools.browser.openPreview" : "markdown.link.openBrowser")}
					onClick={() => (workspace ? useUiStore.getState().openPreview(url) : openExternal(url))}
					size="sm"
				/>
			)}
		</CaptureResult>
	);
}
