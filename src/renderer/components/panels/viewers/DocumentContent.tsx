import { type ReactNode, useEffect, useState } from "react";
import { ZoomableImage } from "../../common";
import type { PackageImage } from "./ooxml";

/** Only a package's own image bytes ever become a URL. Release it on replacement and unmount. */
export function DocumentImage({
	image,
	alt,
	slide,
	cover,
}: {
	image: PackageImage;
	alt: string;
	slide?: boolean;
	cover?: boolean;
}) {
	const [src, setSrc] = useState<string>();
	useEffect(() => {
		const url = URL.createObjectURL(new Blob([image.data as Uint8Array<ArrayBuffer>], { type: image.mime }));
		setSrc(url);
		return () => URL.revokeObjectURL(url);
	}, [image]);
	return src ? (
		<ZoomableImage
			alt={alt}
			className={
				slide || cover
					? "mx-auto max-h-[calc(56.25cqw-3rem)] max-w-full object-contain"
					: "mx-auto max-h-[75dvh] max-w-full object-contain"
			}
			data-slide-cover={cover}
			data-slide-image={slide}
			decoding="async"
			loading="lazy"
			src={src}
			thumbClassName={cover ? "w-full [&_img]:w-full" : "max-w-full"}
		/>
	) : null;
}

/** Inline document tables wrap cell content and scroll locally when wider than the page. */
export function DocumentTable<T>({
	rows,
	cell,
	header,
}: {
	rows: T[][];
	cell: (value: T) => ReactNode;
	header?: boolean;
}) {
	return (
		<div className="max-w-full overflow-x-auto">
			<table className="w-full border-collapse text-left text-sc-sm text-(--sc-text)">
				<tbody>
					{rows.map((row, i) => {
						const Cell = header && i === 0 ? "th" : "td";
						return (
							<tr key={i} className="even:bg-(--sc-hover)">
								{row.map((value, j) => (
									<Cell
										className="min-w-14 border border-(--sc-line-strong) px-2 py-1 align-top whitespace-pre-wrap wrap-anywhere"
										key={j}
										scope={Cell === "th" ? "col" : undefined}
									>
										{cell(value)}
									</Cell>
								))}
							</tr>
						);
					})}
				</tbody>
			</table>
		</div>
	);
}
