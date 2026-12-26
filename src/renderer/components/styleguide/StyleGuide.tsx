/**
 * Internal momo style guide — every token and primitive on one page, in
 * the active theme, for design review. Not part of the product: reachable
 * only with MOMO_STYLEGUIDE=1 (src/main/window.ts) or the #/styleguide
 * hash, so its copy is English-only and bypasses the locale files.
 *
 * The contrast matrix is computed from the live computed styles; the page
 * publishes it as `window.__scContrast` for a screenshot script to read.
 */

import {
	AlertCircle,
	ArrowUp,
	BarChart3,
	Bot,
	Check,
	CircleCheck,
	Copy,
	FileText,
	Folder,
	FolderGit2,
	GitBranch,
	GitPullRequest,
	Inbox,
	MessageSquarePlus,
	Mic,
	MoreHorizontal,
	Pencil,
	Plus,
	Quote,
	RotateCw,
	Search,
	Settings,
	Sparkles,
	Trash2,
	TriangleAlert,
	Zap,
} from "lucide-react";
import { type ReactNode, useEffect, useRef, useState } from "react";
import type { UsageLimit } from "../../../shared/rpc-types";
import { cx } from "../../lib/format";
import { applyTheme, resolveTheme, type ThemeMode } from "../../lib/theme";
import { toast } from "../../stores/toast";
import {
	AsyncSection,
	AutoTitleButton,
	Badge,
	Banner,
	BrandMark,
	Button,
	Card,
	Checkbox,
	Chip,
	ChoiceCards,
	ChoiceList,
	Collapse,
	ConfirmDialog,
	CopyButton,
	CostAmount,
	DisclosureButton,
	EmptyState,
	ErrorDetail,
	FieldLabel,
	FieldShell,
	FindBar,
	HoverCard,
	IconButton,
	InlineNotice,
	Input,
	JumpToLatest,
	Kbd,
	KeyHints,
	LangSwitcher,
	LinkButton,
	ListRow,
	LiveText,
	MarkdownComposer,
	MasterDetail,
	MenuButton,
	Modal,
	OptionGroup,
	OptionRow,
	PageLayout,
	PanelErrorBoundary,
	PanelSection,
	ParticleField,
	PathText,
	PinchZoomArea,
	Popover,
	PopoverSurface,
	ProgressBar,
	type ProgressSegment,
	Radio,
	RootErrorBoundary,
	SearchField,
	SectionLabel,
	SegmentedChoice,
	Select,
	SelectionActions,
	SessionTitle,
	SettingInfo,
	Sheet,
	Skeleton,
	SkeletonRows,
	Slider,
	SortHeader,
	Spinner,
	StatusDot,
	StepSlider,
	SwapText,
	SwipeActions,
	Switch,
	SwitchField,
	SwitchTile,
	Tabs,
	TextArea,
	TextEditor,
	TimeAgo,
	ToastStack,
	Tooltip,
	type TreeNode,
	TreeView,
	UsageGauges,
	WorkingArc,
	ZoomableImage,
} from "../common";
import { A2uiSurface } from "../common/A2uiSurface";
import { MenuItemView, MenuSurface, menuItemClasses } from "../common/ContextMenu";
import { DialogSurface } from "../common/Modal";
import { QrCode } from "../common/QrCode";
import { SheetSurface } from "../common/Sheet";
import { ToastCard } from "../common/Toast";
import { TooltipBubble } from "../common/Tooltip";
import { A2UI_REPORT_SHOWCASE, A2UI_SHOWCASE } from "./a2ui-showcase";

// ── Token inventory ─────────────────────────────────────────────────────────

const COLOR_GROUPS: { title: string; tokens: string[] }[] = [
	{ title: "Surfaces", tokens: ["bg", "surface-1", "surface-2", "surface-3", "elevated", "field", "overlay"] },
	{ title: "Text", tokens: ["text", "text-secondary", "text-muted", "text-subtle"] },
	{ title: "Lines", tokens: ["divider", "border-subtle", "border", "border-strong"] },
	{ title: "Accent", tokens: ["accent", "accent-hover", "accent-fg", "accent-soft", "accent-border", "focus-glow"] },
	{
		title: "Status",
		tokens: [
			"success",
			"warning",
			"danger",
			"info",
			"danger-fg",
			"success-soft",
			"warning-soft",
			"danger-soft",
			"info-soft",
		],
	},
	{ title: "Washes", tokens: ["hover", "pressed", "selected", "selection"] },
];

const TYPE_STEPS = [
	{ token: "3xl", use: "Empty-state hero", weight: "font-semibold" },
	{ token: "2xl", use: "Page title", weight: "font-semibold" },
	{ token: "xl", use: "Section heading", weight: "font-semibold" },
	{ token: "lg", use: "Reading body · dialog title", weight: "font-normal" },
	{ token: "md", use: "Default UI: buttons, fields, rows", weight: "font-normal" },
	{ token: "sm", use: "Secondary UI, descriptions", weight: "font-normal" },
	{ token: "xs", use: "Captions, meta, kbd", weight: "font-normal" },
	{ token: "2xs", use: "Badges, counters (floor)", weight: "font-medium" },
] as const;

const TYPE_CLASS: Record<(typeof TYPE_STEPS)[number]["token"], string> = {
	"3xl": "text-sc-3xl",
	"2xl": "text-sc-2xl",
	xl: "text-sc-xl",
	lg: "text-sc-lg",
	md: "text-sc-md",
	sm: "text-sc-sm",
	xs: "text-sc-xs",
	"2xs": "text-sc-2xs",
};

const SPACE_STEPS = ["0-5", "1", "1-5", "2", "3", "4", "5", "6", "8", "10", "12", "16"];
const RADII = ["xs", "sm", "md", "lg", "xl", "full"];
const SHADOWS = ["sm", "md", "lg"];
const DURATIONS = ["instant", "fast", "med", "slow"];
const LAYERS = ["raised", "sticky", "drawer", "dialog", "popover", "toast", "tooltip"];

// ── Contrast ────────────────────────────────────────────────────────────────

type Rgba = [number, number, number, number];

const TEXT_FOREGROUNDS = [
	"text",
	"text-secondary",
	"text-muted",
	"text-subtle",
	"accent",
	"success",
	"warning",
	"danger",
	"info",
];
const TEXT_SURFACES = ["bg", "surface-1", "surface-2", "surface-3", "elevated"];

/** [label, foreground, background, layered-over, minimum] — non-matrix pairs. */
const EXTRA_PAIRS: [string, string, string, string, number][] = [
	["Primary button label", "accent-fg", "accent", "bg", 4.5],
	["Danger button label", "danger-fg", "danger", "bg", 4.5],
	["Tooltip text", "bg", "text", "bg", 4.5],
	["Accent badge", "accent", "accent-soft", "bg", 4.5],
	["Success badge", "success", "success-soft", "bg", 4.5],
	["Warning badge", "warning", "warning-soft", "bg", 4.5],
	["Danger badge", "danger", "danger-soft", "bg", 4.5],
	["Info badge", "info", "info-soft", "bg", 4.5],
	["Selected row text", "text", "selected", "surface-1", 4.5],
	["Placeholder (subtle) in field", "text-subtle", "field", "bg", 4.5],
	["Field border on field", "border", "field", "bg", 3],
	["Border on bg", "border", "bg", "bg", 3],
	["Border on surface-1", "border", "surface-1", "bg", 3],
	["Border on elevated", "border", "elevated", "bg", 3],
	["Focus ring on bg", "accent", "bg", "bg", 3],
	["Focus ring on surface-1", "accent", "surface-1", "bg", 3],
	["Focus ring on elevated", "accent", "elevated", "bg", 3],
	["Switch on-track vs bg", "accent", "bg", "bg", 3],
	["Switch knob on (accent-fg on accent)", "accent-fg", "accent", "bg", 3],
	["Switch knob off (text-muted on field)", "text-muted", "field", "bg", 3],
	["Card edge (border-subtle on bg) — decorative", "border-subtle", "bg", "bg", 0],
	["Divider on bg — decorative", "divider", "bg", "bg", 0],
];

export interface ContrastRow {
	label: string;
	foreground: string;
	background: string;
	ratio: number;
	minimum: number;
}

function parseColor(value: string): Rgba | null {
	const rgb = /^rgba?\(([\d.]+),\s*([\d.]+),\s*([\d.]+)(?:,\s*([\d.]+))?\)$/.exec(value);
	if (rgb) return [Number(rgb[1]), Number(rgb[2]), Number(rgb[3]), rgb[4] === undefined ? 1 : Number(rgb[4])];
	const srgb = /^color\(srgb ([\d.e-]+) ([\d.e-]+) ([\d.e-]+)(?: \/ ([\d.]+))?\)$/.exec(value);
	if (srgb) {
		return [
			Number(srgb[1]) * 255,
			Number(srgb[2]) * 255,
			Number(srgb[3]) * 255,
			srgb[4] === undefined ? 1 : Number(srgb[4]),
		];
	}
	return null;
}

function over(top: Rgba, below: Rgba): Rgba {
	const a = top[3];
	return [top[0] * a + below[0] * (1 - a), top[1] * a + below[1] * (1 - a), top[2] * a + below[2] * (1 - a), 1];
}

function luminance([r, g, b]: Rgba): number {
	return [r, g, b].reduce((sum, value, i) => {
		const c = value / 255;
		return sum + [0.2126, 0.7152, 0.0722][i] * (c <= 0.04045 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4);
	}, 0);
}

