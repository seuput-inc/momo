/** A2UI's containers on the kit: Row, Column, List, Card, Tabs, Modal, Divider (docs/design/a2ui.md §2 table). */

import "./layout.css";
import { useState } from "react";
import { Button, Card, Modal, Tabs } from "../../../components/common";
import { cx } from "../../format";
import { useT } from "../../i18n";
import { NodeView } from "./NodeView";
import { isNode, ModalCloseContext, readText, type ViewProps } from "./props";

/** A List draws at most this many children (§4 Bounded; the bridge refuses more). */
const LIST_MAX = 200;

const JUSTIFY: Record<string, string> = {
	start: "justify-start",
	center: "justify-center",
	end: "justify-end",
	spaceBetween: "justify-between",
	spaceAround: "justify-around",
	spaceEvenly: "justify-evenly",
	stretch: "justify-stretch",
};
const ALIGN: Record<string, string> = {
	start: "items-start",
	center: "items-center",
	end: "items-end",
	stretch: "items-stretch",
};

function children(props: Record<string, unknown>) {
	return Array.isArray(props.children) ? props.children.filter(isNode) : [];
}

function flexClasses(props: Record<string, unknown>, row: boolean): string {
	return cx(
		"flex min-w-0 gap-2",
		row ? "flex-row flex-wrap" : "flex-col",
		JUSTIFY[String(props.justify)],
		ALIGN[String(props.align)] ?? (row ? "items-center" : "items-stretch"),
	);
}

export function RowView({ props }: ViewProps) {
	return (
		<div
			className={cx(flexClasses(props, true), !props.align && "[&>[data-a2ui-block]]:self-stretch")}
			data-a2ui-row=""
		>
			{children(props).map(child => (
				<NodeView key={child.instanceId} node={child} inRow />
			))}
		</div>
	);
}

export function ColumnView({ props }: ViewProps) {
	// Non-stretched children size to their contents. Keep even a nested table's
	// horizontal scroll inside the column.
	return (
		<div className={cx(flexClasses(props, false), "*:max-w-full")}>
			{children(props).map(child => (
				<NodeView key={child.instanceId} node={child} />
			))}
		</div>
	);
}

export function ListView({ props }: ViewProps) {
	const row = props.direction === "horizontal";
	return (
		<div className={flexClasses(props, row)} role="list">
			{children(props)
				.slice(0, LIST_MAX)
				.map(child => (
					<div className="min-w-0" key={child.instanceId} role="listitem">
						<NodeView node={child} />
					</div>
				))}
		</div>
	);
}

export function CardView({ node, props }: ViewProps) {
	const child = isNode(props.child) ? <NodeView node={props.child} /> : null;
	// The surface already groups its contents. Keep frames for items inside it.
	if (node.componentId === "root") return child;
	return (
		<Card className="min-w-0 p-2" padding="none">
			{child}
		</Card>
	);
}

export function DividerView({ props }: ViewProps) {
	return props.axis === "vertical" ? (
		<div aria-hidden className="w-px self-stretch bg-(--sc-line)" />
	) : (
		<hr className="w-full border-0 border-t border-(--sc-line)" />
	);
}

export function TabsView({ props }: ViewProps) {
	const t = useT();
	const [active, setActive] = useState(0);
	const tabs: Record<string, unknown>[] = Array.isArray(props.tabs) ? props.tabs : [];
	const last = Math.max(0, tabs.length - 1);
	if (active > last) setActive(last);
	const shown = tabs[active];
	return (
		<div className="flex min-w-0 flex-col gap-2">
			<Tabs
				activeId={String(active)}
				ariaLabel={t("a2ui.tabs")}
				onChange={id => setActive(Number(id))}
				tabs={tabs.map((tab, index) => ({ id: String(index), label: readText(tab.title) }))}
				variant="underline"
			/>
			<div aria-label={readText(shown?.title)} className="min-w-0" role="tabpanel">
				{isNode(shown?.child) ? <NodeView key={shown.child.instanceId} node={shown.child} /> : null}
			</div>
		</div>
	);
}

/** The trigger opens the content in a kit dialog; a trigger Button's own action is that opening. */
export function ModalView({ props }: ViewProps) {
	const t = useT();
	const [open, setOpen] = useState(false);
	return (
		<>
			<Button data-a2ui-action className="self-start" onClick={() => setOpen(true)} variant="secondary" wrap>
				{isNode(props.trigger) ? <NodeView inline node={props.trigger} /> : t("a2ui.open")}
			</Button>
			<Modal ariaLabel={t("a2ui.dialog")} onClose={() => setOpen(false)} open={open}>
				<ModalCloseContext.Provider value={() => setOpen(false)}>
					{isNode(props.content) ? <NodeView node={props.content} /> : null}
				</ModalCloseContext.Provider>
			</Modal>
		</>
	);
}
