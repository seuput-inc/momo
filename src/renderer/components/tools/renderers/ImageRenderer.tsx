import { Image as ImageIcon } from "lucide-react";
import { extractImageDataUrls, resultDetails, resultText } from "../../../lib/format";
import { useT } from "../../../lib/i18n";
import { ZoomableImage } from "../../common";
import type { ToolRendererProps } from "../ToolCard";
import { ToolTextPreview } from "./ToolTextPreview";

function firstStringList(value: unknown): string {
	return Array.isArray(value) && typeof value[0] === "string" ? value[0] : "";
}

function text(value: unknown): string {
	return typeof value === "string" ? value : "";
}

/**
 * What made the picture: `generate_image`'s provider and the model that ran, then the first picture's size and
 * quality as the backend reported them (Codex picks quality itself and says which; nothing is asked for).
 */
function generatedBy(details: Record<string, unknown> | undefined, quality: (value: string) => string): string {
	const first = Array.isArray(details?.images)
		? (details.images[0] as Record<string, unknown> | undefined)
		: undefined;
	const reported = text(first?.quality);
	return [text(details?.provider), text(details?.model), text(first?.size), reported && quality(reported)]
		.filter(Boolean)
		.join(" · ");
}

/**
 * Image tools. `generate_image` returns its pictures as `{ data, mimeType }`
 * pairs under `details.images` plus the saved files in `details.imagePaths`,
 * while an inspection call carries a content image block — `extractImageDataUrls`
 * sees both, so every picture the call produced is previewed.
 */
export function ImageRenderer({ args, result, isError, isPartial, partialResult }: ToolRendererProps) {
	const t = useT();
	const effective = isPartial ? partialResult : result;
	const details = resultDetails(effective);
	const argsPath = typeof args.path === "string" ? args.path : "";
	const inline = argsPath.startsWith("data:image/") ? argsPath : null;
	const path = inline ? "" : argsPath || firstStringList(details?.imagePaths);
	const prompt = typeof args.subject === "string" ? args.subject : typeof args.prompt === "string" ? args.prompt : "";
	const images = inline ? [...extractImageDataUrls(effective), inline] : extractImageDataUrls(effective);
	const caption = resultText(effective);
	const info = images.length > 0 ? generatedBy(details, value => t("tools.image.quality", { quality: value })) : "";

	return (
		<div className="flex flex-col gap-1.5">
			<div className="flex items-center gap-1.5 font-mono text-omp-sm">
				<ImageIcon className="size-(--sc-icon-sm) shrink-0 text-[var(--sc-thinking-xhigh)]" />
				{path && <span className="min-w-0 flex-1 truncate text-[var(--sc-text)]">{path}</span>}
				{!path && prompt && <span className="min-w-0 flex-1 truncate text-[var(--sc-text-muted)]">{prompt}</span>}
				{images.length > 1 && (
					<span className="shrink-0 tabular-nums text-[var(--sc-text-subtle)]">
						{t("tools.image.count", { count: images.length })}
					</span>
				)}
			</div>
			{images.length > 0 ? (
				<div className="flex flex-wrap gap-1.5">
					{images.map(src => (
						<ZoomableImage
							alt={path || prompt || t("tools.image.alt")}
							className="max-h-72 rounded-(--sc-radius-md) border border-[var(--sc-line)] object-contain"
							key={src}
							src={src}
						/>
					))}
				</div>
			) : (
				caption && <ToolTextPreview text={caption} isError={isError} />
			)}
			{info && <div className="truncate font-mono text-omp-sm text-[var(--sc-text-subtle)]">{info}</div>}
			{isPartial && images.length === 0 && !caption && (
				<div className="text-omp-sm italic text-[var(--sc-accent)]">{t("tools.image.generating")}</div>
			)}
		</div>
	);
}
