let profile: { userData: string; version: string } | undefined;

export function configureScriptProfile(userData: string, version: string): void {
	profile = { userData, version };
}

export function scriptProfile() {
	if (!profile) throw new Error("Configure a temporary profile before logging");
	return profile;
}
