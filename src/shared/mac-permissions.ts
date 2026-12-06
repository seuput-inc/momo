// Only these two grants are needed by a computer-use step and requested automatically at launch.
export const COMPUTER_USE_PERMISSIONS = ["accessibility", "screen"] as const;
export const MAC_PERMISSIONS = [
	...COMPUTER_USE_PERMISSIONS,
	"full_disk_access",
	"files_and_folders",
	"automation",
	"notifications",
	"microphone",
] as const;
export type MacPermission = (typeof MAC_PERMISSIONS)[number];
/** A null field needs checking in System Settings. A null response means the target does not run macOS. */
export type MacPermissionStatus = Readonly<Record<MacPermission, boolean | null>>;

export function isMacPermission(value: unknown): value is MacPermission {
	return typeof value === "string" && (MAC_PERMISSIONS as readonly string[]).includes(value);
}

export function canRequestMacPermission(permission: MacPermission): boolean {
	return (
		permission === "accessibility" ||
		permission === "screen" ||
		permission === "notifications" ||
		permission === "microphone"
	);
}
