import type { Bot } from "../../../shared/bots";
import type { BotHomeBackgroundTask } from "../../hooks/use-bot-home";
import { formatElapsed } from "../../lib/format";
import { useT } from "../../lib/i18n";
import { useNowTick } from "../../lib/now-tick";
import { PanelSection, WorkingArc } from "../common";
import { BotAvatar } from "./BotAvatar";
import { botPageKey } from "./bot-page";

function BackgroundElapsed({ since }: { since: number }) {
	const now = useNowTick(true);
	return <span data-inspector-background-elapsed>{formatElapsed(Math.max(0, now - since))}</span>;
}

/**
 * Live background tasks (async terminals, background tasks, running/watching schedules) from `botHome` (#159).
 * Hidden completely when nothing is running in the background.
 */
export function BackgroundTasks({ tasks }: { tasks: readonly (BotHomeBackgroundTask & { bot?: Bot })[] }) {
	const t = useT();
	if (tasks.length === 0) return null;
	return (
		<PanelSection
			className={tasks[0].bot ? "-mx-4 py-1.5!" : undefined}
			figure={tasks.length}
			label={t("bots.inspector.background")}
			name="background"
		>
			<ul className="-mx-2 flex flex-col" data-inspector-background>
				{tasks.map(task => (
					<li
						className="flex min-h-7 min-w-0 items-center gap-2 rounded-(--sc-radius-sm) px-2 py-1"
						data-inspector-background-kind={task.kind}
						data-inspector-background-task={task.id}
						key={task.bot ? `${botPageKey(task.bot.id, task.bot.device)}:${task.id}` : task.id}
					>
						<span className="flex w-3.5 shrink-0 items-center justify-center text-sc-sm">
							<WorkingArc state="background" />
						</span>
						{task.bot && (
							<span className="flex max-w-1/3 shrink-0 items-center gap-1 text-sc-xs text-(--sc-text-muted)">
								<BotAvatar bot={task.bot} size={16} working />
								<span className="truncate" title={task.bot.name}>
									{task.bot.name}
								</span>
							</span>
						)}
						<span className="min-w-0 flex-1 truncate text-sc-sm text-(--sc-text)" title={task.title}>
							{task.title}
						</span>
						{task.startedAtMs !== undefined && (
							<span className="shrink-0 text-sc-xs text-(--sc-text-subtle) tabular-nums">
								<BackgroundElapsed since={task.startedAtMs} />
							</span>
						)}
					</li>
				))}
			</ul>
		</PanelSection>
	);
}
