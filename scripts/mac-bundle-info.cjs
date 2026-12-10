/**
 * What the macOS bundle of the shell is made of, in one place: `scripts/package-mac.ts` writes it and
 * `scripts/after-pack.cjs` holds the finished bundle to it (CommonJS so both can read it).
 *
 * `Momo.app` (bundle id `com.seuput.momo`, the identity the updater's `stageBundleFromDmg` checks and the pinned
 * certificate's designated requirement names):
 *
 *   Contents/MacOS/Momo                                the launcher (`momo-launcher`, renamed): CFBundleExecutable.
 *                                                         It starts the shell below and, on the first start after an update
 *                                                         that never gets the page up, puts the last Electron release back
 *   Contents/MacOS/momo-shell                          the shell. Signed with the bundle's identifier (the keychain item's
 *                                                         requirement names it: a nested executable is a code object of its own)
 *   Contents/Resources/{node, app/out, gui-bridge, momo-bin, ai-memory-bin, agent-desktop-bin, …}
 */

const APP_ID = "com.seuput.momo";
const PRODUCT = "Momo";
/** The two Mach-Os the Tauri runtime stages: the shell, and the launcher that becomes `Contents/MacOS/<PRODUCT>`. */
const SHELL = "momo-shell";
const LAUNCHER = "momo-launcher";

/** The prompts the bundle can trigger, each naming the app (Chromium's own default names none). */
const PRIVACY = {
	NSMicrophoneUsageDescription: "Momo uses the microphone for voice dictation in the composer.",
	NSCameraUsageDescription: "Momo does not use the camera.",
	NSBluetoothAlwaysUsageDescription: "Momo does not use Bluetooth.",
	NSBluetoothPeripheralUsageDescription: "Momo does not use Bluetooth.",
};

/**
 * Two origins only: the loopback stats server and GitHub releases over TLS. Declaring that is stricter than the
 * default, so an accidental remote cleartext request cannot start working because some build set
 * NSAllowsArbitraryLoads.
 */
const TRANSPORT = { NSAllowsArbitraryLoads: false, NSAllowsLocalNetworking: true };

/** The app's Info.plist as a plain object (`plist.build` writes it). */
function appInfo(version) {
	return {
		CFBundleDevelopmentRegion: "en",
		CFBundleExecutable: PRODUCT,
		CFBundleIconFile: "icon.icns",
		CFBundleIdentifier: APP_ID,
		CFBundleInfoDictionaryVersion: "6.0",
		CFBundleName: PRODUCT,
		CFBundleDisplayName: PRODUCT,
		CFBundlePackageType: "APPL",
		CFBundleShortVersionString: version,
		CFBundleVersion: version,
		// `momo://` deep links only reach the app if LaunchServices sees CFBundleURLTypes, which this is the only
		// thing that writes (the shell routes the Apple Event as `app.openUrl`).
		CFBundleURLTypes: [{ CFBundleURLName: APP_ID, CFBundleURLSchemes: ["momo"] }],
		LSApplicationCategoryType: "public.app-category.developer-tools",
		LSMinimumSystemVersion: "12.0",
		NSPrincipalClass: "NSApplication",
		NSHighResolutionCapable: true,
		NSSupportsAutomaticGraphicsSwitching: true,
		LSEnvironment: { MallocNanoZone: "0" },
		...PRIVACY,
		NSAppTransportSecurity: { ...TRANSPORT },
	};
}

module.exports = {
	APP_ID,
	PRODUCT,
	SHELL,
	LAUNCHER,
	PRIVACY,
	TRANSPORT,
	appInfo,
};
