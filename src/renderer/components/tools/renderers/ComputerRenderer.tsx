import { Monitor } from "lucide-react";
import { extractImageDataUrls, resultText } from "../../../lib/format";
import { useT } from "../../../lib/i18n";
import { needsMacPermission } from "../../../lib/mac-permission-error";
import { LazyMacPermissionFix } from "../../chat/LazyMacPermissionFix";
import { CaptureResult } from "../media/CaptureResult";
import type { ToolRendererProps } from "../ToolCard";
import { asString, effectiveResultFallback } from "./tool-frame";

/** Computer use: action description + screenshot. */
export function ComputerRenderer(props: ToolRendererProps) {
	const { args, isError, isPartial, livePreview } = props;
	const t = useT();
	const coordinate = Array.isArray(args.coordinate) ? (args.coordinate as number[]).join(", ") : "";
	const text = asString(args.text) ?? "";
	const effective = effectiveResultFallback(props);
	const output = resultText(effective);

	return (
		<>
			<CaptureResult
				livePreview={livePreview}
				icon={<Monitor className="size-(--sc-icon-sm) shrink-0 text-(--sc-status-path)" />}
				action={asString(args.action) ?? ""}
				screenshot={extractImageDataUrls(effective).at(-1)}
				screenshotAlt={t("tools.computer.captureAlt")}
				imageClass="max-h-64"
				text={output}
				isError={isError}
				pendingLabel={isPartial ? t("tools.computer.acting") : null}
			>
				{coordinate && <span className="text-[var(--sc-text-subtle)]">({coordinate})</span>}
				{text && <span className="min-w-0 flex-1 truncate text-[var(--sc-text-muted)]">“{text}”</span>}
			</CaptureResult>
			{isError && !livePreview && needsMacPermission(output) && <LazyMacPermissionFix />}
		</>
	);
}
