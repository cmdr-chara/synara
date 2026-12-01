use gpui_kit::component::{
    button::{Button, ButtonVariants as _},
    h_flex,
    input::{Input, InputEvent, InputState},
    menu::{DropdownMenu as _, PopupMenuItem},
    v_flex, ActiveTheme as _, IconName,
};
use gpui_kit::*;
use gpui_webview::WebView;

actions!(
    shell,
    [QuitApp, HideApp, HideOthers, ToggleAlwaysOnTop, NewWindow, OpenSynBot, NewSynBot, StopAllSynBots]
);

mod appsnap;
mod backdrop;
mod backend;
mod beta_channel;
mod beta_diagnostics;
mod browser_host;
mod cache_io;
mod cua;
mod desktop_identity;
mod feature_tour;
mod i18n;
mod lsp;
mod mermaid;
mod native;
mod product_analytics;
mod reliability;
mod rtl;
mod theme_presets;
mod updater;
mod voice;
mod window_material;
mod window_state;
mod ws_client;

const DEFAULT_URL: &str = "http://127.0.0.1:4577";

fn startup_start() -> &'static std::time::Instant {
    static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    START.get_or_init(std::time::Instant::now)
}

fn startup_marks_enabled() -> bool {
    static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ENABLED.get_or_init(|| {
        std::env::var("SYNARA_LAUNCH_MARKS")
            .is_ok_and(|value| !matches!(value.as_str(), "" | "0" | "false"))
    })
}

pub(crate) fn startup_mark(mark: &str) {
    if !startup_marks_enabled() {
        return;
    }
    let elapsed = startup_start().elapsed();
    eprintln!("launch-mark {mark} at_us={}", elapsed.as_micros());
}

pub(crate) fn startup_mark_once(mark: &'static str) {
    if !startup_marks_enabled() {
        return;
    }
    static SEEN: std::sync::OnceLock<std::sync::Mutex<std::collections::HashSet<&'static str>>> =
        std::sync::OnceLock::new();
    let seen = SEEN.get_or_init(|| std::sync::Mutex::new(std::collections::HashSet::new()));
    if seen.lock().unwrap().insert(mark) {
        startup_mark(mark);
    }
}

static ALWAYS_ON_TOP: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

#[cfg(target_os = "macos")]
static MAIN_NS_WINDOW: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

#[cfg(target_os = "macos")]
fn capture_main_ns_window(window: &Window) {
    use objc::{msg_send, runtime::Object, sel, sel_impl};
    use raw_window_handle::{HasWindowHandle as _, RawWindowHandle};

    let Ok(handle) = raw_window_handle::HasWindowHandle::window_handle(window) else {
        return;
    };
    let RawWindowHandle::AppKit(appkit) = handle.as_raw() else {
        return;
    };
    unsafe {
        let ns_view = appkit.ns_view.as_ptr() as *mut Object;
        let ns_window: *mut Object = msg_send![ns_view, window];
        if !ns_window.is_null() {
            MAIN_NS_WINDOW.store(ns_window as usize, std::sync::atomic::Ordering::Relaxed);
        }
    }
}

#[cfg(target_os = "macos")]
fn set_main_ns_window_always_on_top(always_on_top: bool) -> bool {
    use objc::{msg_send, runtime::Object, sel, sel_impl};

    let ptr = MAIN_NS_WINDOW.load(std::sync::atomic::Ordering::Relaxed) as *mut Object;
    if ptr.is_null() {
        return false;
    }
    // NSFloatingWindowLevel is 3, NSNormalWindowLevel 0. Electron's default
    // always-on-top level is the floating level and the setting is session-only.
    let level: isize = if always_on_top { 3 } else { 0 };
    unsafe {
        let () = msg_send![ptr, setLevel: level];
    }
    true
}

