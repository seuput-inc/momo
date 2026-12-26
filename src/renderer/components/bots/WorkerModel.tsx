import type { BotWorkerLive } from "../../../shared/bots";
import { useT } from "../../lib/i18n";
import { Tooltip } from "../common";
import { ChatModelLabel, ModelSpeedIcon, speedNameKey } from "../settings/ModelLabel";
import { modelRefOf } from "../settings/providers/provider-marks";

/** The serving tier follows the model name even when that name has to shrink. */
export function WorkerModel({ model, speed }: Pick<BotWorkerLive, "model" | "speed">) {
	const t = useT();
	const ref = modelRefOf(model ?? "");
	if (!ref.id) return null;
	const priority = speed === "standard" ? undefined : speed;
	const label = priority && t(speedNameKey(priority));
	return (
		<span className="flex min-w-0 items-center gap-0.5 whitespace-nowrap">
			<ChatModelLabel {...ref} />
			{priority && (
				<Tooltip content={label} describe={false}>
					<span className="relative z-(--sc-z-raised) inline-flex shrink-0" role="img" aria-label={label}>
						<ModelSpeedIcon speed={priority} />
					</span>
				</Tooltip>
			)}
		</span>
	);
}
