//! Momo's shell: a CEF (Chromium Embedded Framework) host for the app's page, driven by the Node process that
//! runs the TypeScript main (PROTOCOL.md). README.md describes the layout and every deviation from Electron.
#![windows_subsystem = "windows"]

mod app;
mod appops;
mod cdp;
mod childwatch;
mod clipboard;
mod dialog;
mod dispatch;
mod host;
mod ipc;
mod lifecycle;
mod log;
#[cfg(target_os = "macos")]
mod macos;
mod menu;
mod net;
mod node;
mod notification;
#[cfg(target_os = "macos")]
mod platform;
mod power;
mod protocol;
mod scheme;
mod screen;
mod session;
mod shellops;
mod shortcut;
mod state;
mod system;
mod theme;
mod tray;
mod ui;
mod view;
mod wc;
mod wcframe;
mod window;

use std::path::{Path, PathBuf};
use std::time::Duration;

use cef::*;
use serde_json::json;
use shell_core::conn::{self, Listener};
use shell_core::facts::{self, Launch};
use shell_core::migrate::local_storage;
use shell_core::startup;

use crate::lifecycle::Boot;
use crate::log::log;
use crate::state::{PATHS, Paths};

#[cfg(target_os = "macos")]
fn set_tray_image(
    tray: &tray_icon::TrayIcon,
    icon: Option<tray_icon::Icon>,
    template: bool,
) -> tray_icon::Result<()> {
    if template {
        tray.set_icon_templated(icon)
    } else {
        tray.set_icon(icon)
    }
}

/// A panic is logged where it can be read after the process is gone (`<temp>/momo-shell-panic.log`, the shell log, stderr):
/// most panics happen inside CEF callbacks, which cannot unwind, so the process aborts right after this hook.
fn install_panic_hook() {
    std::panic::set_hook(Box::new(|info| {
        let text = format!("{info}\n{}", std::backtrace::Backtrace::force_capture());
        log("panic", json!({ "message": text }));
        let path = std::env::temp_dir().join("momo-shell-panic.log");
        let _ = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
            .and_then(|mut f| {
                use std::io::Write;
                writeln!(f, "[{}] {text}", std::process::id())
            });
    }));
}

fn main() {
    install_panic_hook();
    log::start_clock();
    let argv: Vec<String> = std::env::args().collect();
    // macOS: the one-shot keychain read the shim runs on first use of safeStorage (never at launch).
    #[cfg(target_os = "macos")]
    if let Some(code) = shell_core::sys_mac::keychain::cli(&argv[1..]) {
        std::process::exit(code);
    }
    let is_helper = argv.iter().any(|a| a.starts_with("--type="));
    // macOS: CEF's framework is loaded before any CEF call, in every process, and stays loaded.
    #[cfg(target_os = "macos")]
    let _loader = macos::load_framework(!is_helper);
    let _ = api_hash(sys::CEF_API_VERSION_LAST, 0);
    if is_helper {
        std::process::exit(helper());
    }
    std::process::exit(browser(argv));
}

/// A CEF subprocess (renderer, GPU, utility…): the same executable with `--type=…`. Nothing else runs there.
fn helper() -> i32 {
    let args = cef::args::Args::new();
    let mut app = app::ShellApp::new(false);
    execute_process(
        Some(args.as_main_args()),
        Some(&mut app),
        std::ptr::null_mut(),
    )
    .max(0)
}

fn default_user_data() -> PathBuf {
    #[cfg(windows)]
    {
        use windows_sys::Win32::UI::Shell::FOLDERID_RoamingAppData;
        let roaming = shell_core::sys::known_folder(&FOLDERID_RoamingAppData)
            .unwrap_or_else(|| PathBuf::from(std::env::var("APPDATA").unwrap_or_default()));
        startup::default_user_data(&roaming)
    }
    #[cfg(not(windows))]
    {
        startup::default_user_data(
            &PathBuf::from(std::env::var("HOME").unwrap_or_default())
                .join("Library")
                .join("Application Support"),
        )
    }
}

struct Located {
    app_dir: PathBuf,
    resources: PathBuf,
    packaged: bool,
}

