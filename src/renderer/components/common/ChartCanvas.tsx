/** Shared by Insights and A2UI. Import directly so Chart.js stays off the first screen.
 * Give the canvas a positioned parent with a height and pass the chart's accessible title. */
import {
	ArcElement,
	BarController,
	BarElement,
	CategoryScale,
	Chart,
	type ChartData,
	type ChartOptions,
	DoughnutController,
	Filler,
	Legend,
	LinearScale,
	LineController,
	LineElement,
	PieController,
	PointElement,
	Tooltip,
} from "chart.js";
import { useEffect, useRef } from "react";

Chart.register(
	BarController,
	LineController,
	PieController,
	DoughnutController,
	CategoryScale,
	LinearScale,
	PointElement,
	LineElement,
	BarElement,
	ArcElement,
	Filler,
	Tooltip,
	Legend,
);

type Kind = "bar" | "line" | "doughnut" | "pie";
type Values = (number | null)[];

export interface ChartCanvasProps {
	title: string;
	type: Kind;
	data: ChartData<Kind, Values, string>;
	options: ChartOptions<Kind>;
}

export function ChartCanvas({ title, type, data, options }: ChartCanvasProps) {
	const canvas = useRef<HTMLCanvasElement>(null);
	const chart = useRef<Chart<Kind, Values, string> | null>(null);
	useEffect(() => {
		const current = chart.current;
		if (!canvas.current) return;
		if (!current || !("type" in current.config) || current.config.type !== type) {
			current?.destroy();
			chart.current = new Chart<Kind, Values, string>(canvas.current, {
				type,
				data: { ...data, datasets: data.datasets.map(series => ({ ...series })) },
				options: { ...options },
			});
			return;
		}
		// Chart.js attaches animation and legend state to the dataset object. Reuse each
		// at most once, even if a card has two series with the same label.
		const available = current.data.datasets.slice();
		current.data.labels = data.labels;
		current.data.datasets = data.datasets.map(series => {
			const index = available.findIndex(old => old.label === series.label);
			return index < 0 ? { ...series } : Object.assign(available.splice(index, 1)[0], series);
		});
		current.options = { ...options };
		current.update();
	}, [type, data, options]);
	useEffect(
		() => () => {
			chart.current?.destroy();
			chart.current = null;
		},
		[],
	);
	return <canvas aria-label={title} height={150} ref={canvas} role="img" width={300} />;
}