#[cfg(target_os = "macos")]
pub(crate) fn set_dock_badge_count(count: usize) {
    use objc::{class, msg_send, runtime::Object, sel, sel_impl};
    use std::ffi::CString;

    unsafe {
        let app: *mut Object = msg_send![class!(NSApplication), sharedApplication];
        if app.is_null() {
            return;
        }
        let dock_tile: *mut Object = msg_send![app, dockTile];
        if dock_tile.is_null() {
            return;
        }
        if count == 0 {
            let () = msg_send![dock_tile, setBadgeLabel: std::ptr::null_mut::<Object>()];
            return;
        }
        let text = CString::new(count.min(99).to_string()).unwrap_or_else(|_| CString::new("99").unwrap());
        let label: *mut Object = msg_send![class!(NSString), alloc];
        let label: *mut Object = msg_send![label, initWithUTF8String: text.as_ptr()];
        let () = msg_send![dock_tile, setBadgeLabel: label];
        let () = msg_send![label, release];
    }
}

#[cfg(not(target_os = "macos"))]
pub(crate) fn set_dock_badge_count(_count: usize) {}

#[cfg(not(target_os = "macos"))]
fn capture_main_ns_window(_window: &Window) {}

#[cfg(not(target_os = "macos"))]
fn set_main_ns_window_always_on_top(_always_on_top: bool) -> bool {
    false
}

pub(crate) static SYNBOT_MENU_ACTION: std::sync::Mutex<Option<&'static str>> =
    std::sync::Mutex::new(None);

pub(crate) fn take_synbot_menu_action() -> Option<&'static str> {
    SYNBOT_MENU_ACTION.lock().ok().and_then(|mut action| action.take())
}

fn queue_synbot_menu_action(action: &'static str, cx: &mut App) {
    if let Ok(mut pending) = SYNBOT_MENU_ACTION.lock() {
        *pending = Some(action);
    }
    cx.refresh_windows();
}

fn install_menus(cx: &mut App) {
    cx.set_menus([
        Menu::new("Synara").items([
            MenuItem::os_submenu("Services", SystemMenuType::Services),
            MenuItem::separator(),
            MenuItem::action("Hide Synara", HideApp),
            MenuItem::action("Hide Others", HideOthers),
            MenuItem::separator(),
            MenuItem::action("Quit Synara", QuitApp),
        ]),
        Menu::new("Edit").items([
            MenuItem::os_action("Undo", NoAction, OsAction::Undo),
            MenuItem::os_action("Redo", NoAction, OsAction::Redo),
            MenuItem::separator(),
            MenuItem::os_action("Cut", NoAction, OsAction::Cut),
            MenuItem::os_action("Copy", NoAction, OsAction::Copy),
            MenuItem::os_action("Paste", NoAction, OsAction::Paste),
            MenuItem::os_action("Select All", NoAction, OsAction::SelectAll),
        ]),
        Menu::new("View").items([
            MenuItem::action("Find", native::ToggleFind),
            MenuItem::action("Toggle Terminal", native::ToggleTerminal),
            MenuItem::action("Toggle Browser", native::ToggleBrowser),
            MenuItem::action("Toggle Computer", native::ToggleComputer),
            MenuItem::separator(),
            MenuItem::action("New Window", NewWindow),
            MenuItem::separator(),
            MenuItem::action("Always on Top", ToggleAlwaysOnTop)
                .checked(ALWAYS_ON_TOP.load(std::sync::atomic::Ordering::Relaxed)),
        ]),
        Menu::new("SynBot").items([
            MenuItem::action("Open SynBot", OpenSynBot),
            MenuItem::action("New Bot…", NewSynBot),
            MenuItem::separator(),
            MenuItem::action("Stop All Bots…", StopAllSynBots),
        ]),
    ]);
}

/// Thread a newly opened window should select once its shell is up.
/// Set by the thread context menu right before opening the window.
pub(crate) static PENDING_NEW_WINDOW_THREAD: std::sync::Mutex<Option<String>> =
    std::sync::Mutex::new(None);