/// Packaged: `<resources>/app` beside the exe (Windows `<exe dir>/resources`, macOS `Contents/Resources`). Unpackaged:
/// env `MOMO_APP_DIR`, else the folder above the exe that holds `out/main/index.js`.
fn locate(exe: &Path) -> Option<Located> {
    let dir = exe.parent()?;
    let resources = if cfg!(target_os = "macos") {
        dir.join("..").join("Resources")
    } else {
        dir.join("resources")
    };
    let packaged_app = resources.join("app");
    if packaged_app
        .join("out")
        .join("main")
        .join("index.js")
        .is_file()
    {
        return Some(Located {
            app_dir: packaged_app,
            resources,
            packaged: true,
        });
    }
    let app_dir = match std::env::var("MOMO_APP_DIR") {
        Ok(d) if !d.is_empty() => PathBuf::from(d),
        _ => startup::find_app_dir(dir, |p| p.is_file())?,
    };
    Some(Located {
        resources: app_dir.join("resources"),
        app_dir,
        packaged: false,
    })
}

fn random_hex(bytes: usize) -> String {
    let mut buf = vec![0u8; bytes];
    getrandom::fill(&mut buf).expect("the OS random source");
    buf.iter().map(|b| format!("{b:02x}")).collect()
}

/// Where a relaunch waits for the instance it replaces to let go of the single-instance name.
/// Test seam: the shell exits 1 right after CEF initialised (stands in for any start failure, for the installer's
/// swap-back path).
const FAIL_START_ENV: &str = "OMP_GUI_TEST_SHELL_FAIL_START";
const RELAUNCH_AFTER_ENV: &str = "MOMO_SHELL_RELAUNCH_AFTER_PID";

