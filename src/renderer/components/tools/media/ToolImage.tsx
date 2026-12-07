import { ImageOff } from "lucide-react";
import { useState } from "react";
import { basename } from "../../../lib/format";
import { useT } from "../../../lib/i18n";
import { ZoomableImage, type ZoomableImageProps } from "../../common";
import { FileChip } from "./FileChip";

/**
 * A tool result's picture (`src` from `extractResultImage(s)`), named by `label`
 * (default: the file's basename), never by a raw path. Falls back to a file chip
 * when `src` is null or the image fails to load, so a transcript never shows a
 * broken-image icon.
 */
export function ToolImage({
	src,
	path,
	label,
	...imgProps
}: Omit<ZoomableImageProps, "src" | "alt" | "onError"> & { src: string | null; path: string; label?: string }) {
	const t = useT();
	const [failed, setFailed] = useState<string | null>(null);
	const alt = label || basename(path) || t("tools.image.alt");
	if (src === null || failed === src) {
		return (
			<FileChip
				data-image-unavailable
				icon={<ImageOff aria-hidden className="omp-file-chip-icon" />}
				label={alt}
				note={t("tools.image.unavailable")}
				path={path}
			/>
		);
	}
	return <ZoomableImage {...imgProps} alt={alt} onError={() => setFailed(src)} path={path || undefined} src={src} />;
}
