/** Use the installed omp's login picker rules. Versions with a listing date expose isLoginListed. */
export function availableLoginProviders<Provider extends { id: string; name: string; available: boolean }, Credentials>(
	oauth: {
		getOAuthProviders(): Provider[];
		isLoginListed?(provider: Provider, credentials?: Credentials): boolean;
	},
	credentials?: Credentials,
): Provider[] {
	return oauth
		.getOAuthProviders()
		.filter(provider => provider.available && (oauth.isLoginListed?.(provider, credentials) ?? true));
}
