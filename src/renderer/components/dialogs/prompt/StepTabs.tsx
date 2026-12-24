/** The step strip of a card that asks several questions one at a time: a tab each, ✓ once it has an answer. */
import { Check } from "lucide-react";
import { useT } from "../../../lib/i18n";
import { type TabChangeVia, Tabs } from "../../common";

export interface StepTab {
	/** The step's name on the strip; its number when it has none. */
	label?: string;
	tooltip: string;
	answered: boolean;
}

export function StepTabs({
	steps,
	step,
	onStep,
	className,
}: {
	steps: readonly StepTab[];
	step: number;
	onStep: (step: number, via: TabChangeVia) => void;
	className?: string;
}) {
	const t = useT();
	return (
		<Tabs
			activeId={String(step)}
			ariaLabel={t("extDialog.ask.steps")}
			className={className}
			data-ask-steps=""
			onChange={(id, via) => onStep(Number(id), via)}
			tabs={steps.map(({ label, tooltip, answered }, index) => ({
				id: String(index),
				label: label || String(index + 1),
				tooltip,
				attrs: { "data-ask-step": index },
				leading: answered ? <Check aria-hidden className="size-(--sc-icon-sm) text-(--sc-success)" /> : undefined,
				trailing: answered ? <span className="sr-only">{`, ${t("extDialog.ask.stepAnswered")}`}</span> : undefined,
			}))}
			variant="segmented"
		/>
	);
}
