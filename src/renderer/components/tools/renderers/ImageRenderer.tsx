import { Image as ImageIcon } from "lucide-react";
import { extractImageDataUrls, resultDetails, resultText } from "../../../lib/format";
import { useT } from "../../../lib/i18n";
import { ZoomableImage } from "../../common";
import type { ToolRendererProps } from "../ToolCard";
import { ToolTextPreview } from "./ToolTextPreview";
import { asArray, asRecord, asString, effectiveResult, firstNonEmpty, ToolHeader } from "./tool-frame";

/**
 * What made the picture: `generate_image`'s provider and the model that ran, then the first picture's size and
 * quality as the backend reported them.
 */
function generatedBy(details: Record<string, unknown> | undefined, quality: (value: string) => string): string {
	const first = asRecord(asArray(details?.images)[0]);
	const reported = asString(first?.quality);
	return [asString(details?.provider), asString(details?.model), asString(first?.size), reported && quality(reported)]
		.filter(Boolean)
		.join(" · ");
}

/**
 * Image tools: preview every picture `generate_image` or an inspection call produced.
 */
export function ImageRenderer(props: ToolRendererProps) {
	const { args, isError, isPartial } = props;
	const t = useT();
	const effective = effectiveResult(props);
	const details = resultDetails(effective);
	const argsPath = asString(args.path) ?? "";
	const inline = argsPath.startsWith("data:image/") ? argsPath : null;
	const path = inline ? "" : argsPath || asString(asArray(details?.imagePaths)[0]) || "";
	const prompt = firstNonEmpty(args, "subject", "prompt") ?? "";
	const images = inline ? [...extractImageDataUrls(effective), inline] : extractImageDataUrls(effective);
	const caption = resultText(effective);
	const info = images.length > 0 ? generatedBy(details, value => t("tools.image.quality", { quality: value })) : "";

	return (
		<div className="flex flex-col gap-1.5">
			<ToolHeader>
				<ImageIcon className="size-(--sc-icon-sm) shrink-0 text-(--sc-thinking-xhigh)" />
				{path && <span className="min-w-0 flex-1 truncate text-(--sc-text)">{path}</span>}
				{!path && prompt && <span className="min-w-0 flex-1 truncate text-(--sc-text-muted)">{prompt}</span>}
				{images.length > 1 && (
					<span className="shrink-0 tabular-nums text-(--sc-text-subtle)">
						{t("tools.image.count", { count: images.length })}
					</span>
				)}
			</ToolHeader>
			{images.length > 0 ? (
				<div className="flex flex-wrap gap-1.5">
					{images.map(src => (
						<ZoomableImage
							alt={path || prompt || t("tools.image.alt")}
							className="max-h-72 rounded-(--sc-radius-md) border border-(--sc-line) object-contain"
							key={src}
							src={src}
						/>
					))}
				</div>
			) : (
				caption && <ToolTextPreview text={caption} isError={isError} />
			)}
			{info && <div className="truncate font-mono text-omp-sm text-(--sc-text-subtle)">{info}</div>}
			{isPartial && images.length === 0 && !caption && (
				<div className="text-omp-sm italic text-(--sc-accent)">{t("tools.image.generating")}</div>
			)}
		</div>
	);
}
