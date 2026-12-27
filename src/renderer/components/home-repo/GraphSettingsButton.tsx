/** The graph's one settings popover: how strongly the pages push and pull, and what is drawn. */
import { SlidersHorizontal } from "lucide-react";
import { useRef, useState } from "react";
import { useHomeWords } from "../../locales/home-repo";
import { Button, IconButton, Popover, Slider, SwitchField } from "../common";
import { FORCE_RANGE, GRAPH_DEFAULTS, type GraphSettings, LABEL_RANGE } from "./graph-settings";

export function GraphSettingsButton({
	settings,
	minimap,
	local,
	onChange,
}: {
	settings: GraphSettings;
	/** Whether the minimap shows now, chosen or by the graph's size. */
	minimap: boolean;
	/** Around one page every page is linked: there is nothing to hide. */
	local: boolean;
	onChange: (change: Partial<GraphSettings>) => void;
}) {
	const words = useHomeWords();
	const anchor = useRef<HTMLButtonElement>(null);
	const [open, setOpen] = useState(false);
	const toggle = (label: string, checked: boolean, change: (on: boolean) => Partial<GraphSettings>, attrs = {}) => (
		<SwitchField checked={checked} label={label} onCheckedChange={on => onChange(change(on))} size="sm" {...attrs} />
	);
	return (
		<>
			<IconButton
				aria-expanded={open}
				aria-haspopup="dialog"
				data-graph-settings
				icon={<SlidersHorizontal />}
				label={words.graphSettings}
				onClick={() => setOpen(!open)}
				ref={anchor}
				size="sm"
			/>
			<Popover
				anchorRef={anchor}
				ariaLabel={words.graphSettings}
				className="w-60 [--sc-floating-mix:100%]"
				onClose={() => setOpen(false)}
				open={open}
				placement="bottom-end"
			>
				<div className="flex flex-col gap-2.5" data-graph-settings-panel>
					<Slider
						{...FORCE_RANGE}
						disabled={settings.layout !== "force"}
						label={words.repulsion}
						onChange={repulsion => onChange({ repulsion })}
						value={settings.repulsion}
					/>
					<Slider
						{...FORCE_RANGE}
						label={words.linkDistance}
						onChange={distance => onChange({ distance })}
						value={settings.distance}
					/>
					<Slider
						{...LABEL_RANGE}
						label={words.labelDensity}
						onChange={labels => onChange({ labels })}
						value={settings.labels}
					/>
					<div className="flex flex-col border-t border-(--sc-line) pt-1.5 [&>*]:-mx-2">
						{toggle(words.arrows, settings.arrows, arrows => ({ arrows }))}
						{!local &&
							toggle(words.orphans, settings.orphans, orphans => ({ orphans }), { "data-graph-orphans": "" })}
						{toggle(words.missing, settings.missing, missing => ({ missing }), { "data-graph-missing": "" })}
						{toggle(words.minimap, minimap, on => ({ minimap: on }))}
					</div>
					<Button
						className="self-end"
						onClick={() => onChange({ ...GRAPH_DEFAULTS, layout: settings.layout })}
						size="sm"
						variant="ghost"
					>
						{words.resetGraph}
					</Button>
				</div>
			</Popover>
		</>
	);
}
