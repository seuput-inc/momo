import { renderToStaticMarkup } from "react-dom/server";
import { expect, it, vi } from "vitest";
import { I18nProvider } from "../../../lib/i18n";
import { type ProviderLogin, ProviderLoginPanel } from "./ProviderLogin";

it.each([
	["google-ai-ultra", "HTTP 400: invalid_grant"],
	["google-ai-ultra", "Network error while requesting a refresh token"],
	["google-ai-ultra", "Google did not return an ID token"],
	["google", "Google did not return a refresh token"],
])("keeps the original %s sign-in error for %s", (providerId, error) => {
	const login: ProviderLogin = {
		state: { providerId, running: false, error, since: 0, link: null, prompt: null, progress: null, resumed: false },
		busy: false,
		start: vi.fn(),
		submit: vi.fn(),
		cancel: vi.fn(),
	};
	const html = renderToStaticMarkup(
		<I18nProvider>
			<ProviderLoginPanel login={login} providerName="Gemini" onRetry={vi.fn()} />
		</I18nProvider>,
	);
	expect(html).toContain(error);
});