function contrastRatio(a: Rgba, b: Rgba): number {
	const [hi, lo] = [luminance(a), luminance(b)].sort((x, y) => y - x);
	return (hi + 0.05) / (lo + 0.05);
}

/** Reads every --sc-* color as the browser resolves it right now. */
function readColors(probe: HTMLElement, tokens: readonly string[]): Map<string, Rgba> {
	const colors = new Map<string, Rgba>();
	for (const token of tokens) {
		probe.style.color = `var(--sc-${token})`;
		const parsed = parseColor(getComputedStyle(probe).color);
		if (parsed) colors.set(token, parsed);
	}
	return colors;
}

function computeContrast(probe: HTMLElement): ContrastRow[] {
	const tokens = new Set([...TEXT_FOREGROUNDS, ...TEXT_SURFACES]);
	for (const [, fg, bg, base] of EXTRA_PAIRS) {
		tokens.add(fg);
		tokens.add(bg);
		tokens.add(base);
	}
	const colors = readColors(probe, [...tokens]);
	const page = colors.get("bg") ?? [255, 255, 255, 1];
	const pair = (label: string, fg: string, bg: string, base: string, minimum: number): ContrastRow | null => {
		const f = colors.get(fg);
		const b = colors.get(bg);
		const under = colors.get(base);
		if (!f || !b || !under) return null;
		const ground = over(b, over(under, page));
		return { label, foreground: fg, background: bg, ratio: contrastRatio(over(f, ground), ground), minimum };
	};
	const rows: ContrastRow[] = [];
	for (const fg of TEXT_FOREGROUNDS) {
		for (const bg of TEXT_SURFACES) {
			const row = pair(`${fg} on ${bg}`, fg, bg, "bg", 4.5);
			if (row) rows.push(row);
		}
	}
	for (const [label, fg, bg, base, minimum] of EXTRA_PAIRS) {
		const row = pair(label, fg, bg, base, minimum);
		if (row) rows.push(row);
	}
	return rows;
}

// ── Layout helpers ──────────────────────────────────────────────────────────

function Section({ id, title, intro, children }: { id: string; title: string; intro?: string; children: ReactNode }) {
	return (
		<section aria-labelledby={`${id}-title`} className="border-t border-(--sc-line) py-10">
			<h2 className="text-sc-2xl font-semibold tracking-(--sc-tracking-tight)" id={`${id}-title`}>
				{title}
			</h2>
			{intro && <p className="mt-1.5 max-w-2xl text-sc-md text-(--sc-text-muted)">{intro}</p>}
			<div className="mt-6 space-y-8">{children}</div>
		</section>
	);
}

function Block({ label, children, className }: { label: string; children: ReactNode; className?: string }) {
	return (
		<div>
			<div className="mb-3 text-sc-xs font-medium tracking-wide text-(--sc-text-muted) uppercase">{label}</div>
			<div className={className}>{children}</div>
		</div>
	);
}

function Swatch({ token, value }: { token: string; value: string }) {
	return (
		<div className="overflow-hidden rounded-(--sc-radius-md) border border-(--sc-line)">
			<div
				className="relative h-12"
				// Checkerboard so translucent washes read as translucent.
				style={{
					backgroundImage:
						"conic-gradient(var(--sc-selected) 25%, transparent 0 50%, var(--sc-selected) 0 75%, transparent 0)",
					backgroundSize: "12px 12px",
				}}
			>
				<div className="absolute inset-0" style={{ background: `var(--sc-${token})` }} />
			</div>
			<div className="px-2 py-1.5">
				<div className="truncate font-mono text-sc-2xs text-(--sc-text)">--sc-{token}</div>
				<div className="truncate font-mono text-sc-2xs text-(--sc-text-muted)">{value || "…"}</div>
			</div>
		</div>
	);
}

// ── Sample data for the kit's live samples ─────────────────────────────────

const NOW = Date.now();
const EIGHT_MINUTES_AGO = new Date(NOW - 8 * 60_000).toISOString();

const SAMPLE_LIMITS: UsageLimit[] = [
	{ id: "5h", label: "5 hour", windowId: "5h", usedFraction: 0.62, resetsAt: NOW + 114 * 60_000 },
	{ id: "7d", label: "7 day", windowId: "7d", usedFraction: 0.86, resetsAt: NOW + 3 * 86_400_000 },
];

const STEP_SHARES: ProgressSegment[] = [
	{ value: 3, label: "Done", tone: "success" },
	{ value: 1, label: "Working", tone: "working" },
	{ value: 1, label: "Blocked", tone: "warning" },
	{ value: 2, label: "Pending", tone: "neutral" },
];

const CONTEXT_SHARES: ProgressSegment[] = [
	{ value: 18_000, label: "System prompt", color: "var(--sc-info)" },
	{ value: 42_000, label: "Messages", color: "var(--sc-accent)" },
	{ value: 9_000, label: "Tool results", color: "var(--sc-warning)" },
];

const SAMPLE_TREE: TreeNode[] = [
	{
		id: "src",
		label: "src",
		icon: <Folder />,
		children: [
			{ id: "app", label: "app.ts", icon: <FileText />, trailing: "M" },
			{ id: "store", label: "store.ts", icon: <FileText /> },
		],
	},
	{ id: "readme", label: "README.md", icon: <FileText />, trailing: "A" },
];

const SWAP_TITLES = ["New session", "Fix the login redirect", "Fix the login redirect loop on Safari"];

/** A Markdown box with Write/Preview and an @mention list of three people. */
function MarkdownComposerSample() {
	const [text, setText] = useState("Looks good to me, @oc");
	return (
		<MarkdownComposer
			label="Review comment"
			mentions={["octocat", "octo-org", "monalisa"]}
			onChange={setText}
			value={text}
		/>
	);
}

/** Throws while `crash` is set, so the error boundaries' samples show their fallback on demand. */
function CrashOnRender({ crash, children }: { crash: boolean; children: ReactNode }) {
	if (crash) throw new Error("Unexpected payload: rows is not iterable");
	return children;
}

/** Selection actions: select words of the paragraph and the bar offers its action above them. */
function SelectionActionsSample() {
	const ref = useRef<HTMLParagraphElement>(null);
	return (
		<>
			<p className="max-w-md text-sc-md text-(--sc-text-secondary)" ref={ref}>
				Select a few words of this sentence: the bar offers Add to chat beside them, once the selection settles.
			</p>
			<SelectionActions
				actions={[
					{
						id: "quote",
						label: "Add to chat",
						icon: <Quote />,
						run: text => toast({ variant: "info", message: `Quoted: ${text}` }),
					},
				]}
				rootRef={ref}
			/>
		</>
	);
}

/** Chips: toggles that turn on and off, removable chips whose text is its own action, a plain one. */
function ChipSamples() {
	const [areas, setAreas] = useState<ReadonlySet<string>>(() => new Set(["tests"]));
	const [queued, setQueued] = useState(["fix the flaky test", "then bump the version"]);
	return (
		<div className="flex flex-col gap-3">
			<div aria-label="Focus" className="flex flex-wrap gap-1.5" role="group">
				{["tests", "docs", "ui", "release"].map(area => (
					<Chip
						key={area}
						onPressedChange={on =>
							setAreas(current => {
								const next = new Set(current);
								if (on) next.add(area);
								else next.delete(area);
								return next;
							})
						}
						pressed={areas.has(area)}
					>
						{area}
					</Chip>
				))}
				<Chip icon={<Zap />} onPressedChange={() => {}} pressed>
					With its icon
				</Chip>
			</div>
			<ul className="flex flex-wrap gap-1.5">
				{queued.map(text => (
					<Chip
						actionLabel={`Edit queued: ${text}`}
						as="li"
						className="max-w-48"
						key={text}
						onClick={() => toast({ message: `Back in the field: ${text}` })}
						onRemove={() => setQueued(current => current.filter(item => item !== text))}
						removeLabel={`Remove ${text}`}
						tooltip={text}
					>
						{text}
					</Chip>
				))}
				<Chip as="li" icon={<FileText />}>
					notes.md
				</Chip>
			</ul>
		</div>
	);
}

/**
 * Pills: a panel's open files (✕ for the pointer, Delete on a focused tab, a double click keeps a preview), and a
 * page's sections as a vertical strip that is one row on a phone.
 */
function PillTabsSample() {
	const [open, setOpen] = useState(["tokens.css", "themes.ts", "README.md"]);
	const [active, setActive] = useState("themes.ts");
	const [kept, setKept] = useState<ReadonlySet<string>>(() => new Set(["tokens.css", "README.md"]));
	const [section, setSection] = useState("overview");
	const close = (name: string) => {
		const rest = open.filter(item => item !== name);
		setOpen(rest);
		if (name === active) setActive(rest[0] ?? "");
	};
	return (
		<>
			<Tabs
				activeId={active}
				ariaLabel="Open files"
				compact
				onChange={setActive}
				tabs={open.map(name => ({
					id: name,
					label: name,
					leading: <FileText aria-hidden className="size-(--sc-icon-sm)" />,
					className: cx("max-w-48 min-w-24", !kept.has(name) && "italic"),
					tooltip: kept.has(name) ? name : `${name} (preview: double-click to keep it open)`,
					onDoubleClick: () => setKept(current => new Set(current).add(name)),
					onClose: () => close(name),
					closeLabel: `Close ${name}`,
				}))}
				variant="pills"
			/>
			<Tabs
				activeId={section}
				ariaLabel="Sections"
				className="w-40"
				onChange={setSection}
				orientation="vertical"
				tabs={[
					{ id: "overview", label: "Overview" },
					{ id: "costs", label: "Costs" },
					{ id: "tools", label: "Tools" },
					{ id: "errors", label: "Errors" },
				]}
				variant="pills"
			/>
		</>
	);
}