fn browser(argv: Vec<String>) -> i32 {
    // macOS: the NSApplication subclass CEF needs, before anything else touches NSApp, then the app delegate (Apple
    // Events, Dock re-open) and a default main menu until Node sends its own.
    #[cfg(target_os = "macos")]
    macos::setup_application(macos::request_quit);
    #[cfg(target_os = "macos")]
    let _delegate = macos::setup_delegate();
    #[cfg(target_os = "macos")]
    macos::install_main_menu();
    let args: Vec<String> = argv.iter().skip(1).cloned().collect();
    let Ok(exe) = std::env::current_exe() else {
        return 1;
    };
    let user_data = startup::resolve_user_data(
        &args,
        std::env::var(startup::USER_DATA_ENV).ok().as_deref(),
        default_user_data(),
    );
    let web_dir = user_data.join("shell-webview");
    let _ = std::fs::create_dir_all(&web_dir);
    log::open_file(&web_dir.join("shell.log.jsonl"));
    log(
        "start",
        json!({ "version": env!("CARGO_PKG_VERSION"), "cef": facts::CEF_VERSION, "userData": user_data.display().to_string(), "args": args }),
    );

    #[cfg(windows)]
    if let Some(pid) = std::env::var(RELAUNCH_AFTER_ENV)
        .ok()
        .and_then(|p| p.parse::<u32>().ok())
    {
        shell_core::sys::system::wait_for_pid(pid, Duration::from_secs(15));
    }

    // One instance per user-data folder, before Node starts: a second launch hands its arguments over and exits.
    #[cfg(windows)]
    let instance_name = startup::pipe_name(&user_data);
    #[cfg(not(windows))]
    let instance_name = startup::socket_path(&user_data).display().to_string();
    let instance = match Listener::bind(&instance_name) {
        Ok(listener) => listener,
        Err(_) => {
            let cwd = std::env::current_dir()
                .map(|d| d.display().to_string())
                .unwrap_or_default();
            return match conn::hand_over(&instance_name, &argv, &cwd) {
                Ok(()) => {
                    log("instance.handed_over", json!({}));
                    0
                }
                Err(error) => {
                    log(
                        "instance.hand_over_failed",
                        json!({ "error": error.to_string() }),
                    );
                    1
                }
            };
        }
    };
    spawn_instance_listener(instance);

    let Some(located) = locate(&exe) else {
        log(
            "app.not_found",
            json!({ "hint": "set MOMO_APP_DIR to the folder holding out/main/index.js" }),
        );
        eprintln!(
            "[shell] cannot find the app: no out/main/index.js above the executable (set MOMO_APP_DIR)"
        );
        return 1;
    };
    // The renderer and the preload are the main script's siblings (`out/main/index.js` → `out/renderer`): the e2e
    // harness runs pinned snapshots (`out-<hash>/main/index.js`) beside the checkout's own `out/`.
    let entry = node::entry_script(&located.app_dir);
    let build_dir = entry
        .parent()
        .and_then(Path::parent)
        .map(Path::to_path_buf)
        .unwrap_or_else(|| located.app_dir.join("out"));
    let _ = PATHS.set(Paths {
        renderer_dir: build_dir.join("renderer"),
        preload_file: build_dir.join("preload").join("shell.js"),
        web_dir: web_dir.clone(),
    });
    local_storage::prepare(&user_data, &web_dir, &mut |event, data| log(event, data));

    let lang = args
        .iter()
        .rev()
        .find_map(|a| a.strip_prefix("--lang=").map(String::from));
    let launch = Launch {
        user_data: user_data.clone(),
        exe: exe.clone(),
        app_dir: located.app_dir.clone(),
        renderer_root: build_dir.join("renderer"),
        packaged: located.packaged,
        resources: located.resources.clone(),
        argv: argv.clone(),
        lang,
    };
    let facts = facts::collect(&launch, &mut |event, data| log(event, data));
    let app_locale = facts["locale"]["appLocale"]
        .as_str()
        .unwrap_or("en-US")
        .to_string();
    let languages: Vec<String> = facts["locale"]["preferredLanguages"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|v| v.as_str().map(String::from))
                .collect()
        })
        .unwrap_or_default();

    // Node: it connects to the shell's socket with the token and speaks the host protocol.
    let token = random_hex(32);
    #[cfg(windows)]
    let socket = format!("{}-host-{}", instance_name, std::process::id());
    #[cfg(not(windows))]
    let socket = startup::host_socket_path(&user_data, std::process::id())
        .display()
        .to_string();
    let host_listener = match Listener::bind(&socket) {
        Ok(l) => l,
        Err(error) => {
            log("host.bind_failed", json!({ "error": error.to_string() }));
            return 1;
        }
    };
    let boot = lifecycle::boot_channel();
    host::serve(
        host_listener,
        token.clone(),
        facts,
        host::Handlers {
            request: dispatch::request,
            event: dispatch::event,
            closed: || {
                protocol::disconnected();
                lifecycle::node_gone(None);
            },
        },
    );
    let program = node::node_program(located.packaged, &located.resources);
    if let Err(error) = node::spawn(&program, &entry, &args, &socket, &token) {
        log(
            "node.spawn_failed",
            json!({ "error": error.to_string(), "program": program.display().to_string() }),
        );
        eprintln!("[shell] cannot start Node ({}): {error}", program.display());
        return 1;
    }
    node::watch(lifecycle::node_gone);

    // Everything Electron's main does before `whenReady` arrives as `app.init`; CEF starts from it.
    let init_call = match boot.recv_timeout(Duration::from_secs(180)) {
        Ok(Boot::Init(call)) => call,
        Ok(Boot::Exit(code)) => return finish_exit(&exe, &args, code, Duration::from_secs(3)),
        Ok(Boot::NodeGone) | Err(_) => {
            node::stop(Duration::from_secs(1));
            return 1;
        }
    };
    let init = app::parse_init(&init_call.params);
    #[cfg(windows)]
    if let Some(id) = init_call
        .params
        .get("appUserModelId")
        .and_then(|v| v.as_str())
    {
        appops::set_app_user_model_id(id);
    }
    let _ = app::INIT.set(init);
    let code = run_cef(&web_dir, &app_locale, &languages, &args, init_call);
    finish_exit(&exe, &args, code, Duration::from_secs(5))
}

fn finish_exit(exe: &Path, args: &[String], code: i32, grace: Duration) -> i32 {
    node::stop(grace);
    let exit = lifecycle::take_exit();
    log("exit", json!({ "code": code }));
    if let Some(relaunch) = exit.relaunch {
        relaunch_self(exe, relaunch.as_deref().unwrap_or(args));
    }
    code
}

fn relaunch_self(exe: &Path, args: &[String]) {
    let mut command = std::process::Command::new(exe);
    command
        .args(args)
        .env(RELAUNCH_AFTER_ENV, std::process::id().to_string());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP: the new instance outlives this one.
        command.creation_flags(0x0000_0208);
    }
    if let Err(error) = command.spawn() {
        log("relaunch.failed", json!({ "error": error.to_string() }));
    }
}

fn spawn_instance_listener(mut listener: Listener) {
    std::thread::Builder::new()
        .name("instance".into())
        .spawn(move || {
            while let Ok(mut conn) = listener.accept() {
                match conn::take_hand_over(&mut conn) {
                    Ok((argv, _cwd)) => {
                        log("instance.second", json!({ "argv": argv }));
                        host::event("app.secondInstance", startup::second_instance(&argv));
                    }
                    Err(error) => log(
                        "instance.hand_over_bad",
                        json!({ "error": error.to_string() }),
                    ),
                }
            }
        })
        .expect("instance thread");
}

