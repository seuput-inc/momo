/**
 * Setup helpers only needed inside the lazy Bot Connectors UI, kept out of `shared/bot-connectors.ts` so the phone's
 * first-screen inbox badge does not load Slack manifest generation or handle formatting.
 */

/** The handle a bot is asked by in GitHub and Linear text (`bot:<handle>`): its name, lowercase, a-z 0-9 and `-`. */
export function botHandle(name: string): string {
	const handle = name
		.normalize("NFKD")
		.toLowerCase()
		.replace(/[^a-z0-9]+/g, "-")
		.replace(/^-+|-+$/g, "")
		.slice(0, 40)
		.replace(/-+$/, "");
	return handle || "bot";
}

/**
 * What a bot's GitHub connector reads: new issues and pull requests, and comments on either (a pull request's
 * conversation included), each asking only when it says `bot:<handle>` (Orca `bot-github-copy.ts:58`).
 */
export const GITHUB_ASK_EVENTS = ["issue", "pull_request", "comment"] as const;

/**
 * The manifest of a bot's Slack app (paste it at api.slack.com/apps › Create New App › From a manifest): a bot user
 * named after the bot that hears mentions and direct messages and posts replies, over Socket Mode. To have Slack call
 * a request URL instead (the person's own tunnel to this computer's `/hooks/<id>`), they turn Socket Mode off and set
 * that URL under Event Subscriptions after the connector is saved, once its signing secret lets the URL check through.
 * `channels:read` and `groups:read` let a thread chat ask whether its channel is a Slack Connect one before it posts.
 */
export function slackManifest(name: string): string {
	const display = name.trim().slice(0, 35) || "Bot";
	const manifest = {
		display_information: {
			name: display,
			description: `${display}, a bot that runs on its owner's computer in Momo.`.slice(0, 140),
		},
		features: {
			app_home: { messages_tab_enabled: true, messages_tab_read_only_enabled: false },
			bot_user: { display_name: display, always_online: true },
		},
		oauth_config: {
			scopes: {
				bot: [
					"app_mentions:read",
					"channels:read",
					"chat:write",
					"groups:read",
					"im:history",
					"im:read",
					"im:write",
				],
			},
		},
		settings: {
			event_subscriptions: { bot_events: ["app_mention", "message.im"] },
			interactivity: { is_enabled: false },
			org_deploy_enabled: false,
			socket_mode_enabled: true,
			token_rotation_enabled: false,
		},
	};
	return JSON.stringify(manifest, null, 2);
}