/** A sortable table head: only the sorted column says its order. */
function SortSample() {
	const [sort, setSort] = useState<{ key: "model" | "cost"; ascending: boolean }>({ key: "cost", ascending: true });
	const by = (key: "model" | "cost") => () =>
		setSort(current => ({ key, ascending: current.key === key ? !current.ascending : true }));
	const direction = (key: "model" | "cost") =>
		sort.key === key ? (sort.ascending ? "ascending" : "descending") : null;
	return (
		<table className="text-sc-sm">
			<thead>
				<tr>
					<SortHeader className="px-3 py-2" direction={direction("model")} label="Model" onSort={by("model")} />
					<SortHeader
						align="end"
						className="px-3 py-2"
						direction={direction("cost")}
						label="Cost"
						onSort={by("cost")}
					/>
				</tr>
			</thead>
		</table>
	);
}

// ── Page ────────────────────────────────────────────────────────────────────

export default function StyleGuide() {
	const [mode, setMode] = useState<ThemeMode>("system");
	const [approval, setApproval] = useState<"ask" | "remember" | "full">("ask");
	const [disclosureOpen, setDisclosureOpen] = useState(true);
	const [scope, setScope] = useState<"user" | "project">("user");
	const [themePick, setThemePick] = useState<"system" | "paper" | "night">("paper");
	const [answers, setAnswers] = useState<ReadonlySet<string>>(() => new Set(["tests"]));
	const [measureKey, setMeasureKey] = useState(0);
	const [values, setValues] = useState<Record<string, string>>({});
	const [contrast, setContrast] = useState<ContrastRow[]>([]);
	const probeRef = useRef<HTMLSpanElement>(null);
	const popoverAnchor = useRef<HTMLButtonElement>(null);
	const [dialogOpen, setDialogOpen] = useState(false);
	const [sheetOpen, setSheetOpen] = useState(false);
	const [popoverOpen, setPopoverOpen] = useState(false);
	const [switches, setSwitches] = useState({ a: true, b: false, c: true });
	const [volume, setVolume] = useState(40);
	const [effort, setEffort] = useState("high");
	const [query, setQuery] = useState("");
	const [tab, setTab] = useState("changes");
	const [segment, setSegment] = useState("plan");
	const [step, setStep] = useState("q0");
	const [formSheetOpen, setFormSheetOpen] = useState(false);
	const [confirmOpen, setConfirmOpen] = useState(false);
	const [tiles, setTiles] = useState({ fast: true, voice: false, retry: true });
	const [note, setNote] = useState("# Notes\n\nPlan first, then edit.");
	const [treeOpen, setTreeOpen] = useState<Set<string>>(() => new Set(["src"]));
	const [detailPick, setDetailPick] = useState<string | null>("model");
	const [titleStep, setTitleStep] = useState(0);
	const [crash, setCrash] = useState({ panel: false, root: false });

	// The app shell locks html/body/#root to the viewport; this page scrolls the document instead.
	useEffect(() => {
		const nodes = [document.documentElement, document.body, document.getElementById("root")];
		for (const node of nodes) {
			node?.style.setProperty("overflow", "visible");
			node?.style.setProperty("height", "auto");
		}
		// The web harness also fixes the body, leaving samples below the viewport unreachable.
		document.body.style.position = "static";
		document.title = "Momo — style guide";
	}, []);

	useEffect(() => {
		applyTheme(mode);
		const frame = requestAnimationFrame(() => setMeasureKey(key => key + 1));
		return () => cancelAnimationFrame(frame);
	}, [mode]);

	useEffect(() => {
		const probe = probeRef.current;
		if (!probe || measureKey === 0) return;
		const resolved = readColors(
			probe,
			COLOR_GROUPS.flatMap(group => group.tokens),
		);
		const next: Record<string, string> = {};
		for (const [token, [r, g, b, a]] of resolved) {
			const hex = `#${[r, g, b].map(channel => Math.round(channel).toString(16).padStart(2, "0")).join("")}`;
			next[token] = a === 1 ? hex : `${hex} · ${Math.round(a * 100)}%`;
		}
		setValues(next);
		const rows = computeContrast(probe);
		setContrast(rows);
		Reflect.set(window, "__scContrast", { theme: resolveTheme(mode), rows });
	}, [measureKey, mode]);

	const menuItems = [
		{ id: "rename", label: "Rename", icon: Pencil, shortcut: "⌘R", onSelect: () => {} },
		{
			id: "copy",
			label: "Copy link",
			icon: Copy,
			tooltip: "Copy a link that opens this session",
			onSelect: () => {},
		},
		{ id: "pin", label: "Pin to top", checked: true, onSelect: () => {} },
		{ id: "delete", label: "Delete session", icon: Trash2, danger: true, onSelect: () => {} },
	];

	return (
		<div className="min-h-screen bg-(--sc-surface-canvas) text-(--sc-text)">
			<span aria-hidden className="pointer-events-none fixed -left-[9999px]" ref={probeRef} />
			<header className="sticky top-0 z-(--sc-z-sticky) border-b border-(--sc-line) bg-(--sc-surface-canvas)/90 backdrop-blur">
				<div className="mx-auto flex max-w-[1180px] items-center gap-3 px-10 py-3">
					<BrandMark size={22} />
					<span className="text-sc-lg font-semibold tracking-(--sc-tracking-tight)">Momo</span>
					<span className="text-sc-md text-(--sc-text-muted)">Design system · internal style guide</span>
					<div className="ml-auto">
						<Tabs
							activeId={mode}
							ariaLabel="Theme"
							onChange={id => setMode(id as ThemeMode)}
							tabs={[
								{ id: "light", label: "Light" },
								{ id: "dark", label: "Dark" },
								{ id: "system", label: "System" },
							]}
							variant="segmented"
						/>
					</div>
				</div>
			</header>

			<main className="mx-auto max-w-[1180px] px-10 pb-24">
				<div className="py-12">
					<h1 className="text-sc-3xl font-semibold tracking-(--sc-tracking-tight)">Momo</h1>
					<p className="mt-2 max-w-2xl text-sc-lg text-(--sc-text-secondary)">
						Calm, content-first, one confident accent. Tokens are CSS custom properties (--sc-*) in
						src/renderer/styles; primitives live in components/common. Rules: components/common/README.md.
					</p>
				</div>

				<Section
					id="color"
					intro="Palette primitives come from theme-light.css / theme-dark.css; washes and soft tints are derived with color-mix, so named themes retint them."
					title="Color"
				>
					{COLOR_GROUPS.map(group => (
						<Block className="grid grid-cols-6 gap-3" key={group.title} label={group.title}>
							{group.tokens.map(token => (
								<Swatch key={token} token={token} value={values[token] ?? ""} />
							))}
						</Block>
					))}
				</Section>

				<Section
					id="contrast"
					intro="Computed from the live styles of this theme (WCAG 2.x). Text needs 4.5:1; structural boundaries and focus indicators need 3:1; decorative hairlines have no minimum."
					title="Contrast"
				>
					<Block label="Text on surfaces">
						<table className="w-full border-collapse text-sc-sm">
							<thead>
								<tr className="text-left text-(--sc-text-muted)">
									<th className="py-1.5 pr-3 font-medium">Foreground</th>
									{TEXT_SURFACES.map(surface => (
										<th className="py-1.5 pr-3 font-medium" key={surface}>
											{surface}
										</th>
									))}
								</tr>
							</thead>
							<tbody>
								{TEXT_FOREGROUNDS.map(fg => (
									<tr className="border-t border-(--sc-line)" key={fg}>
										<td className="py-1.5 pr-3 font-mono text-sc-xs" style={{ color: `var(--sc-${fg})` }}>
											{fg}
										</td>
										{TEXT_SURFACES.map(bg => {
											const row = contrast.find(
												r => r.foreground === fg && r.background === bg && r.label.includes(" on "),
											);
											return (
												<td className="py-1.5 pr-3 tabular-nums" key={bg}>
													{row ? (
														<span
															className={
																row.ratio >= row.minimum ? "text-(--sc-text)" : "text-(--sc-danger)"
															}
														>
															{row.ratio.toFixed(2)}
														</span>
													) : (
														"…"
													)}
												</td>
											);
										})}
									</tr>
								))}
							</tbody>
						</table>
					</Block>
					<Block label="Controls, boundaries and focus">
						<table className="w-full border-collapse text-sc-sm">
							<tbody>
								{contrast.slice(TEXT_FOREGROUNDS.length * TEXT_SURFACES.length).map(row => (
									<tr className="border-t border-(--sc-line)" key={row.label}>
										<td className="py-1.5 pr-3">{row.label}</td>
										<td className="py-1.5 pr-3 font-mono text-sc-xs text-(--sc-text-muted)">
											{row.foreground} / {row.background}
										</td>
										<td className="py-1.5 pr-3 tabular-nums">{row.ratio.toFixed(2)}</td>
										<td className="py-1.5">
											{row.minimum === 0 ? (
												<Badge variant="muted">decorative</Badge>
											) : row.ratio >= row.minimum ? (
												<Badge variant="success">≥ {row.minimum}</Badge>
											) : (
												<Badge variant="error">below {row.minimum}</Badge>
											)}
										</td>
									</tr>
								))}
							</tbody>
						</table>
					</Block>
				</Section>

				<Section
					id="type"
					intro="Geist for Latin, the system Korean face for Hangul, the system monospace (SF Mono) for code. Steps scale with the user font-size preference (default 15px)."
					title="Typography"
				>
					<Block className="divide-y divide-(--sc-line)" label="Scale (text-sc-*)">
						{TYPE_STEPS.map(step => (
							<div className="flex items-baseline gap-6 py-2.5" key={step.token}>
								<span className="w-14 shrink-0 font-mono text-sc-xs text-(--sc-text-muted)">{step.token}</span>
								<span className={cx("min-w-0 flex-1 truncate", TYPE_CLASS[step.token], step.weight)}>
									세션을 이어서 작업하기 · Continue the session
								</span>
								<span className="w-64 shrink-0 text-right text-sc-xs text-(--sc-text-muted)">{step.use}</span>
							</div>
						))}
					</Block>
					<Block className="grid grid-cols-3 gap-6" label="Weights, text roles and mono">
						<div className="space-y-1 text-sc-lg">
							<div className="font-normal">Regular 400 — 본문</div>
							<div className="font-medium">Medium 500 — 레이블</div>
							<div className="font-semibold">Semibold 600 — 제목</div>
						</div>
						<div className="space-y-1 text-sc-md">
							<div className="text-(--sc-text)">text — primary content</div>
							<div className="text-(--sc-text-secondary)">text-secondary — supporting</div>
							<div className="text-(--sc-text-muted)">text-muted — metadata</div>
							<div className="text-(--sc-text-subtle)">text-subtle — placeholders</div>
						</div>
						<pre className="rounded-(--sc-radius-md) bg-(--sc-surface-elevated) p-3 font-mono text-sc-sm text-(--sc-text)">
							{"const session = await omp.resume(id);\n// 계획 모드: plan first"}
						</pre>
					</Block>
				</Section>

				<Section id="scales" title="Space, shape, depth, motion">
					<Block className="space-y-1.5" label="Spacing (4px base)">
						{SPACE_STEPS.map(step => (
							<div className="flex items-center gap-4" key={step}>
								<span className="w-28 font-mono text-sc-xs text-(--sc-text-muted)">--sc-space-{step}</span>
								<span
									className="h-3 rounded-(--sc-radius-xs) bg-(--sc-accent)"
									style={{ width: `var(--sc-space-${step})` }}
								/>
							</div>
						))}
					</Block>
					<Block className="flex flex-wrap gap-4" label="Radii">
						{RADII.map(radius => (
							<div className="text-center" key={radius}>
								<div
									className="size-16 border border-(--sc-line-strong) bg-(--sc-surface-elevated)"
									style={{ borderRadius: `var(--sc-radius-${radius})` }}
								/>
								<div className="mt-1.5 font-mono text-sc-2xs text-(--sc-text-muted)">{radius}</div>
							</div>
						))}
					</Block>
					<Block
						className="grid grid-cols-3 gap-6 rounded-(--sc-radius-lg) bg-(--sc-surface-sidebar) p-6"
						label="Elevation"
					>
						{SHADOWS.map(shadow => (
							<div
								className="flex h-24 items-center justify-center rounded-(--sc-radius-lg) border border-(--sc-line) bg-(--sc-surface-popover) font-mono text-sc-xs text-(--sc-text-muted)"
								key={shadow}
								style={{ boxShadow: `var(--sc-shadow-${shadow})` }}
							>
								--sc-shadow-{shadow}
							</div>
						))}
					</Block>
					<div className="grid grid-cols-3 gap-6">
						<Block className="space-y-1 font-mono text-sc-xs" label="Controls · icons">
							<div>--sc-control-sm 28 · md 32 · lg 36</div>
							<div>--sc-hit-min 28</div>
							<div>--sc-icon-sm 14 · md 16 · lg 20</div>
						</Block>
						<Block className="space-y-1 font-mono text-sc-xs" label="Motion">
							{DURATIONS.map(duration => (
								<div key={duration}>--sc-duration-{duration}</div>
							))}
							<div>--sc-ease-standard · enter · exit</div>
						</Block>
						<Block className="space-y-1 font-mono text-sc-xs" label="Layers (z-index)">
							{LAYERS.map(layer => (
								<div key={layer}>--sc-z-{layer}</div>
							))}
						</Block>
					</div>
				</Section>

				<Section
					id="actions"
					intro="One primary per view. Icon-only actions always carry a label (accessible name + tooltip)."
					title="Actions"
				>
					<Block className="space-y-3" label="Button — variants × sizes">
						{(["primary", "secondary", "ghost", "danger"] as const).map(variant => (
							<div className="flex items-center gap-3" key={variant}>
								<span className="w-20 font-mono text-sc-xs text-(--sc-text-muted)">{variant}</span>
								<Button size="sm" variant={variant}>
									Small
								</Button>
								<Button variant={variant}>Medium</Button>
								<Button size="lg" variant={variant}>
									Large
								</Button>
								<Button icon={<Plus />} variant={variant}>
									With icon
								</Button>
								<Button disabled variant={variant}>
									Disabled
								</Button>
								<Button loading variant={variant}>
									Loading
								</Button>
							</div>
						))}
					</Block>
					<Block className="flex items-center gap-6" label="IconButton — sizes, variants, toggle">
						<div className="flex items-center gap-1">
							<IconButton icon={<Search />} label="Search" shortcut="⌘K" size="sm" />
							<IconButton icon={<Search />} label="Search" shortcut="⌘K" />
							<IconButton icon={<Search />} label="Search" shortcut="⌘K" size="lg" />
						</div>
						<div className="flex items-center gap-1">
							<IconButton icon={<Settings />} label="Settings" variant="secondary" />
							<IconButton icon={<ArrowUp />} label="Send" variant="primary" />
							<IconButton icon={<Trash2 />} label="Delete" variant="danger" />
							<IconButton icon={<Sparkles />} label="Thinking" pressed />
							<IconButton disabled icon={<Copy />} label="Copy" />
						</div>
						<MenuButton icon={<MoreHorizontal />} items={menuItems} label="Session actions" />
						<MenuButton items={menuItems} label="Session actions">
							Actions
						</MenuButton>
					</Block>
					<Block
						className="flex items-center gap-3"
						label="Button — disabled with its reason (hover, focus or tap)"
					>
						<Button variant="ghost">Cancel</Button>
						<Button disabled disabledReason="Pick a branch first" variant="primary">
							Create and open
						</Button>
					</Block>
					<Block className="flex items-center gap-4" label="IconButton — inline glyph in text, status tones">
						<span className="flex items-center gap-1.5 text-sc-sm text-(--sc-text-secondary)">
							Ship procedure
							<IconButton icon={<CircleCheck />} label="AGENTS.md › Release" size="inline" tone="success" />
						</span>
						<span className="flex items-center gap-1.5 text-sc-sm text-(--sc-text-secondary)">
							No procedure
							<IconButton icon={<TriangleAlert />} label="No release steps found" size="inline" tone="warning" />
						</span>
						<IconButton icon={<Trash2 />} label="Delete" tone="danger" />
					</Block>
					<Block label="Chip — toggles, removable with a text action, plain">
						<ChipSamples />
					</Block>
					<Block label="FindBar — the field with its count, previous, next, close">
						<FindBar
							canStep
							className="flex w-80 items-center gap-1"
							closeLabel="Close find"
							label="Find in page"
							nextLabel="Next match"
							onClose={() => {}}
							onQuery={() => {}}
							onStep={() => {}}
							previousLabel="Previous match"
							query="preview"
							status="2/7"
						/>
					</Block>
					<Block className="flex items-center gap-4" label="Kbd (platform-formatted)">
						<Kbd shortcut="⌘K" />
						<Kbd shortcut="⇧⌘T" />
						<Kbd shortcut="⌥A" />
						<Kbd shortcut="⌘K / ⌃K" />
						<Kbd shortcut="⎋" />
					</Block>
					<Block label="KeyHints (a picker's foot; nothing on a touch screen)">
						<Card padding="none">
							<KeyHints
								hints={[
									{ keys: ["↑", "↓"], label: "move" },
									{ keys: ["↵"], label: "open" },
									{ keys: ["⎋"], label: "close" },
								]}
							>
								<Button icon={<Settings />} size="sm" variant="ghost">
									Manage providers
								</Button>
							</KeyHints>
						</Card>
					</Block>
				</Section>

				<Section id="inputs" title="Inputs">
					<div className="grid grid-cols-3 gap-6">
						<Input hint="Shown in the sidebar and tabs." label="Session name" placeholder="e.g. Fix login flow" />
						<Input defaultValue="sk-live-…" error="That key was rejected by the provider." label="API key" mono />
						<Input disabled label="Base URL" placeholder="https://api.example.com" />
						<SearchField
							label="Search sessions"
							onValueChange={setQuery}
							placeholder="Search sessions"
							shortcut="⌘K"
							value={query}
						/>
						<SearchField
							label="Search providers"
							onValueChange={() => {}}
							placeholder="Search providers"
							value="anthropic"
						/>
						<Select
							defaultValue="ask"
							label="Tool approval"
							options={[
								{ value: "full", label: "Full access" },
								{ value: "edits", label: "Auto-approve edits" },
								{ value: "ask", label: "Ask every time" },
							]}
						/>
						<div className="flex items-end gap-2">
							<Input controlSize="sm" label="Small row" placeholder="28px" />
							<Button size="sm">Apply</Button>
						</div>
						<div className="col-span-2">
							<TextArea autoGrow label="Instructions" placeholder="Describe the task…" rows={2} />
						</div>
						<div className="col-span-3">
							<MarkdownComposerSample />
						</div>
					</div>
					<Block className="grid grid-cols-2 gap-x-10" label="Switch · SwitchField">
						<div className="space-y-1">
							<SwitchField
								checked={switches.a}
								description="Compact the conversation when the context window fills up."
								label="Auto-compact"
								onCheckedChange={a => setSwitches(s => ({ ...s, a }))}
							/>
							<SwitchField
								checked={switches.b}
								description="Retry failed requests with backoff."
								label="Auto-retry"
								onCheckedChange={b => setSwitches(s => ({ ...s, b }))}
							/>
							<SwitchField
								badge={<Badge variant="accent">Beta</Badge>}
								checked={false}
								disabled
								label="Voice input"
								onCheckedChange={() => {}}
							/>
						</div>
						<div className="flex items-center gap-4">
							<Switch checked={switches.c} label="On" onCheckedChange={c => setSwitches(s => ({ ...s, c }))} />
							<Switch checked={false} label="Off" onCheckedChange={() => {}} />
							<Switch checked label="Small on" onCheckedChange={() => {}} size="sm" />
							<Switch checked={false} label="Small off" onCheckedChange={() => {}} size="sm" />
							<Switch checked disabled label="Disabled" onCheckedChange={() => {}} />
						</div>
					</Block>
					<Block className="flex flex-wrap items-center gap-6" label="Checkbox · Radio (applied on submit)">
						<label data-check-label className="flex items-center gap-2 text-sc-sm">
							<Checkbox defaultChecked />
							Include environment
						</label>
						<label data-check-label className="flex items-center gap-2 text-sc-sm">
							<Checkbox indeterminate />
							Select all (some)
						</label>
						<label data-check-label className="flex items-center gap-2 text-sc-sm">
							<Checkbox disabled />
							Disabled
						</label>
						<label data-check-label className="flex items-center gap-2 text-sc-sm">
							<Radio defaultChecked name="styleguide-radio" />
							HEAD
						</label>
						<label data-check-label className="flex items-center gap-2 text-sc-sm">
							<Radio name="styleguide-radio" />
							Default branch
						</label>
					</Block>
					<Block className="grid grid-cols-3 gap-6" label="Slider">
						<Slider label="Volume" max={100} onChange={setVolume} step={5} value={volume} />
						<Slider label="Tokens" max={20_000} min={1000} onChange={() => {}} step={1000} value={12_000} />
						<Slider disabled label="Disabled" max={10} onChange={() => {}} value={3} />
					</Block>
					<Block className="grid grid-cols-3 gap-6" label="StepSlider (the thumb livelier the higher the step)">
						<StepSlider
							end={<IconButton icon={<Zap />} label="Fast mode" pressed pressedTone="accent" size="sm" />}
							label="Thinking level"
							onChange={setEffort}
							optionAttr="data-styleguide-step"
							options={["Auto", "Low", "Medium", "High", "XHigh", "Max", "Ultra", "Persistent"].map(name => ({
								value: name.toLowerCase(),
								label: name,
							}))}
							value={effort}
						/>
						<StepSlider
							label="Three steps"
							onChange={() => {}}
							optionAttr="data-styleguide-step"
							options={[
								{ value: "low", label: "Low" },
								{ value: "medium", label: "Medium" },
								{ value: "high", label: "High" },
							]}
							value="medium"
						/>
						<StepSlider
							disabled
							label="Disabled"
							onChange={() => {}}
							optionAttr="data-styleguide-step"
							options={[
								{ value: "off", label: "Off" },
								{ value: "on", label: "On" },
							]}
							value="on"
						/>
					</Block>
					<Block
						className="grid grid-cols-3 gap-6"
						label="SwitchTile (infoEnd: the (i) after the switch) · SettingInfo · AutoTitleButton · TextEditor"
					>
						<div className="grid grid-cols-2 gap-2" data-switch-grid>
							<SwitchTile
								checked={tiles.fast}
								description="Answers sooner on the same model, at a higher price."
								icon={<Zap />}
								label="Fast mode"
								onCheckedChange={fast => setTiles(s => ({ ...s, fast }))}
							/>
							<SwitchTile
								checked={tiles.voice}
								description="Reads each reply aloud as it arrives."
								icon={<Mic />}
								label="Read aloud"
								onCheckedChange={voice => setTiles(s => ({ ...s, voice }))}
							/>
							<SwitchTile
								checked={tiles.retry}
								description="Tries a failed request again after a short wait."
								icon={<RotateCw />}
								infoEnd
								label="Auto retry"
								onCheckedChange={retry => setTiles(s => ({ ...s, retry }))}
							/>
						</div>
						<div className="space-y-3">
							<div className="flex items-center gap-1.5 text-sc-md">
								Memory recall
								<SettingInfo text="Before each turn, the agent looks up what earlier sessions in this project learned and reads the pages that match." />
							</div>
							<Input
								aria-label="Session name"
								defaultValue="Fix the login redirect"
								trailing={<AutoTitleButton onClick={() => {}} pending={false} />}
							/>
						</div>
						<TextEditor ariaLabel="Notes" className="h-28" language="markdown" onChange={setNote} value={note} />
					</Block>
				</Section>

				<Section id="navigation" title="Navigation & lists">
					<div className="grid grid-cols-2 gap-10">
						<Block className="space-y-6" label="Tabs — underline · segmented">
							<Tabs
								activeId={tab}
								ariaLabel="Inspector"
								onChange={setTab}
								tabs={[
									{ id: "changes", label: "Changes", badge: 3 },
									{ id: "files", label: "Files" },
									{ id: "logs", label: "Logs" },
								]}
							/>
							<Tabs
								activeId={segment}
								ariaLabel="Mode"
								onChange={setSegment}
								tabs={[
									{ id: "plan", label: "Plan" },
									{ id: "goal", label: "Goal" },
								]}
								variant="segmented"
							/>
							<Tabs
								activeId={step}
								ariaLabel="Questions"
								className="w-64"
								onChange={setStep}
								tabs={[
									{
										id: "q0",
										label: "Deploy target",
										tooltip: "Deploy target · Where should this deploy?",
										leading: <Check aria-hidden className="size-3 text-(--sc-success)" />,
										trailing: <span className="sr-only">, answered</span>,
									},
									{ id: "q1", label: "Tests", tooltip: "Tests · Run the tests first?" },
									{ id: "q2", label: "Release notes", tooltip: "Release notes · Write them now?" },
									{ id: "q3", label: "Announce", tooltip: "Announce · Post in the team channel?" },
								]}
								variant="segmented"
							/>
						</Block>
						<Block
							className="space-y-6"
							label="Tabs — pills: closable (✕, Delete), vertical (one row on a phone)"
						>
							<PillTabsSample />
						</Block>
						<Block label="SortHeader (a table's sortable column)">
							<SortSample />
						</Block>
						<Block
							className="rounded-(--sc-radius-lg) bg-(--sc-surface-sidebar) p-2"
							label="ListRow (sidebar sessions)"
						>
							<ListRow
								actions={
									<>
										<IconButton icon={<Pencil />} label="Rename" size="sm" />
										<IconButton icon={<Trash2 />} label="Delete" size="sm" />
									</>
								}
								leading={<span className="size-2 rounded-full bg-(--sc-accent)" />}
								meta="2m"
								onClick={() => {}}
								selected
								title="Redesign the settings page"
							/>
							<ListRow
								leading={<span className="size-2 rounded-full bg-(--sc-success)" />}
								meta="1h"
								onClick={() => {}}
								title="Fix flaky e2e on Windows"
							/>
							<ListRow
								description="omp-gui · main"
								leading={<FolderGit2 />}
								meta={<Kbd shortcut="⌘1" />}
								onClick={() => {}}
								title="Bundle size investigation"
							/>
							<ListRow
								description="…the settings page groups each provider's accounts under its mark, and a signed-out account offers Connect beside its name…"
								descriptionLines={2}
								leading={<FileText />}
								onClick={() => {}}
								title="decisions/settings-layout.md"
							/>
							<ListRow disabled leading={<GitBranch />} meta="3d" onClick={() => {}} title="Archived worktree" />
							<ListRow
								accessibleName="row"
								leading={<GitPullRequest />}
								onClick={() => {}}
								secondary={
									<>
										<span className="shrink-0 tabular-nums">#128</span>
										<span className="min-w-0 truncate">octocat</span>
										<span className="min-w-0 flex-1 truncate font-mono">feature/settings-layout</span>
										<span className="shrink-0 tabular-nums text-(--sc-success)">+30</span>
										<span className="shrink-0">2h</span>
									</>
								}
								title="The project page loads every provider's accounts in one request instead of one per row"
								titleLines={2}
							/>
						</Block>
						<Block className="space-y-px" label="SwipeActions (swipe the row on a touch screen)">
							<SwipeActions
								trailing={[{ id: "archive", label: "Archive", icon: GitBranch, onSelect: () => {} }]}
							>
								<ListRow leading={<GitBranch />} onClick={() => {}} title="Swipe me left" />
							</SwipeActions>
						</Block>
						<Block className="space-y-px" label="ListRow size=sm (a side panel's list)">
							<ListRow
								disabled
								leading={<GitBranch />}
								meta="current"
								onClick={() => {}}
								selected
								size="sm"
								title="main"
							/>
							<ListRow leading={<GitBranch />} onClick={() => {}} size="sm" title="feature/settings" />
							<ListRow
								leading={<FileText />}
								meta="+4 −1"
								onClick={() => {}}
								secondary={<span className="min-w-0 truncate">src/renderer/components</span>}
								size="sm"
								title="ListRow.tsx"
							/>
						</Block>
						<Block className="space-y-3" label="FieldLabel · SegmentedChoice (a value, applied at once)">
							<div>
								<FieldLabel as="span" id="styleguide-approval-label">
									Tool approval
								</FieldLabel>
								<SegmentedChoice
									aria-labelledby="styleguide-approval-label"
									id="styleguide-approval"
									onChange={setApproval}
									optionAttr="data-styleguide-approval"
									options={[
										{ value: "ask", label: "Ask" },
										{ value: "remember", label: "Remember", name: "Ask and remember" },
										{ value: "full", label: "Full", name: "Full access" },
									]}
									value={approval}
								/>
							</div>
						</Block>
						<Block label="FieldShell (a group a label cannot point at: labelId, an announced error)">
							<FieldShell
								error="Pick at least two models to compare."
								label="Models"
								labelId="styleguide-models-label"
								noteId="styleguide-models-note"
							>
								<ul
									aria-describedby="styleguide-models-note"
									aria-labelledby="styleguide-models-label"
									className="flex flex-wrap gap-1.5"
								>
									<Chip as="li" onRemove={() => {}} removeLabel="Remove acme-opus-5">
										acme-opus-5
									</Chip>
								</ul>
							</FieldShell>
						</Block>
						<Block label="ChoiceCards (a value whose options need a hint)">
							<ChoiceCards
								aria-label="Scope"
								className="grid-cols-2"
								onChange={setScope}
								optionAttr="data-styleguide-scope"
								options={[
									{ value: "user", title: "Every project", hint: "Saved in your user config." },
									{ value: "project", title: "This project", hint: "Saved in the project's .omp folder." },
								]}
								value={scope}
							/>
						</Block>
						<Block label="ChoiceCards with previews">
							<ChoiceCards
								aria-label="Theme"
								className="grid-cols-3"
								options={[
									{
										value: "system",
										title: "System",
										preview: (
											<>
												<span className="w-1/2 bg-(--sc-surface-canvas)" />
												<span className="w-1/2 bg-(--sc-text)" />
											</>
										),
									},
									{
										value: "paper",
										title: "Paper",
										preview: <span className="w-full bg-(--sc-surface-sidebar)" />,
										tooltip: "Warm white, low glare",
									},
									{
										value: "night",
										title: "Night",
										preview: <span className="w-full bg-(--sc-text)" />,
									},
								]}
								onChange={setThemePick}
								optionAttr="data-styleguide-theme"
								value={themePick}
							/>
						</Block>
						<Block label="ChoiceList (a numbered answer: action, single, multi)">
							<ChoiceList
								choices={[
									{ key: "tests", label: "Run the tests", aside: <Badge variant="accent">Recommended</Badge> },
									{ key: "lint", label: "Run the linter", description: "Biome over the changed files." },
									{ key: "none", label: "Skip checks", tone: "danger" },
								]}
								mode="multi"
								onChoose={key =>
									setAnswers(current => {
										const next = new Set(current);
										if (next.has(key)) next.delete(key);
										else next.add(key);
										return next;
									})
								}
								selected={answers}
							/>
						</Block>
						<Block className="space-y-2" label="OptionGroup · OptionRow (a picker's rows) · LinkButton">
							<div aria-label="Branches" role="listbox">
								<OptionGroup count={2} icon={<GitBranch />} label="Local">
									<OptionRow active id="styleguide-option-0">
										<GitBranch aria-hidden className="size-(--sc-icon-sm) shrink-0 text-(--sc-text-muted)" />
										main
									</OptionRow>
									<OptionRow active={false} id="styleguide-option-1" size="xs">
										<GitBranch aria-hidden className="size-(--sc-icon-sm) shrink-0 text-(--sc-text-muted)" />
										feature/settings
									</OptionRow>
								</OptionGroup>
								<OptionGroup
									action={
										<Button className="ml-auto" size="sm" variant="ghost">
											Connect
										</Button>
									}
									label="origin"
								>
									<OptionRow active={false} id="styleguide-option-2" size="sm">
										<GitBranch aria-hidden className="size-(--sc-icon-sm) shrink-0 text-(--sc-text-muted)" />
										origin/main
									</OptionRow>
								</OptionGroup>
							</div>
							<p className="text-sc-sm text-(--sc-text-secondary)">
								The judge model needs a key from <LinkButton onClick={() => {}}>OpenRouter</LinkButton>.{" "}
								<LinkButton onClick={() => {}} tone="muted">
									Add a note
								</LinkButton>
							</p>
							<p className="font-mono text-sc-sm text-(--sc-text-muted)">
								Read{" "}
								<LinkButton onClick={() => {}} tone="inherit">
									src/renderer/styles/tokens.css
								</LinkButton>
							</p>
						</Block>
						<Block className="space-y-1" label="DisclosureButton (opens what is under it)">
							<DisclosureButton
								className="rounded-(--sc-radius-md) px-2 py-1.5 text-sc-sm hover:bg-(--sc-hover)"
								onToggle={() => setDisclosureOpen(open => !open)}
								open={disclosureOpen}
							>
								<span className="min-w-0 flex-1 truncate font-mono text-(--sc-text)">src/app.ts</span>
								<span className="shrink-0 text-sc-xs tabular-nums text-(--sc-success)">+12</span>
								<span className="shrink-0 text-sc-xs tabular-nums text-(--sc-danger)">−3</span>
							</DisclosureButton>
							<Collapse open={disclosureOpen}>
								<p className="pl-8 text-sc-sm text-(--sc-text-secondary)">The file's diff opens here.</p>
							</Collapse>
							<DisclosureButton
								chevron="end"
								className="rounded-(--sc-radius-md) px-2 py-1.5 text-sc-sm hover:bg-(--sc-hover)"
								onToggle={() => setDisclosureOpen(open => !open)}
								open={disclosureOpen}
							>
								<span className="min-w-0 flex-1 truncate text-(--sc-text)">Plan · 3 of 5 steps</span>
							</DisclosureButton>
							<DisclosureButton
								chevron="none"
								className="rounded-(--sc-radius-md) px-2 py-1.5 text-sc-sm text-(--sc-text-subtle)"
								disabled
								onToggle={() => {}}
								open={false}
							>
								Todo list cleared
							</DisclosureButton>
						</Block>
						<Block label="PanelSection (a side panel summary's section)">
							<PanelSection figure="2/3" label="Todos" name="sample-todos">
								<p className="text-sc-sm text-(--sc-text-secondary)">Rows go here</p>
							</PanelSection>
							<PanelSection end="done 41" figure={5} label="Items" name="sample-items">
								<p className="text-sc-sm text-(--sc-text-secondary)">Rows go here</p>
							</PanelSection>
						</Block>
						<Block className="space-y-3" label="SectionLabel (a group's label)">
							<SectionLabel
								action={
									<LinkButton onClick={() => {}} tone="muted">
										Clear
									</LinkButton>
								}
								count={4}
							>
								Projects
							</SectionLabel>
							<SectionLabel as="h4">Model roles</SectionLabel>
							<SectionLabel count={3} size="title">
								Models (a content page's section title)
							</SectionLabel>
						</Block>
						<Block label="TreeView">
							<TreeView
								expanded={treeOpen}
								nodes={SAMPLE_TREE}
								onExpandedChange={setTreeOpen}
								selectedId="app"
							/>
						</Block>
						<Block label="MasterDetail (list beside detail; one pane on a phone)">
							<Card className="flex h-40 overflow-hidden" padding="none">
								<MasterDetail
									detail={
										<p className="p-3 text-sc-sm text-(--sc-text-secondary)">
											{detailPick === "model"
												? "acme-opus-5 · thinking high"
												: "Tool approval · ask before edits"}
										</p>
									}
									label="Settings groups"
									list={
										<>
											<ListRow
												onClick={() => setDetailPick("model")}
												selected={detailPick === "model"}
												title="Model"
											/>
											<ListRow
												onClick={() => setDetailPick("behavior")}
												selected={detailPick === "behavior"}
												title="Behavior"
											/>
										</>
									}
									onBack={() => setDetailPick(null)}
									open={detailPick !== null}
								/>
							</Card>
						</Block>
						<Block label="PageLayout (a destination page)">
							<Card className="h-56 overflow-hidden" padding="none">
								<PageLayout
									actions={
										<Button icon={<Plus />} size="sm">
											New agent
										</Button>
									}
									title="Agents"
								>
									<p className="text-sc-sm text-(--sc-text-secondary)">The page's body scrolls here.</p>
								</PageLayout>
							</Card>
						</Block>
						<Block label="JumpToLatest · LangSwitcher">
							<Card className="relative flex h-28 items-start justify-end overflow-hidden" padding="sm">
								<LangSwitcher />
								<JumpToLatest className="bottom-3" pinned={false} />
							</Card>
						</Block>
					</div>
				</Section>

				<Section id="feedback" title="Status & feedback">
					<Block className="flex flex-wrap items-center gap-2" label="Badge">
						<Badge>12 files</Badge>
						<Badge variant="accent">Plan</Badge>
						<Badge dot pulse variant="success">
							Running
						</Badge>
						<Badge variant="warning">Needs approval</Badge>
						<Badge variant="error">Failed</Badge>
						<Badge variant="info">New</Badge>
						<Badge variant="muted">Draft</Badge>
						<Badge aria-hidden size="xs" variant="warning">
							<TriangleAlert />2
						</Badge>
						<span className="flex w-32">
							<Badge truncate variant="accent">
								Moved to the end of Steer
							</Badge>
						</span>
					</Block>
					<Block className="w-64 text-sc-sm" label="PathText">
						<PathText path="/Users/someone/projects/a-long-folder-name/node_modules/.bin/omp" />
					</Block>
					<Block className="w-64 text-sc-sm" label="SessionTitle">
						<SessionTitle parts={{ title: "Release prep", auto: "Fix the login redirect loop on Safari" }} />
					</Block>
					<Block className="grid grid-cols-2 gap-3" label="Banner">
						<Banner actions={<Button size="sm">Reconnect</Button>} title="omp disconnected" variant="danger">
							The agent process exited. Your session is saved.
						</Banner>
						<Banner onDismiss={() => {}} title="Update ready" variant="info">
							Momo 0.2.0 installs on restart.
						</Banner>
						<Banner variant="warning">omp 18.7 or newer is required. Run omp update.</Banner>
						<Banner onDismiss={() => {}} variant="success">
							Provider connected.
						</Banner>
						<Banner
							actions={
								<Button size="sm" variant="ghost">
									Check again
								</Button>
							}
							compact
							dismissLabel="Dismiss update failure"
							icon={<AlertCircle className="text-(--sc-warning)" />}
							onDismiss={() => {}}
							variant="neutral"
						>
							<span className="line-clamp-2">
								Couldn't download the update. The installed version keeps working.
							</span>
						</Banner>
						<Banner
							actions={
								<Button size="sm" variant="ghost">
									See details
								</Button>
							}
							compact
							icon={<BrandMark size={16} />}
							onDismiss={() => {}}
							variant="neutral"
						>
							<p className="py-0.5 break-keep">
								<span className="font-semibold text-(--sc-text)">Momo 0.3.0 is here.</span> Pictures in
								questions show before you answer.
							</p>
						</Banner>
					</Block>
					<Block className="grid grid-cols-2 items-start gap-3" label="Toast">
						<ToastCard message="Link copied to clipboard." onDismiss={() => {}} variant="success" />
						<ToastCard
							count={3}
							message="The provider rejected the request (401)."
							onDismiss={() => {}}
							title="Couldn't send"
							variant="error"
						/>
						<ToastCard message="Context compacted to 42%." variant="info" />
						<ToastCard message="Rate limited — retrying in 8s." title="Waiting" variant="warning" />
					</Block>
					<div className="grid grid-cols-3 gap-6">
						<Block className="flex items-center gap-4" label="Spinner">
							<Spinner size="sm" />
							<Spinner />
							<Spinner size="lg" />
							<Spinner label="Starting omp…" />
						</Block>
						<Block className="space-y-3" label="ProgressBar">
							<ProgressBar label="Context" value={0.42} />
							<ProgressBar label="Quota" value={0.81} />
							<ProgressBar label="Usage" value={0.94} />
							<ProgressBar ariaLabel="Download" tone="progress" value={0.42} />
							<ProgressBar ariaLabel="Updating omp" tone="progress" />
							<ProgressBar label="Steps" segments={STEP_SHARES} valueText="3 of 7" />
							<ProgressBar ariaLabel="Context by kind" segments={CONTEXT_SHARES} total={128_000} />
							<ProgressBar
								ariaLabel="Context 42%"
								ariaValueText="54k used, 74k left"
								segments={CONTEXT_SHARES}
								total={128_000}
								value={0.42}
							/>
							<ProgressBar
								animate={false}
								color="var(--sc-accent)"
								label="Input"
								labelCase="keep"
								labelClassName="w-14"
								value={0.36}
							/>
						</Block>
						<Block label="Tooltip (inline render)">
							<TooltipBubble content="Search sessions" shortcut="⌘K" />
						</Block>
					</div>
					<div className="grid grid-cols-3 gap-6" data-styleguide-wave4>
						<Block className="space-y-3" label="InlineNotice">
							<InlineNotice
								action={<Button size="sm">Retry</Button>}
								detail="ENOENT: no such file or directory, open '~/.omp/agent/sessions'"
								title="Couldn't load sessions."
								tone="danger"
							/>
							<InlineNotice title="Nothing matched this filter." tone="info" />
							<InlineNotice
								detail="exit code 1"
								output={"model not found: acme-opus-5\n  at bench (run.ts:12)\n  at main (run.ts:40)"}
								title="The benchmark failed."
								tone="danger"
							/>
						</Block>
						<Block className="space-y-3" label="Skeleton">
							<Skeleton className="h-4 w-2/3" />
							<SkeletonRows label="Loading sessions…" widths={[72, 54, 64]} />
						</Block>
						<Block className="flex items-center gap-3" label="CopyButton">
							<code className="font-mono text-sc-sm">omp update</code>
							<CopyButton label="Copy command" text="omp update" />
						</Block>
					</div>
					<div className="grid grid-cols-2 gap-6">
						<Block className="rounded-(--sc-radius-lg) border border-(--sc-line)" label="EmptyState — page">
							<EmptyState
								actions={
									<>
										<Button icon={<MessageSquarePlus />} variant="primary">
											New session
										</Button>
										<Button>Open project</Button>
									</>
								}
								description="Start a session to ask omp to read, plan or change code in this project."
								icon={<Bot />}
								title="No sessions yet"
							/>
						</Block>
						<Block className="rounded-(--sc-radius-lg) border border-(--sc-line)" label="EmptyState — panel (sm)">
							<EmptyState
								actions={<Button size="sm">Connect GitHub</Button>}
								description="Pull requests appear here once the repository has a GitHub remote."
								icon={<Inbox />}
								size="sm"
								title="No pull requests"
							/>
						</Block>
						<Block label="EmptyState — a list row (row)">
							<EmptyState
								actions={
									<Button icon={<Plus />} size="sm">
										Add a host
									</Button>
								}
								description="Hosts you add here open from the sidebar and the command palette."
								icon={<Inbox />}
								size="row"
								title="No SSH hosts yet"
							/>
						</Block>
					</div>
					<div className="grid grid-cols-3 gap-6">
						<Block className="space-y-2" label="StatusDot (a state as a dot and its word)">
							<div className="flex flex-wrap items-center gap-x-4 gap-y-2 text-sc-sm text-(--sc-text-secondary)">
								<StatusDot label="Online" tone="success" />
								<StatusDot label="Needs a look" tone="warning" />
								<StatusDot label="Offline" tone="danger" />
								<StatusDot label="Synced" tone="info" />
								<StatusDot label="Idle" tone="neutral" />
								<StatusDot label="Running" tone="working" />
							</div>
							<div className="flex items-center gap-2 text-sc-sm">
								<StatusDot label="Online" labelHidden size="md" tone="success" />
								Mac mini (the word is read aloud; the avatar's row names the device)
							</div>
							<div className="flex flex-wrap items-center gap-x-4 gap-y-2 text-sc-sm text-(--sc-text-secondary)">
								<StatusDot label="Queued" ring tone="info" />
								<span className="flex items-center gap-2">
									<StatusDot decorative tone="working" />
									The agent drives the page (the words say it)
								</span>
							</div>
						</Block>
						<Block className="space-y-2 text-sc-sm" label="Card — padding × surface">
							<Card padding="sm">sm · no surface</Card>
							<Card surface="1">md · surface 1</Card>
							<Card padding="lg" surface="2">
								lg · surface 2
							</Card>
							<Card padding="row" radius="lg" surface="elevated">
								row · lg · elevated
							</Card>
							<Card as="pre" className="font-mono text-sc-xs" padding="sm" surface="code">
								{"$ omp update\nup to date"}
							</Card>
							<Card as="button" className="w-full" onClick={() => {}} padding="row" radius="lg">
								A pressable card
							</Card>
						</Block>
						<Block className="space-y-2 text-sc-sm" label="TimeAgo · CostAmount · UsageGauges">
							<div className="flex items-center gap-3">
								<TimeAgo className="tabular-nums text-(--sc-text-muted)" iso={EIGHT_MINUTES_AGO} />
								<CostAmount className="tabular-nums" kinds={{ charged: 0.09, estimate: 0.18, unknown: 0 }} />
							</div>
							<UsageGauges limits={SAMPLE_LIMITS} resets />
						</Block>
					</div>
					<div className="grid grid-cols-3 gap-6">
						<Block className="space-y-3 text-sc-sm" label="LiveText · ParticleField · WorkingArc · SwapText">
							<div className="flex items-center gap-2">
								<WorkingArc state="turn" />
								<LiveText state="turn" text="Refactor the session store" />
							</div>
							<Card className="relative isolate overflow-hidden" padding="sm">
								<ParticleField
									field={{ flow: "flowing", periodMs: 14_000, count: 12, layers: 3, glow: 0.7, opacity: 0.32 }}
									seed="styleguide"
								/>
								Particles drift behind this box while its session works.
							</Card>
							<div className="flex items-center gap-2">
								<SwapText className="min-w-0 flex-1 truncate" scope="styleguide">
									{SWAP_TITLES[titleStep % SWAP_TITLES.length] ?? ""}
								</SwapText>
								<Button onClick={() => setTitleStep(step => step + 1)} size="sm">
									Next title
								</Button>
							</div>
						</Block>
						<Block className="space-y-3" label="AsyncSection (loading · error · empty)">
							<AsyncSection error={null} loading loadingLabel="Loading sessions…">
								{null}
							</AsyncSection>
							<AsyncSection error="connect ECONNREFUSED 127.0.0.1:4317" loading={false} onRetry={() => {}}>
								{null}
							</AsyncSection>
							<AsyncSection empty emptyLabel="No schedules yet." error={null} loading={false}>
								{null}
							</AsyncSection>
						</Block>
						<Block className="space-y-3" label="ErrorDetail · PanelErrorBoundary · RootErrorBoundary">
							<ErrorDetail error={new Error("EACCES: permission denied, open '~/.omp/agent/config.yml'")} />
							<div className="flex flex-wrap gap-2">
								<Button onClick={() => setCrash(c => ({ ...c, panel: !c.panel }))} size="sm">
									{crash.panel ? "Mend the panel" : "Break the panel"}
								</Button>
								<Button onClick={() => setCrash(c => ({ ...c, root: !c.root }))} size="sm">
									{crash.root ? "Mend the app" : "Break the app"}
								</Button>
							</div>
							<Card className="h-36 overflow-hidden" padding="none">
								<PanelErrorBoundary key={String(crash.panel)}>
									<CrashOnRender crash={crash.panel}>
										<p className="p-3 text-sc-sm text-(--sc-text-secondary)">A panel fed by wire data.</p>
									</CrashOnRender>
								</PanelErrorBoundary>
							</Card>
							{crash.root && (
								<Card className="h-80 overflow-hidden" padding="none">
									<RootErrorBoundary>
										<CrashOnRender crash>{null}</CrashOnRender>
									</RootErrorBoundary>
								</Card>
							)}
						</Block>
					</div>
					<div className="grid grid-cols-3 gap-6">
						<Block label="ZoomableImage">
							<ZoomableImage
								alt="Momo on a wide window"
								className="max-h-40 rounded-(--sc-radius-md)"
								src="./screenshots/wide.png"
							/>
						</Block>
						<Block label="PinchZoomArea (two fingers on a touch screen)">
							<Card className="h-40 overflow-hidden" padding="none">
								<PinchZoomArea className="h-full">
									<pre className="p-3 font-mono text-sc-xs text-(--sc-text-secondary)">
										{"export function resume(id: string) {\n\treturn omp.sessions.open(id);\n}"}
									</pre>
								</PinchZoomArea>
							</Card>
						</Block>
						<Block label="QrCode">
							<QrCode size={128} title="Pair this phone" value="https://example.com/pair#0000" />
						</Block>
					</div>
				</Section>

				<Section
					id="overlays"
					intro="Container policy: Dialog for short tasks and pickers, Sheet for contextual detail, Popover for quick anchored controls, Menu for action lists. Never stack overlays. Surfaces are shown inline; the buttons open the live components."
					title="Overlays"
				>
					<div className="flex flex-wrap gap-2">
						<Button onClick={() => setDialogOpen(true)}>Open dialog</Button>
						<Button onClick={() => setSheetOpen(true)}>Open sheet</Button>
						<Button onClick={() => setFormSheetOpen(true)}>Open sheet with Cancel (no ✕)</Button>
						<Button onClick={() => setPopoverOpen(open => !open)} ref={popoverAnchor}>
							Open popover
						</Button>
						<MenuButton items={menuItems} label="Open menu">
							Open menu
						</MenuButton>
						<Button onClick={() => setConfirmOpen(true)}>Open confirm</Button>
						<Button onClick={() => toast({ variant: "success", message: "Link copied to clipboard." })}>
							Show a toast
						</Button>
						<Tooltip content="Tooltips show after a short hover or on keyboard focus" shortcut="⌘/">
							<Button variant="ghost">Hover for tooltip</Button>
						</Tooltip>
						<HoverCard
							content={
								<div className="space-y-1">
									<div className="text-sc-xs text-(--sc-text-muted)">octo/app #42 · open</div>
									<div className="font-semibold">Show a card on a link's hover or keyboard focus</div>
								</div>
							}
						>
							<a className="self-center text-(--sc-accent) underline" href="#overlays">
								Hover or focus for a link card
							</a>
						</HoverCard>
					</div>
					<div className="grid grid-cols-[minmax(0,1.2fr)_minmax(0,1fr)] items-start gap-6 rounded-(--sc-radius-xl) bg-(--sc-surface-sidebar) p-6">
						<DialogSurface
							footer={
								<>
									<Button variant="ghost">Cancel</Button>
									<Button variant="danger">Delete</Button>
								</>
							}
							onClose={() => {}}
							title="Delete this session?"
						>
							<p className="text-sc-md text-(--sc-text-secondary)">
								“Redesign the settings page” and its 48 messages will be removed from this Mac. This can't be
								undone.
							</p>
						</DialogSurface>
						<div className="space-y-4">
							<MenuSurface>
								{menuItems.map((item, index) => (
									<div className={menuItemClasses(item, index === 0)} key={item.id}>
										<MenuItemView item={item} />
									</div>
								))}
							</MenuSurface>
							<PopoverSurface className="w-72">
								<div className="mb-2 text-sc-sm font-semibold">Run settings</div>
								<SwitchField checked label="Fast mode" onCheckedChange={() => {}} />
								<SwitchField checked={false} label="Auto-retry" onCheckedChange={() => {}} />
							</PopoverSurface>
							<SelectionActionsSample />
						</div>
					</div>
					<div className="h-80 overflow-hidden rounded-(--sc-radius-xl) border border-(--sc-line) bg-(--sc-overlay)">
						<div className="ml-auto h-full w-[420px]">
							<SheetSurface
								footer={<Button variant="primary">Commit</Button>}
								onClose={() => {}}
								title="Changes"
							>
								<ListRow
									leading={<BarChart3 />}
									meta="+30 −2"
									onClick={() => {}}
									title="src/renderer/styles/tokens.css"
								/>
								<ListRow
									leading={<BarChart3 />}
									meta="+10 −5"
									onClick={() => {}}
									title="src/renderer/lib/themes.ts"
								/>
							</SheetSurface>
						</div>
					</div>
				</Section>

				<Section
					id="a2ui"
					intro="The release summary uses Badge, Progress, Stat, Table, Chart, Code and Callout alongside Card, Tabs and Button. The report uses ImageCompare, KeyValue, Steps, Gallery, FileTree and Accordion."
					title="A2UI system components"
				>
					<div className="max-w-3xl" data-styleguide-a2ui>
						<A2uiSurface messages={A2UI_SHOWCASE} onAction={() => {}} />
					</div>
					<div className="mt-4 max-w-3xl" data-styleguide-a2ui-report>
						<A2uiSurface messages={A2UI_REPORT_SHOWCASE} />
					</div>
				</Section>
			</main>

			<Modal
				footer={
					<>
						<Button onClick={() => setDialogOpen(false)} variant="ghost">
							Cancel
						</Button>
						<Button onClick={() => setDialogOpen(false)} variant="primary">
							Rename
						</Button>
					</>
				}
				onClose={() => setDialogOpen(false)}
				open={dialogOpen}
				size="sm"
				title="Rename session"
			>
				<Input aria-label="Session name" defaultValue="Redesign the settings page" />
			</Modal>
			<Sheet onClose={() => setSheetOpen(false)} open={sheetOpen} title="Session">
				<ListRow meta="acme-opus-5" title="Model" />
				<ListRow meta="42%" title="Context" />
				<ListRow meta="$0.06" title="Cost" />
			</Sheet>
			<Sheet
				closeButton={false}
				footer={
					<>
						<Button onClick={() => setFormSheetOpen(false)} variant="ghost">
							Cancel
						</Button>
						<Button onClick={() => setFormSheetOpen(false)} variant="primary">
							Save
						</Button>
					</>
				}
				onClose={() => setFormSheetOpen(false)}
				open={formSheetOpen}
				placement="bottom"
				title="Rename session"
			>
				<Input aria-label="Session name" defaultValue="Redesign the settings page" />
			</Sheet>
			<Popover
				anchorRef={popoverAnchor}
				ariaLabel="Run settings"
				onClose={() => setPopoverOpen(false)}
				open={popoverOpen}
			>
				<div className="w-64">
					<SwitchField checked label="Fast mode" onCheckedChange={() => {}} />
					<SwitchField checked={false} label="Auto-retry" onCheckedChange={() => {}} />
				</div>
			</Popover>
			<ConfirmDialog
				confirmLabel="Delete"
				consequence={"This can't be undone."}
				onCancel={() => setConfirmOpen(false)}
				onConfirm={() => setConfirmOpen(false)}
				open={confirmOpen}
				title="Delete this session?"
			>
				“Redesign the settings page” and its 48 messages will be removed from this Mac.
			</ConfirmDialog>
			<ToastStack />
		</div>
	);
}
