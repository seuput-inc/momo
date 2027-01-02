/**
 * One A2UI node drawn by the catalog's view of its type (docs/design/a2ui.md §2). A type the catalog does not draw is
 * one muted line naming it, never an element by that name (§4 rule 1); a child that has not arrived yet (a streaming
 * surface draws from its root) is a skeleton line in its place.
 */

import type { ComponentNode } from "@a2ui/web_core";
import { type ComponentType, useContext } from "react";
import { Skeleton } from "../../../components/common";
import { SessionRuntimeProvider } from "../../../stores/session-runtime-context";
import { useT } from "../../i18n";
import { ImageRuntime } from "../image-runtime";
import { useSignal } from "../use-signal";
import { ChartView } from "./Chart";
import { IconView, ImageView, TextView } from "./content";
import { BadgeView, CalloutView, CodeView, ProgressView, StatView, TableView } from "./display";
import { GalleryView } from "./Gallery";
import { ImageCompareView } from "./ImageCompare";
import { ButtonView, CheckBoxView, ChoicePickerView, DateTimeInputView, SliderView, TextFieldView } from "./inputs";
import { CardView, ColumnView, DividerView, ListView, ModalView, RowView, TabsView } from "./layout";
import { Model3DView } from "./Model3D";
import { AccordionView, FileTreeView, KeyValueView, StepsView } from "./outline";
import type { ViewProps } from "./props";
import { DiagramView, FileView, MediaView, RichDiffView } from "./rich";

type View = ComponentType<ViewProps & { inline?: boolean }>;

/** Every component of a2ui-catalog.json; `catalog.test.ts` pins that the two name the same set. */
export const A2UI_VIEWS: Record<string, View> = {
	Text: TextView,
	Image: ImageView,
	Icon: IconView,
	Row: RowView,
	Column: ColumnView,
	List: ListView,
	Card: CardView,
	Tabs: TabsView,
	Modal: ModalView,
	Divider: DividerView,
	Button: ButtonView,
	TextField: TextFieldView,
	CheckBox: CheckBoxView,
	ChoicePicker: ChoicePickerView,
	Slider: SliderView,
	DateTimeInput: DateTimeInputView,
	Chart: ChartView,
	Diagram: DiagramView,
	Media: MediaView,
	File: FileView,
	Diff: RichDiffView,
	Badge: BadgeView,
	Progress: ProgressView,
	Stat: StatView,
	Table: TableView,
	Code: CodeView,
	Callout: CalloutView,
	Model3D: Model3DView,
	ImageCompare: ImageCompareView,
	Gallery: GalleryView,
	Accordion: AccordionView,
	KeyValue: KeyValueView,
	Steps: StepsView,
	FileTree: FileTreeView,
};

// Size each child when its own props resolve. A streaming placeholder or a changed Image variant
// can update without its parent Row rendering again.
const ROW_BLOCKS = new Set([
	"Stat",
	"Model3D",
	"Card",
	"Callout",
	"Chart",
	"Table",
	"Diagram",
	"Media",
	"File",
	"Diff",
	"ImageCompare",
	"Gallery",
	"Accordion",
	"KeyValue",
	"Steps",
	"FileTree",
]);

function isRowBlock(type: string, variant: unknown): boolean {
	if (type === "Image") return variant !== "icon" && variant !== "avatar" && variant !== "smallFeature";
	return ROW_BLOCKS.has(type);
}

/** `inline`: inside a button or a dialog trigger, where a Text is the label's words and a Button its label. */
export function NodeView({ node, inline, inRow }: { node: ComponentNode; inline?: boolean; inRow?: boolean }) {
	const t = useT();
	const images = useContext(ImageRuntime);
	const props = useSignal(node.props);
	if (node.state === "pending") return <Skeleton className="h-5 w-full" />;
	if (node.state === "cyclic") return null;
	const View = node.state === "resolved" && Object.hasOwn(A2UI_VIEWS, node.type) ? A2UI_VIEWS[node.type] : undefined;
	if (!View) {
		return (
			<p className="text-sc-sm text-(--sc-text-muted)" data-a2ui-unsupported>
				{t("a2ui.unsupported", { type: node.type })}
			</p>
		);
	}
	const weight = typeof props.weight === "number" && props.weight > 0 ? props.weight : undefined;
	const content = <View inline={inline} node={node} props={props} />;
	const view =
		images && (node.type === "Image" || node.type === "Gallery" || node.type === "ImageCompare") ? (
			<SessionRuntimeProvider runtime={images}>{content}</SessionRuntimeProvider>
		) : (
			content
		);
	// A weighted meter needs the row's wrap threshold. A zero basis alone can leave
	// less room than the percentage when the image beside it grows.
	if (inRow && (isRowBlock(node.type, props.variant) || (node.type === "Progress" && weight))) {
		return (
			<div data-a2ui-block={node.type} style={{ flexGrow: weight }}>
				{view}
			</div>
		);
	}
	return weight ? <div style={{ flex: `${weight} 1 0`, minWidth: 0 }}>{view}</div> : view;
}
