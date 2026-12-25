/**
 * ProjectArtwork — the picture of the repository a row works in: the repository's own image (its favicon or social
 * thumbnail), else its owner's avatar, both as `src`; with no `src`, or one that fails to load, a letter mark (the
 * name's first letter on a wash of a hue picked from the name, the same on every computer and every launch). `icon`
 * draws a glyph on a neutral wash instead, for a row that works in no repository (a chat).
 * Decorative: the row names the repository in words (its tooltip, its accessible text). `size` is px, or any CSS length
 * (the sidebar's session row passes its density's `var(--sc-session-pic)`, spanning the row's two lines); up to 16 px
 * it is a mark inside a line of text, with the small corner and a larger letter for its box.
 */
import { type ReactNode, useState } from "react";
import { autoDeviceColor } from "../../lib/device-color";
import { cx } from "../../lib/format";

export interface ProjectArtworkProps {
	/** The repository's name (the letter mark's letter and hue). */
	name: string;
	/** A picture that loads inside every view, the phone's page included: a `data:` URI or a URL the app serves. */
	src?: string | null;
	/** A glyph on a neutral wash in place of picture and letter (a chat, which works in no repository). */
	icon?: ReactNode;
	/** The color the person chose for the project, worn by its letter mark; absent: picked from the name. */
	hue?: string;
	size?: number | string;
	className?: string;
}

/** The name's first letter (a whole grapheme, so "한" and an emoji stay whole), upper-cased; "?" for an empty name. */
export function artworkLetter(name: string): string {
	const trimmed = name.replace(/^[^\p{L}\p{N}]+/u, "");
	const first = trimmed ? [...new Intl.Segmenter().segment(trimmed)][0]?.segment : undefined;
	return first ? first.toLocaleUpperCase() : "?";
}

export function ProjectArtwork({ name, src, icon, hue, size = 32, className }: ProjectArtworkProps) {
	// Only the picture that failed falls back: a new `src` gets its own try.
	const [failed, setFailed] = useState<string | null>(null);
	const image = !icon && src && failed !== src ? src : null;
	const kind = icon ? "icon" : image ? "image" : "letter";
	const inline = typeof size === "number" && size <= 16;
	const letterScale = inline ? 0.64 : 0.47;
	return (
		<span
			aria-hidden
			className={cx(
				"omp-project-artwork inline-flex shrink-0 items-center justify-center overflow-hidden select-none",
				inline ? "rounded-(--sc-radius-xs)" : "rounded-(--sc-radius-md)",
				className,
			)}
			data-project-artwork={kind}
			data-mark-hue={kind === "letter" ? (hue ?? autoDeviceColor(name)) : undefined}
			style={{
				width: size,
				height: size,
				fontSize: typeof size === "number" ? Math.round(size * letterScale) : `calc(${size} * ${letterScale})`,
			}}
		>
			{image ? (
				<img
					alt=""
					className="size-full object-cover"
					decoding="async"
					draggable={false}
					height={typeof size === "number" ? size : undefined}
					loading="lazy"
					onError={() => setFailed(image)}
					src={image}
					width={typeof size === "number" ? size : undefined}
				/>
			) : (
				(icon ?? artworkLetter(name))
			)}
		</span>
	);
}