pub(crate) fn build_window_options(cx: &mut App) -> WindowOptions {
    WindowOptions {
        // Electron parity: frameless transparent titlebar — the app's own
        // top strip is the drag region and the traffic lights overlay it
        // instead of a native 28px title band pushing the content down.
        titlebar: Some(gpui::TitlebarOptions {
            appears_transparent: true,
            // Same cluster origin as upstream Electron: x=16, and y so the
            // 14px lights center vertically in the 44px shell top band.
            traffic_light_position: Some(gpui::point(px(16.), px(15.))),
            ..Default::default()
        }),
        window_background: window_material::background_for_pack(
            window_material::current_translucency(),
            &serde_json::json!({}),
        ),
        // New shell windows cascade instead of stacking exactly on top of
        // one another: each additional window shifts 28px down-right from
        // the centered position, wrapping after six steps.
        window_bounds: {
            use std::sync::atomic::{AtomicU32, Ordering};
            static CASCADE: AtomicU32 = AtomicU32::new(0);
            let step = CASCADE.fetch_add(1, Ordering::Relaxed) % 6;
            let base = Bounds::centered(None, size(px(1440.), px(900.)), cx);
            let shift = px(28. * step as f32);
            Some(if step == 0 {
                WindowBounds::Maximized(base)
            } else {
                WindowBounds::Windowed(Bounds {
                    origin: gpui::point(base.origin.x + shift, base.origin.y + shift),
                    size: base.size,
                })
            })
        },
        ..Default::default()
    }
}

fn boot_backend() -> backend::BackendLaunch {
    let launch = backend::ensure_backend();
    if !matches!(launch, backend::BackendLaunch::Unavailable(_)) {
        startup_mark("backend.ready");
    }
    eprintln!("backend supervision: {}", backend::launch_summary(&launch));
    if let Some(supervisor) = launch.supervisor() {
        backend::install_signal_shutdown(supervisor);
    }
    launch
}

pub struct Shell {
    focus_handle: FocusHandle,
    webview: Option<Entity<WebView>>,
    native: Entity<native::Native>,
    address_input: Entity<InputState>,
    last_window_state_write: std::time::Instant,
    desktop_backgrounded_at: Option<std::time::Instant>,
    window_state_subscription: Option<Subscription>,
}

impl Shell {
    pub fn new(window: &mut Window, cx: &mut App) -> Entity<Self> {
        // Native GPUI UI is the default; SYNARA_WEBVIEW=1 re-enables the
        // legacy webview shell during the transition away from it.
        let native_ui = std::env::var("SYNARA_WEBVIEW").is_err();
        let webview = if native_ui {
            // In native mode the WKWebView subview is never rendered; creating
            // it anyway leaves an invisible native view over the window that
            // intercepts scroll-wheel events (scroll stops working).
            None
        } else {
            let webview = cx.new(|cx| {
                let builder = wry::WebViewBuilder::new();
                #[cfg(debug_assertions)]
                let builder = builder.with_devtools(true);

                WebView::build(builder, window, cx).expect("Failed to create WebView")
            });
            Some(webview)
        };

        let url = std::env::var("SYNARA_URL").unwrap_or_else(|_| DEFAULT_URL.to_string());
        let address_input = cx.new(|cx| InputState::new(window, cx).default_value(url.as_str()));

        if let Some(webview) = &webview {
            webview.update(cx, |view, _| {
                view.load_url(&url);
            });
        }

        cx.new(|cx| {
            let mut this = Self {
                focus_handle: cx.focus_handle(),
                webview,
                native: {
                    startup_mark("native.new.entered");
                    let native = native::Native::new(window, cx);
                    startup_mark("native.new.done");
                    native.update(cx, |n, cx| n.open_pending_window_thread(cx));
                    native
                },
                address_input: address_input.clone(),
                last_window_state_write: std::time::Instant::now()
                    - std::time::Duration::from_secs(1),
                desktop_backgrounded_at: None,
                window_state_subscription: None,
            };
            this.window_state_subscription = Some(cx.observe_window_bounds(
                window,
                |this: &mut Self, window: &mut Window, _cx: &mut Context<Self>| {
                    if this.last_window_state_write.elapsed()
                        >= std::time::Duration::from_millis(300)
                    {
                        window_state::save_from_window(window);
                        this.last_window_state_write = std::time::Instant::now();
                    }
                },
            ));

            // Native owns most workspace state and changes it from background
            // websocket/updater tasks. GPUI does not automatically invalidate
            // the parent merely because a child entity was passed through, so
            // forward Native notifications into the root view's render pass.
            cx.observe(&this.native, |_, _, cx| cx.notify()).detach();
            cx.observe_window_activation(window, |this, window, _| {
                if window.is_window_active() {
                    if let Some(backgrounded_at) = this.desktop_backgrounded_at.take() {
                        updater::note_desktop_foregrounded(backgrounded_at.elapsed());
                    }
                } else if this.desktop_backgrounded_at.is_none() {
                    this.desktop_backgrounded_at = Some(std::time::Instant::now());
                }
            })
            .detach();
            cx.subscribe(
                &address_input,
                |this: &mut Self, input, event: &InputEvent, cx| {
                    if let InputEvent::PressEnter { .. } = event {
                        let url = input.read(cx).value();
                        if let Some(webview) = &this.webview {
                            webview.update(cx, |view, _| {
                                view.load_url(&url);
                            });
                        }
                    }
                },
            )
            .detach();

            this
        })
    }

