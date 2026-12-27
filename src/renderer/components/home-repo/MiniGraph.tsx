/** The small graph in the info pane: the open document in the middle, the pages one link away around it. */
import { ChevronDown, ChevronRight, Maximize2 } from "lucide-react";
import { useMemo, useState } from "react";
import type { HomeEdge, HomeNode } from "../../../shared/home-repo";
import { cx } from "../../lib/format";
import { fill, useHomeWords } from "../../locales/home-repo";
import { IconButton, LinkButton, PanelSection } from "../common";
import { miniGraph, neighboursOf } from "./mini-graph";
import { useReadingPlace } from "./reading-place";

export function MiniGraph({
	path,
	nodes,
	links,
	backlinks,
	onOpen,
	onMissing,
	onGraph,
}: {
	path: string;
	nodes: readonly HomeNode[];
	links: readonly HomeEdge[];
	backlinks: readonly HomeEdge[];
	onOpen: (path: string) => void;
	onMissing?: (name: string) => void;
	onGraph?: () => void;
}) {
	const words = useHomeWords();
	const open = useReadingPlace(state => state.graph);
	const graph = useMemo(() => miniGraph(neighboursOf(path, nodes, links, backlinks)), [path, nodes, links, backlinks]);
	/** The neighbour under the pointer or the focus: its line lights up. */
	const [near, setNear] = useState<string | null>(null);
	if (graph.total === 0) return null;
	return (
		<PanelSection
			className="px-1.5 pt-2 pb-1.5"
			end={
				<>
					{onGraph && <IconButton icon={<Maximize2 />} label={words.localGraph} onClick={onGraph} size="inline" />}
					<IconButton
						aria-expanded={open}
						data-home-mini-toggle
						icon={open ? <ChevronDown /> : <ChevronRight />}
						label={open ? words.hideMiniGraph : words.showMiniGraph}
						onClick={() => useReadingPlace.getState().setLayout({ graph: !open })}
						size="inline"
					/>
				</>
			}
			figure={graph.total}
			label={words.neighbours}
			name="home-mini-graph"
		>
			{open && (
				<div className="omp-home-mini" data-home-mini-graph style={{ height: graph.height }}>
					<svg aria-hidden="true" className="absolute inset-0 size-full">
						{graph.neighbours.map(({ id, x, y, path: target, replaced }) => (
							<line
								data-missing={target === null || undefined}
								data-near={near === id || undefined}
								data-replaced={replaced || undefined}
								key={id}
								x1="50%"
								x2={`${x * 100}%`}
								y1={graph.centre}
								y2={y}
							/>
						))}
						<circle className="omp-home-mini-centre" cx="50%" cy={graph.centre} r="6" />
						{graph.neighbours.map(({ id, x, y, path: target, replaced }) => (
							<circle
								cx={`${x * 100}%`}
								cy={y}
								data-missing={target === null || undefined}
								data-near={near === id || undefined}
								data-replaced={replaced || undefined}
								key={id}
								r="4"
							/>
						))}
					</svg>
					{graph.neighbours.map(({ id, x, y, path: target, title, in: into, out }) => {
						const way =
							target === null
								? words.missing
								: into && out
									? words.bothWays
									: out
										? words.linked
										: words.backlink;
						const inert = target === null && !onMissing;
						return (
							<LinkButton
								aria-label={`${title}, ${way}`}
								className={cx("omp-home-mini-node", target === null && "italic")}
								data-above={y < graph.centre - 8 || undefined}
								data-home-neighbour={target ?? ""}
								disabled={inert}
								key={id}
								onBlur={() => setNear(null)}
								onClick={() => (target ? onOpen(target) : onMissing?.(title))}
								onFocus={() => setNear(id)}
								onPointerEnter={() => setNear(id)}
								onPointerLeave={() => setNear(null)}
								style={{ left: `${x * 100}%`, top: y }}
								title={title}
								tone="muted"
							>
								{title}
							</LinkButton>
						);
					})}
					{graph.more > 0 && (
						<span className="absolute right-1 bottom-0 text-sc-2xs text-(--sc-text-muted)">
							{fill(words.moreNeighbours, { n: graph.more })}
						</span>
					)}
				</div>
			)}
		</PanelSection>
	);
}
