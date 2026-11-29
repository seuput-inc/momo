/**
 * What the macOS bundle of the CEF shell is made of, in one place: `scripts/package-mac.ts` writes it and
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
 *   Contents/Frameworks/Chromium Embedded Framework.framework
 *   Contents/Frameworks/Momo Helper[ (GPU| (Renderer)| (Plugin)| (Alerts))].app   each a copy of the shell
 *   Contents/Resources/{node, app/out, gui-bridge, momo-bin, ai-memory-bin, agent-desktop-bin, …}
 *
 * CEF finds its helper processes by these names (the prototype's `bundle-mac.sh`, native/shell-prototype/cef).
 */

const APP_ID = "com.seuput.momo";
const PRODUCT = "Momo";
const FRAMEWORK = "Chromium Embedded Framework.framework";
/** The two Mach-Os `build:shell` stages: the shell, and the launcher that becomes `Contents/MacOS/<PRODUCT>`. */
const SHELL = "momo-shell";
const LAUNCHER = "momo-launcher";

/** CEF's five helper kinds: the suffix of the app's name and of its bundle id. */
const HELPERS = [
	{ suffix: "", id: "helper" },
	{ suffix: " (GPU)", id: "helper.GPU" },
	{ suffix: " (Renderer)", id: "helper.Renderer" },
	{ suffix: " (Plugin)", id: "helper.Plugin" },
	{ suffix: " (Alerts)", id: "helper.Alerts" },
];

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
		// CEF's NSApplication subclass (shared/mac_app.rs) is installed before anything touches NSApp.
		NSPrincipalClass: "NSApplication",
		NSHighResolutionCapable: true,
		NSSupportsAutomaticGraphicsSwitching: true,
		LSEnvironment: { MallocNanoZone: "0" },
		...PRIVACY,
		NSAppTransportSecurity: { ...TRANSPORT },
	};
}

/**
 * The helper apps' names: CEF starts its helper processes from `Contents/Frameworks/<main program> Helper*.app`. The
 * main program of the process is the shell (`momo-shell`, exec'd by the launcher), the app's CFBundleExecutable is the
 * launcher (`Momo`): which of the two names CEF takes is not settled by anything but a run, so both sets are in the
 * bundle, the second one with bundle ids of its own.
 */
// OMP_HELPER_SETS=product: only the launcher-named set (the title-bar job's experiment: does CEF start its helpers from
// `Momo Helper*` with the shell's `main_bundle_path` / `browser_subprocess_path` set).
const HELPER_PREFIXES = process.env.OMP_HELPER_SETS === "product" ? [PRODUCT] : [PRODUCT, SHELL];
const helperName = (prefix, helper) => `${prefix} Helper${helper.suffix}`;

/** A helper app's Info.plist: no Dock icon, its own bundle id under the app's. */
function helperInfo(version, helper, prefix = PRODUCT) {
	const name = helperName(prefix, helper);
	return {
		CFBundleDevelopmentRegion: "en",
		CFBundleExecutable: name,
		CFBundleIdentifier: `${APP_ID}.${prefix === PRODUCT ? "" : "shell."}${helper.id}`,
		CFBundleInfoDictionaryVersion: "6.0",
		CFBundleName: name,
		CFBundleDisplayName: name,
		CFBundlePackageType: "APPL",
		CFBundleShortVersionString: version,
		CFBundleVersion: version,
		LSMinimumSystemVersion: "12.0",
		LSUIElement: true,
		NSHighResolutionCapable: true,
		NSSupportsAutomaticGraphicsSwitching: true,
		LSEnvironment: { MallocNanoZone: "0" },
	};
}

/**
 * Where CEF's framework keeps its files: CEF's own macOS distribution is flat (`<framework>/Resources`,
 * `<framework>/Libraries`, `<framework>/Chromium Embedded Framework`); a versioned layout (`Versions/A`) is read too.
 */
function frameworkRoot(framework) {
	const versioned = require("node:path").join(framework, "Versions", "A");
	return require("node:fs").existsSync(versioned) ? versioned : framework;
}

module.exports = {
	frameworkRoot,
	APP_ID,
	PRODUCT,
	FRAMEWORK,
	SHELL,
	LAUNCHER,
	HELPERS,
	HELPER_PREFIXES,
	helperName,
	PRIVACY,
	TRANSPORT,
	appInfo,
	helperInfo,
};