    fn go_back(&mut self, _: &ClickEvent, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(webview) = &self.webview {
            webview.update(cx, |webview, _| {
                let _ = webview.back();
            });
        }
    }

    fn go_forward(&mut self, _: &ClickEvent, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(webview) = &self.webview {
            webview.update(cx, |webview, _| {
                let _ = webview.forward();
            });
        }
    }
}

impl Focusable for Shell {
    fn focus_handle(&self, _cx: &gpui_kit::App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for Shell {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        static FIRST_RENDER_MARKED: std::sync::atomic::AtomicBool =
            std::sync::atomic::AtomicBool::new(false);
        if !FIRST_RENDER_MARKED.swap(true, std::sync::atomic::Ordering::Relaxed) {
            startup_mark("first.render");
        }
        let Some(webview) = self.webview.clone() else {
            return v_flex().size_full().child(self.native.clone());
        };

        v_flex()
            .size_full()
            .child(
                h_flex()
                    .p_2()
                    .gap_2()
                    .items_center()
                    .border_b_1()
                    .border_color(cx.theme().border)
                    .child(
                        Button::new("back")
                            .ghost()
                            .icon(IconName::ChevronLeft)
                            .on_click(cx.listener(Self::go_back)),
                    )
                    .child(
                        Button::new("forward")
                            .ghost()
                            .icon(IconName::ChevronRight)
                            .on_click(cx.listener(Self::go_forward)),
                    )
                    .child(Input::new(&self.address_input))
                    .child(
                        Button::new("more")
                            .ghost()
                            .icon(IconName::Ellipsis)
                            .dropdown_menu({
                                let webview = webview.clone();
                                move |menu, _, _| {
                                    let reload = webview.clone();
                                    menu.item(PopupMenuItem::new("Reload").on_click(
                                        move |_, _, cx| {
                                            let _ = reload.read(cx).raw().reload();
                                        },
                                    ))
                                }
                            }),
                    ),
            )
            .child(div().flex_1().child(webview))
    }
}

#[cfg(target_os = "macos")]
fn start_appsnap_watcher() {
    static WATCHER: std::sync::OnceLock<Option<std::sync::Arc<appsnap::AppSnapWatcher>>> =
        std::sync::OnceLock::new();
    WATCHER.get_or_init(|| {
        let helper = appsnap::resolve_appsnap_helper()?;
        let flavor = desktop_identity::runtime_flavor();
        let bundle_id = match flavor {
            "beta" => "com.emanueledipietro.synara.beta",
            "remote" => "com.emanueledipietro.synara.remote",
            "canary" => "com.emanueledipietro.synara.canary",
            "cua" => "com.emanueledipietro.synara.cua",
            _ => "com.emanueledipietro.synara",
        };
        let watcher = std::sync::Arc::new(appsnap::AppSnapWatcher::new(
            helper,
            backend::configured_home_dir()
                .join("userdata")
                .join("appsnap")
                .join("tmp"),
            bundle_id,
        ));
        watcher.set_enabled(true);
        Some(watcher)
    });
}

#[cfg(not(target_os = "macos"))]
fn start_appsnap_watcher() {}

// Chromium/Skia rasterizes glyphs without the stroke dilation CoreGraphics
// applies when font smoothing is on. Synara's reference UI is Electron, so the
// shell disables that dilation for itself: glyphs stay antialiased but are not
// thickened, matching the web text weight. Must run before the first glyph
// render (the text system caches the preference).
#[cfg(target_os = "macos")]
fn disable_font_smoothing_dilation() {
    use core_foundation_sys::number::{kCFNumberIntType, CFNumberCreate};
    use core_foundation_sys::preferences::{
        kCFPreferencesCurrentApplication, CFPreferencesSetAppValue,
    };
    use core_foundation_sys::string::CFStringCreateWithCString;
    const K_CF_STRING_ENCODING_UTF8: u32 = 0x08000100;
    unsafe {
        let key = CFStringCreateWithCString(
            std::ptr::null(),
            c"AppleFontSmoothing".as_ptr(),
            K_CF_STRING_ENCODING_UTF8,
        );
        let zero: i32 = 0;
        let value = CFNumberCreate(
            std::ptr::null(),
            kCFNumberIntType,
            &zero as *const i32 as *const std::ffi::c_void,
        );
        CFPreferencesSetAppValue(
            key as *const _,
            value as *const _,
            kCFPreferencesCurrentApplication,
        );
    }
}

#[cfg(not(target_os = "macos"))]
fn disable_font_smoothing_dilation() {}

fn run_startup_io() -> Option<std::sync::Arc<beta_diagnostics::BetaDiagnosticsReporter>> {
    product_analytics::initialize();
    startup_mark("analytics.ready");
    reliability::initialize();
    startup_mark("reliability.ready");
    let diagnostics_home = backend::configured_home_dir();
    let diagnostics_version =
        std::env::var("SYNARA_DESKTOP_VERSION").unwrap_or_else(|_| "0.1.0".into());
    let beta_diagnostics = beta_diagnostics::initialize(
        &diagnostics_home,
        desktop_identity::runtime_flavor(),
        &diagnostics_version,
    );
    startup_mark("diagnostics.ready");
    if let Err(error) = updater::start_desktop_update_bridge() {
        eprintln!("desktop updater bridge unavailable: {error}");
    }
    beta_diagnostics::track_beta_installed_once();
    startup_mark("startup.io.ready");
    beta_diagnostics
}

#[cfg(target_os = "macos")]
fn prewarm_metal_renderer() {
    if std::env::var_os("SYNARA_DISABLE_METAL_PREWARM").is_none() {
        gpui_apple::metal_renderer::prewarm_renderer();
    }
}

#[cfg(not(target_os = "macos"))]
fn prewarm_metal_renderer() {}

fn main() {
    startup_mark("main.entered");
    prewarm_metal_renderer();
    disable_font_smoothing_dilation();
    // Environment mutation is not thread-safe once worker threads exist; the
    // shellenv probe is sub-millisecond warm, so keep it synchronous and move
    // the heavier diagnostics/updater/file IO off the first-frame path.
    let shell_environment =
        synara_shellenv::sync_shell_environment(&backend::configured_home_dir());
    synara_shellenv::apply_hydration_marker(shell_environment.path_hydrated);
    startup_mark("shellenv.ready");
    let startup_io = std::thread::Builder::new()
        .name("synara-startup-io".into())
        .spawn(run_startup_io);
    let mut synchronous_startup_io = None;
    if startup_io.is_err() {
        synchronous_startup_io = Some(run_startup_io());
    }
    let mut synchronous_backend_launch = None;
    let backend_boot = match std::thread::Builder::new()
        .name("synara-backend-boot".into())
        .spawn(boot_backend)
    {
        Ok(handle) => Some(handle),
        Err(error) => {
            eprintln!("backend supervision: boot thread unavailable: {error}");
            synchronous_backend_launch = Some(boot_backend());
            None
        }
    };

    // Required for Windows to render the WebView.
    #[cfg(target_os = "windows")]
    unsafe {
        std::env::set_var("GPUI_DISABLE_DIRECT_COMPOSITION", "true");
    }

    // WebKitGTK embeds only into X11 windows, so use XWayland in a Wayland session.
    #[cfg(target_os = "linux")]
    let app = gpui_kit::platform::linux(WindowingModes::X11);
    #[cfg(not(target_os = "linux"))]
    let app = gpui_kit::application();

    // Register the display font while platform/application/window setup does
    // its own work. TextSystem is explicitly Send+Sync; the join below keeps
    // the first render from observing the wordmark before registration.
    let font_registration = {
        let text_system = app.text_system();
        std::thread::Builder::new()
            .name("synara-font-registration".into())
            .spawn(move || {
                text_system.add_fonts(vec![std::borrow::Cow::Borrowed(
                    include_bytes!("../assets/fonts/CalSans-Regular.ttf").as_slice(),
                )])
            })
            .ok()
    };

    app.with_assets(gpui_kit::assets::AllAssets).run(move |cx| {
        startup_mark("app.run.entered");
        gpui_kit::init(cx);
        startup_mark("gpui.ready");
        #[cfg(feature = "launch-profiler")]
        if startup_marks_enabled() {
            let config = gpui_fast_profiler::profiler::hang::HangMonitorConfig {
                threshold: std::time::Duration::from_millis(250),
                frame_budget: std::time::Duration::from_millis(50),
                interval: std::time::Duration::from_millis(20),
            };
            static PRESENT_MARKED: std::sync::atomic::AtomicBool =
                std::sync::atomic::AtomicBool::new(false);
            let _ = cx.start_hang_monitor(config, move |poll| {
                if let Some(present_at) = poll.first_present_at {
                    if !PRESENT_MARKED.swap(true, std::sync::atomic::Ordering::Relaxed) {
                        let elapsed = present_at.duration_since(*startup_start());
                        eprintln!("launch-mark frame.presented at_us={}", elapsed.as_micros());
                    }
                }
            });
        }
        // Upstream renders UI text in the platform system face (-apple-system
        // = SF Pro on macOS). gpui's virtual `.SystemUIFont` does not resolve
        // to it through the gpui-fast text system — the fallback stack lands
        // on a narrower grotesque — so name the Apple system family directly.
        gpui_kit::component::Theme::global_mut(cx).font_family = ".AppleSystemUIFont".into();
        cx.on_action(|_: &QuitApp, cx| {
            beta_diagnostics::track_exit(None);
            cx.quit();
        });
        cx.on_action(|_: &HideApp, cx| cx.hide());
        cx.on_action(|_: &HideOthers, cx| cx.hide_other_apps());
        cx.on_action(|_: &NewWindow, cx| {
            let options = build_window_options(cx);
            if let Err(err) = gpui_kit::open_window(options, cx, Shell::new) {
                eprintln!("new window failed: {err}");
            }
        });
        cx.on_action(|_: &OpenSynBot, cx| queue_synbot_menu_action("open", cx));
        cx.on_action(|_: &NewSynBot, cx| queue_synbot_menu_action("new", cx));
        cx.on_action(|_: &StopAllSynBots, cx| queue_synbot_menu_action("stop-all", cx));
        cx.on_action(|_: &ToggleAlwaysOnTop, cx| {
            let next = !ALWAYS_ON_TOP.load(std::sync::atomic::Ordering::Relaxed);
            if set_main_ns_window_always_on_top(next) {
                ALWAYS_ON_TOP.store(next, std::sync::atomic::Ordering::Relaxed);
                install_menus(cx);
            }
        });
        let persisted_window = window_state::load();
        startup_mark("window.state.loaded");
        let mut options = build_window_options(cx);
        if let Some(bounds) = persisted_window.window_bounds {
            options.window_bounds = Some(bounds);
        }

        // The font task normally finished long before this point; joining here
        // preserves exact first-frame typography without serializing font
        // registration ahead of GPUI initialization and window setup.
        if let Some(handle) = font_registration {
            let _ = handle.join();
        } else {
            let _ = cx.text_system().add_fonts(vec![std::borrow::Cow::Borrowed(
                include_bytes!("../assets/fonts/CalSans-Regular.ttf").as_slice(),
            )]);
        }
        startup_mark("font.ready");
        startup_mark("window.create");
        #[cfg(feature = "launch-profiler")]
        let mut frame_collector = if startup_marks_enabled() {
            gpui_fast_profiler::profiler::set_trace_enabled(true);
            Some(gpui_fast_profiler::profiler::FrameTimingCollector::new())
        } else {
            None
        };
        let (window_handle, _) =
            gpui_kit::open_window(options, cx, Shell::new).expect("Failed to open window");
        #[cfg(feature = "launch-profiler")]
        if let Some(collector) = frame_collector.as_mut() {
            for event in collector.collect_unseen() {
                if let gpui_fast_profiler::profiler::FrameEvent::Draw(timing) = event {
                    eprintln!(
                        "launch-mark frame.draw total_us={} request_layout_us={} prepaint_us={} paint_us={}",
                        timing.draw_end.duration_since(timing.draw_start).as_micros(),
                        timing.phases.request_layout.as_micros(),
                        timing.phases.prepaint.as_micros(),
                        timing.phases.paint.as_micros()
                    );
                    break;
                }
            }
            gpui_fast_profiler::profiler::set_trace_enabled(false);
        }
        startup_mark("window.created");
        startup_mark("input.ready");
        // Menus are global chrome, not first-frame content. AppKit menu
        // construction costs milliseconds on the main thread, so install it on
        // the next foreground turn; the first frame and event loop are already
        // live by then. Browser automation and AppSnap follow the same turn
        // because they are downstream capabilities rather than first-frame UI.
        cx.spawn(async move |cx| {
            let _ = cx.update(|cx| {
                install_menus(cx);
                startup_mark("menus.ready");
                browser_host::start_browser_host();
                start_appsnap_watcher();
                startup_mark("host.ready");
            });
        })
        .detach();
        let _ = window_handle.update(cx, |_, window, _| {
            capture_main_ns_window(window);
        });
        if let Some(native_state) = persisted_window.native_state {
            let _ = window_handle.update(cx, |_, window, _| {
                window.restore_native_window_state(&native_state);
            });
        }
    });
    backend::shutdown_managed_backend();
    if let Some(handle) = backend_boot {
        match handle.join() {
            Ok(launch) => drop(launch),
            Err(_) => eprintln!("backend supervision: boot thread panicked"),
        }
    }
    drop(synchronous_backend_launch);
    let startup_io_guard = match startup_io {
        Ok(handle) => match handle.join() {
            Ok(guard) => guard,
            Err(_) => {
                eprintln!("startup io thread panicked");
                None
            }
        },
        Err(_) => synchronous_startup_io.take().flatten(),
    };
    drop(startup_io_guard);
    beta_diagnostics::dispose(std::time::Duration::from_secs(3));
}