/// CEF: settings, initialisation, the message loop, shutdown. Returns the exit code Node asked for.
fn run_cef(
    web_dir: &Path,
    locale: &str,
    languages: &[String],
    args: &[String],
    init_call: host::Call,
) -> i32 {
    let cef_args = cef::args::Args::new();
    let mut app = app::ShellApp::new(true);
    let started = execute_process(
        Some(cef_args.as_main_args()),
        Some(&mut app),
        std::ptr::null_mut(),
    );
    if started != -1 {
        return started;
    }
    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|e| e.parent().map(Path::to_path_buf))
        .unwrap_or_default();
    // Only the locales that ship (`en-US`, `ko`); any other falls back to en-US.
    let locale = if exe_dir
        .join("locales")
        .join(format!("{locale}.pak"))
        .is_file()
    {
        locale
    } else {
        "en-US"
    };
    let web = web_dir.display().to_string();
    // macOS: the helpers keep the app's name whatever this executable is called (see `startup::mac_bundle_paths`).
    #[cfg(target_os = "macos")]
    let (bundle_path, helper_path) = std::env::current_exe()
        .ok()
        .and_then(|exe| startup::mac_bundle_paths(&exe))
        .filter(|(_, helper)| helper.is_file())
        .map(|(bundle, helper)| (bundle.display().to_string(), helper.display().to_string()))
        .unwrap_or_default();
    #[allow(unused_mut)]
    let mut settings = Settings {
        no_sandbox: 1,
        windowless_rendering_enabled: 1,
        root_cache_path: CefString::from(web.as_str()),
        cache_path: CefString::from(web.as_str()),
        log_file: CefString::from(web_dir.join("cef.log").display().to_string().as_str()),
        log_severity: LogSeverity::WARNING,
        persist_session_cookies: 1,
        remote_debugging_port: startup::remote_debugging_port(args).map_or(0, i32::from),
        locale: CefString::from(locale),
        accept_language_list: CefString::from(languages.join(",").as_str()),
        ..Default::default()
    };
    #[cfg(target_os = "macos")]
    if !helper_path.is_empty() {
        settings.main_bundle_path = CefString::from(bundle_path.as_str());
        settings.browser_subprocess_path = CefString::from(helper_path.as_str());
        log(
            "cef.helper",
            json!({ "bundle": bundle_path, "helper": helper_path }),
        );
    }
    window::init_caption();
    lifecycle::cef_started();
    if initialize(
        Some(cef_args.as_main_args()),
        Some(&settings),
        Some(&mut app),
        std::ptr::null_mut(),
    ) != 1
    {
        log("cef.initialize_failed", json!({ "webDir": web }));
        eprintln!("[shell] CEF could not initialise (another process owns {web}?)");
        return 1;
    }
    if std::env::var_os(FAIL_START_ENV).is_some() {
        // Test seam: a start that fails after CEF is up.
        log("start.failed_on_purpose", json!({ "env": FAIL_START_ENV }));
        eprintln!("[shell] {} is set: exiting 1", FAIL_START_ENV);
        shutdown();
        return 1;
    }
    #[cfg(target_os = "macos")]
    platform::apply_init(&init_call.params);
    lifecycle::answer_init(init_call);
    announce_debugging_port(web_dir, args);
    run_message_loop();
    shutdown();
    lifecycle::exit_code()
}

/// Chromium writes `DevToolsActivePort` into its user-data folder; the harness reads it from the profile folder the
/// shell gave CEF, so when CEF did not put one there the shell does, once the port is known.
fn announce_debugging_port(web_dir: &Path, args: &[String]) {
    let Some(port) = startup::remote_debugging_port(args) else {
        return;
    };
    let file = web_dir.join("DevToolsActivePort");
    if port != 0 {
        let _ = std::fs::write(&file, format!("{port}\n/devtools/browser\n"));
        return;
    }
    // Port 0: Chromium picks one and writes the file itself; wait for it on a thread (it appears after startup).
    std::thread::spawn(move || {
        for _ in 0..100 {
            if file.is_file() {
                log(
                    "devtools.port",
                    json!({ "file": file.display().to_string(), "text": std::fs::read_to_string(&file).unwrap_or_default() }),
                );
                return;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        log(
            "devtools.port_missing",
            json!({ "file": file.display().to_string() }),
        );
    });
}
