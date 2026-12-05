import { createContext, type ReactNode, useContext, useId } from "react";
import { cx } from "../../lib/format";
import { useT } from "../../lib/i18n";
import { useFocusedHost } from "../../stores/remote";

type SettingsScope = "app" | "host" | "mixed";
const SettingsScopeContext = createContext<SettingsScope | null>(null);
export const SettingsScopeProvider = SettingsScopeContext.Provider;
const SettingsGroupContext = createContext(false);
export interface SettingsGroupProps {
	id?: string;
	/** Omit when the page header already names this content (the section's only group). */
	title?: ReactNode;
	badge?: ReactNode;
	groupId?: string;
	/** Trailing header controls (a Button sm, a refresh IconButton). */
	actions?: ReactNode;
	children: ReactNode;
	className?: string;
	scope?: SettingsScope;
	/** The group is a collection (devices, users, accounts): a nested one names it even with no description or actions. */
	list?: boolean;
}

export function SettingsGroup({
	id,
	title,
	badge,
	groupId,
	actions,
	children,
	className,
	scope: ownScope,
	list,
}: SettingsGroupProps) {
	const headingId = useId();
	const inheritedScope = useContext(SettingsScopeContext);
	const nested = useContext(SettingsGroupContext);
	const scope = ownScope ?? inheritedScope;
	const t = useT();
	// Whose settings a group holds only matters while the focused tab runs on a paired host.
	const host = useFocusedHost();
	// A nested group's title stays implicit over bare rows, but names a collection and the description and actions it
	// carries: they never float unlabeled.
	const showTitle = Boolean(title) && (!nested || Boolean(list || actions));
	return (
		<section
			aria-labelledby={showTitle ? headingId : undefined}
			className={cx("settings-section scroll-mt-4", nested && "settings-section-nested", className)}
			data-settings-group={groupId ?? ""}
			data-settings-actions={actions ? "" : undefined}
			id={id}
		>
			{(showTitle || badge || actions) && (
				<div className="mb-1.5 flex flex-wrap items-end gap-x-3 gap-y-1" data-settings-section-head>
					{/* Wide actions wrap under the text instead of squeezing it into a column. */}
					<div className="min-w-[min(100%,12rem)] flex-1">
						{(showTitle || badge) && (
							<div className="flex items-center gap-1.5">
								{showTitle && (
									<h3 className="text-sc-sm font-semibold text-(--sc-text)" id={headingId}>
										{title}
									</h3>
								)}
								{badge}
							</div>
						)}
						{host && ownScope && ownScope !== inheritedScope && !nested && (
							<p className="mt-0.5 text-sc-xs text-(--sc-text-muted)" data-settings-group-scope={scope}>
								{t(`settings.navGroup.${scope === "host" ? "agent" : scope === "mixed" ? "system" : "app"}`)}
							</p>
						)}
					</div>
					{/* Two buttons wider than a narrow column wrap onto their own lines. */}
					{actions && <div className="flex max-w-full flex-wrap items-center gap-2">{actions}</div>}
				</div>
			)}
			<div className="settings-section-body">
				<SettingsScopeProvider value={scope}>
					<SettingsGroupContext.Provider value={true}>{children}</SettingsGroupContext.Provider>
				</SettingsScopeProvider>
			</div>
		</section>
	);
}
