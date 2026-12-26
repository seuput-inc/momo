import type { ReactNode } from "react";
import { cx } from "../../lib/format";

export interface PageLayoutProps {
	title: ReactNode;
	count?: number;
	meta?: ReactNode;
	/** Page-level actions, right-aligned in the header. */
	actions?: ReactNode;
	/** The page's Tabs (underline), rendered under the header. */
	tabs?: ReactNode;
	body?: "scroll" | "fill";
	/** A dashboard's width: header, tabs and body share a wider cap instead of the body's reading one. */
	wide?: boolean;
	/** Accessible name of the body when it is the active tab's panel (role="tabpanel"). */
	panelLabel?: string;
	className?: string;
	children: ReactNode;
}

// A phone's body has 16 px (mobile.css); its header lines up with it.
const GUTTER = "px-4 sm:px-6 min-[1280px]:px-10";
const WIDE = "w-full max-w-[120rem]";

export function PageBand({
	title,
	count,
	meta,
	actions,
}: Pick<PageLayoutProps, "title" | "count" | "meta" | "actions">) {
	return (
		<header className="omp-page-header shrink-0">
			<div className="flex h-11 min-w-0 items-center gap-2">
				<div className="flex min-w-0 flex-1 items-center gap-2">
					<h1 className="omp-page-title truncate text-sc-lg font-semibold tracking-(--sc-tracking-tight) text-(--sc-text)">
						{title}
					</h1>
					{count !== undefined && (
						<span className="rounded-full bg-(--sc-selected) px-1.5 text-sc-xs tabular-nums">{count}</span>
					)}
					{meta && <span className="truncate text-sc-xs text-(--sc-text-muted)">{meta}</span>}
				</div>
				{actions && <div className="flex shrink-0 items-center gap-2">{actions}</div>}
			</div>
		</header>
	);
}

export function PageLayout({
	title,
	count,
	meta,
	actions,
	tabs,
	body = "scroll",
	wide = false,
	panelLabel,
	className,
	children,
}: PageLayoutProps) {
	return (
		<div className={cx("flex min-h-0 flex-1 flex-col bg-(--sc-surface-canvas)", className)}>
			<div className={cx(GUTTER, wide && WIDE)}>
				<PageBand title={title} count={count} meta={meta} actions={actions} />
				{tabs && <div className="omp-page-tabs">{tabs}</div>}
			</div>
			<div
				aria-label={panelLabel}
				className={cx("min-h-0 flex-1", body === "scroll" ? "overflow-y-auto" : "flex flex-col")}
				role={panelLabel ? "tabpanel" : undefined}
			>
				{body === "scroll" ? (
					<div className={cx("omp-page-body", wide ? cx(WIDE, "py-3") : "w-full max-w-6xl py-6", GUTTER)}>
						{children}
					</div>
				) : (
					children
				)}
			</div>
		</div>
	);
}
