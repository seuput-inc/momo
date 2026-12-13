/** A2UI's content components on the kit: Text (sanitized Markdown), Image (the reply pictures' rule), Icon (lucide). */

import {
	ArrowLeft,
	ArrowRight,
	Bell,
	BellOff,
	Calendar,
	CalendarDays,
	Camera,
	Check,
	CircleAlert,
	CircleHelp,
	CircleUserRound,
	CreditCard,
	Download,
	Ellipsis,
	EllipsisVertical,
	Eye,
	EyeOff,
	FastForward,
	Folder,
	Heart,
	HeartOff,
	House,
	Image as ImageIcon,
	Info,
	Lock,
	LockOpen,
	type LucideIcon,
	Mail,
	MapPin,
	Menu,
	Paperclip,
	Pause,
	Pencil,
	Phone,
	Play,
	Plus,
	Printer,
	RefreshCw,
	Rewind,
	Search,
	Send,
	Settings,
	Share2,
	ShoppingCart,
	SkipBack,
	SkipForward,
	Smartphone,
	Square,
	Star,
	StarHalf,
	StarOff,
	Trash2,
	TriangleAlert,
	Upload,
	User,
	Volume,
	Volume1,
	Volume2,
	VolumeX,
	X,
} from "lucide-react";
import { cx } from "../../format";
import { MarkdownImage, MarkdownRenderer } from "../../markdown";
import { read, readText, type ViewProps } from "./props";

/** The catalog's named icons (a2ui-catalog.json `Icon.name`). */
const ICONS: Record<string, LucideIcon> = {
	accountCircle: CircleUserRound,
	add: Plus,
	arrowBack: ArrowLeft,
	arrowForward: ArrowRight,
	attachFile: Paperclip,
	calendarToday: CalendarDays,
	call: Phone,
	camera: Camera,
	check: Check,
	close: X,
	delete: Trash2,
	download: Download,
	edit: Pencil,
	event: Calendar,
	error: CircleAlert,
	fastForward: FastForward,
	favorite: Heart,
	favoriteOff: HeartOff,
	folder: Folder,
	help: CircleHelp,
	home: House,
	info: Info,
	locationOn: MapPin,
	lock: Lock,
	lockOpen: LockOpen,
	mail: Mail,
	menu: Menu,
	moreVert: EllipsisVertical,
	moreHoriz: Ellipsis,
	notificationsOff: BellOff,
	notifications: Bell,
	pause: Pause,
	payment: CreditCard,
	person: User,
	phone: Smartphone,
	photo: ImageIcon,
	play: Play,
	print: Printer,
	refresh: RefreshCw,
	rewind: Rewind,
	search: Search,
	send: Send,
	settings: Settings,
	share: Share2,
	shoppingCart: ShoppingCart,
	skipNext: SkipForward,
	skipPrevious: SkipBack,
	star: Star,
	starHalf: StarHalf,
	starOff: StarOff,
	stop: Square,
	upload: Upload,
	visibility: Eye,
	visibilityOff: EyeOff,
	volumeDown: Volume1,
	volumeMute: Volume,
	volumeOff: VolumeX,
	volumeUp: Volume2,
	warning: TriangleAlert,
};

/** In a button or a dialog trigger a Text is the label's words, not a Markdown block. */
export function TextView({ props, inline }: ViewProps & { inline?: boolean }) {
	const text = readText(props.text);
	if (inline) return <>{text}</>;
	return (
		<div
			className={cx(
				"min-w-0 [&>.markdown-body>:first-child]:mt-0! [&>.markdown-body>:last-child]:mb-0!",
				props.variant === "caption" &&
					"text-sc-sm text-(--sc-text-muted) [&>.markdown-body]:[font:inherit]! [&>.markdown-body]:text-inherit!",
			)}
		>
			<MarkdownRenderer content={text} />
		</div>
	);
}

const IMAGE_FITS = {
	contain: "object-contain",
	cover: "object-cover",
	fill: "object-fill",
	none: "object-none",
	scaleDown: "object-scale-down",
};

const IMAGE_VARIANTS = {
	icon: ["w-(--sc-icon-lg)", "aspect-square"],
	avatar: ["w-12", "aspect-square rounded-full"],
	smallFeature: ["w-32", "aspect-4/3 rounded-(--sc-radius-md)"],
	mediumFeature: ["w-full", "max-h-52 aspect-4/3 rounded-(--sc-radius-md)"],
	largeFeature: ["w-full", "max-h-80 aspect-video rounded-(--sc-radius-md)"],
	header: ["w-full", "max-h-48 aspect-3/1 rounded-(--sc-radius-md)"],
};

export function ImageView({ props }: ViewProps) {
	const url = read(props.url);
	const [width, shape] =
		typeof props.variant === "string" && Object.hasOwn(IMAGE_VARIANTS, props.variant)
			? IMAGE_VARIANTS[props.variant as keyof typeof IMAGE_VARIANTS]
			: IMAGE_VARIANTS.mediumFeature;
	const fit =
		typeof props.fit === "string" && Object.hasOwn(IMAGE_FITS, props.fit)
			? IMAGE_FITS[props.fit as keyof typeof IMAGE_FITS]
			: IMAGE_FITS.contain;
	return (
		<MarkdownImage
			alt={readText(props.description)}
			src={typeof url === "string" ? url : undefined}
			thumbnail={{
				thumbClassName: width,
				className: cx("block w-full object-center", shape, fit),
			}}
		/>
	);
}

export function IconView({ props }: ViewProps) {
	const name = read(props.name);
	const className = "size-(--sc-icon-md) shrink-0 text-(--sc-text-secondary)";
	if (typeof name === "string" && Object.hasOwn(ICONS, name)) {
		const Icon = ICONS[name];
		return <Icon aria-hidden className={className} />;
	}
	const path = name && typeof name === "object" && "svgPath" in name ? read(name.svgPath) : undefined;
	return typeof path === "string" && path ? (
		<svg aria-hidden className={className} fill="currentColor" viewBox="0 0 24 24">
			<path d={path} />
		</svg>
	) : null;
}
