#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]

mod backend;
mod local_collector;
mod preview;
mod view;

use backend::Update;
use local_collector::LocalCollectorController;
use slint::ComponentHandle;
use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
        mpsc,
    },
    thread,
};
use token_tracker_app::{connection, preferences};
use token_tracker_collector::setup;

slint::include_modules!();

/// Opens the native dashboard or dispatches bundled collector CLI subcommands when invoked with args.
fn main() -> Result<(), slint::PlatformError> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if handle_cli_subcommand(&args) {
        return Ok(());
    }

    let window = AppWindow::new()?;
    let _ = slint::set_xdg_app_id("tokenTracker-app");
    let prefs = Arc::new(Mutex::new(preferences::load()));
    let initial_prefs = prefs.lock().map(|p| p.clone()).unwrap_or_default();

    apply_preferences(&window, &initial_prefs);

    let local_collector = Arc::new(Mutex::new(LocalCollectorController::new()));
    if let Ok(mut controller) = local_collector.lock() {
        if initial_prefs.local_aggregator {
            let _ = controller.start_aggregator(connection::DEFAULT);
        }
        if initial_prefs.local_collector {
            let _ = controller.start_collector();
        }
        controller.sync_to_window(
            &window,
            initial_prefs.local_collector,
            initial_prefs.local_aggregator,
        );
    }

    let state = Arc::new(Mutex::new(view::State::new(view::TimeRange::from_index(
        initial_prefs.default_range,
    ))));

    let apply_action = {
        let state = state.clone();
        let weak = window.as_weak();
        move |action| {
            if let Some(window) = weak.upgrade()
                && let Ok(mut state) = state.lock()
                && state.apply(action, &window)
            {
                state.render(&window);
            }
        }
    };

    let on_page = apply_action.clone();
    window.on_select_page(move |page| on_page(view::Action::Page(page)));
    let on_range = apply_action.clone();
    window.on_select_range(move |idx| {
        on_range(view::Action::Range(view::TimeRange::from_index(idx)))
    });
    let on_chart_mode = apply_action.clone();
    window.on_toggle_chart_mode(move |show_usd| {
        on_chart_mode(view::Action::ToggleChartMode(show_usd))
    });
    let on_chart_resize = apply_action.clone();
    window.on_chart_resized(move |w, h| on_chart_resize(view::Action::ResizeChart(w, h)));
    let on_sub = apply_action.clone();
    window.on_select_subscription(move |idx| on_sub(view::Action::SelectSubscription(idx)));
    let on_sub_range = apply_action.clone();
    window.on_select_sub_range(move |idx| {
        on_sub_range(view::Action::SelectSubRange(view::TimeRange::from_index(
            idx,
        )));
    });
    let on_sub_chart_mode = apply_action.clone();
    window.on_toggle_sub_chart_mode(move |show_usd| {
        on_sub_chart_mode(view::Action::ToggleSubChartMode(show_usd));
    });
    let on_sub_quota_resize = apply_action.clone();
    window.on_sub_quota_chart_resized(move |w, h| {
        on_sub_quota_resize(view::Action::ResizeSubQuotaChart(w, h));
    });
    let on_sub_trend_resize = apply_action.clone();
    window.on_sub_trend_chart_resized(move |w, h| {
        on_sub_trend_resize(view::Action::ResizeSubTrendChart(w, h));
    });
    let on_chat = apply_action.clone();
    window.on_select_chat(move |idx| on_chat(view::Action::SelectChat(idx)));
    let on_open_chat = apply_action.clone();
    window.on_open_chat_from_overview(move |idx| {
        on_open_chat(view::Action::OpenChatFromOverview(idx));
    });
    let on_sort = apply_action.clone();
    window.on_set_chat_sort(move |idx| {
        on_sort(view::Action::SetChatSort(view::ChatSort::from_index(idx)));
    });
    let on_chat_range = apply_action.clone();
    window.on_select_chat_range(move |idx| {
        on_chat_range(view::Action::SelectChatRange(view::TimeRange::from_index(
            idx,
        )));
    });
    let on_chat_resize = apply_action.clone();
    window.on_chat_chart_resized(move |w, h| {
        on_chat_resize(view::Action::ResizeChatChart(w, h));
    });
    let on_chat_quota_resize = apply_action;
    window.on_chat_detail_quota_chart_resized(move |w, h| {
        on_chat_quota_resize(view::Action::ResizeChatQuotaChart(w, h));
    });

    wire_preferences(&window, &prefs, &state);
    wire_local_collector(&window, &prefs, &local_collector);

    let url = connection::load().unwrap_or_else(|error| {
        window.set_settings_error(error.into());
        window.set_active_page(3);
        reqwest::Url::parse(connection::DEFAULT).expect("valid loopback URL")
    });
    let base = url.as_str().trim_end_matches('/').to_owned();
    window.set_source(base.clone().into());
    let (host, port) = connection::fields(&url);
    window.set_saved_host(host.into());
    window.set_saved_port(port.into());

    let (change_url, changes) = mpsc::channel();
    let connection_gen = Arc::new(AtomicU64::new(0));
    let settings_window = window.as_weak();
    let settings_state = state.clone();
    let settings_prefs = prefs.clone();
    let settings_gen = connection_gen.clone();
    window.on_connect(move |host, port| {
        let Some(window) = settings_window.upgrade() else {
            return;
        };
        match connection::from_fields(&host, &port).and_then(|url| {
            connection::save(&url)?;
            Ok(url)
        }) {
            Ok(url) => {
                let base = url.as_str().trim_end_matches('/').to_owned();
                let (host, port) = connection::fields(&url);
                window.set_saved_host(host.into());
                window.set_saved_port(port.into());
                window.set_source(base.clone().into());
                window.set_settings_error("".into());
                window.set_settings_notice("Saved and reconnecting...".into());
                window.set_online(false);
                window.set_status("Connecting".into());
                let default_range = settings_prefs
                    .lock()
                    .map(|p| view::TimeRange::from_index(p.default_range))
                    .unwrap_or(view::TimeRange::Week);
                if let Ok(mut state) = settings_state.lock() {
                    *state = view::State::new(default_range);
                    state.render(&window);
                }
                let next_gen = settings_gen.fetch_add(1, Ordering::SeqCst) + 1;
                let _ = change_url.send((base, next_gen));
            }
            Err(error) => {
                window.set_settings_notice("".into());
                window.set_settings_error(error.into());
            }
        }
    });

    if let Ok(mut state) = state.lock() {
        state.render(&window);
    }

    let poll_window = window.as_weak();
    let poll_state = state.clone();
    let poll_gen = connection_gen;
    thread::spawn(move || {
        backend::poll(base, 0, changes, move |source_base, source_gen, update| {
            let state = poll_state.clone();
            let current_gen = poll_gen.clone();
            poll_window
                .upgrade_in_event_loop(move |window| {
                    if current_gen.load(Ordering::SeqCst) == source_gen {
                        apply_update(&window, &state, &source_base, update);
                    }
                })
                .is_ok()
        });
    });

    window.run()
}

/// Dispatches headless collector or preview subcommands when `tokenTracker-app` is invoked with CLI args.
fn handle_cli_subcommand(args: &[String]) -> bool {
    let result: Option<Result<(), Box<dyn std::error::Error>>> = match args {
        [flag, dir] if flag == "--render-previews" => {
            Some(preview::render_all(std::path::Path::new(dir)))
        }
        [cmd] if cmd == "run" => Some(token_tracker_collector::service::run(true)),
        [cmd] if cmd == "aggregator" => Some(local_collector::run_local_aggregator_foreground()),
        [cmd] if cmd == "agy-statusline" => {
            Some(token_tracker_collector::quota::run_agy_statusline())
        }
        [cmd, flag] if cmd == "scan-worker" && flag == "--days" => {
            Some(token_tracker_collector::observe::run_scan_worker(true))
        }
        [cmd, flag] if cmd == "scan-worker" && flag == "--chats" => {
            Some(token_tracker_collector::observe::run_scan_worker(false))
        }
        _ => None,
    };

    if let Some(outcome) = result {
        if let Err(error) = outcome {
            eprintln!("tokenTracker-app subcommand failed: {error}");
            std::process::exit(1);
        }
        return true;
    }
    false
}

/// Connects bundled collector/aggregator toggles, OS service setup, and `agy` statusline callbacks.
fn wire_local_collector(
    window: &AppWindow,
    prefs: &Arc<Mutex<preferences::UiPreferences>>,
    controller: &Arc<Mutex<LocalCollectorController>>,
) {
    let weak = window.as_weak();
    let prefs_toggle = prefs.clone();
    let ctrl_toggle = controller.clone();
    window.on_set_local_collector(move |enabled| {
        let Some(window) = weak.upgrade() else {
            return;
        };
        let agg_pref = if let Ok(mut prefs) = prefs_toggle.lock() {
            prefs.local_collector = enabled;
            let _ = preferences::save(&prefs);
            prefs.local_aggregator
        } else {
            false
        };
        if let Ok(mut ctrl) = ctrl_toggle.lock() {
            if enabled {
                match ctrl.start_collector() {
                    Ok(notice) => {
                        window.set_local_setup_error("".into());
                        window.set_local_setup_notice(notice.into());
                    }
                    Err(error) => {
                        window.set_local_setup_notice("".into());
                        window.set_local_setup_error(error.into());
                    }
                }
            } else {
                ctrl.stop_collector();
                window.set_local_setup_error("".into());
                window.set_local_setup_notice("Stopped built-in collector.".into());
            }
            ctrl.sync_to_window(&window, enabled, agg_pref);
        }
    });

    let weak = window.as_weak();
    let prefs_agg = prefs.clone();
    let ctrl_agg = controller.clone();
    window.on_set_local_aggregator(move |enabled| {
        let Some(window) = weak.upgrade() else {
            return;
        };
        let collector_pref = if let Ok(mut prefs) = prefs_agg.lock() {
            prefs.local_aggregator = enabled;
            let _ = preferences::save(&prefs);
            prefs.local_collector
        } else {
            false
        };
        if let Ok(mut ctrl) = ctrl_agg.lock() {
            if enabled {
                let source = window.get_source().to_string();
                match ctrl.start_aggregator(&source) {
                    Ok(notice) => {
                        window.set_local_setup_error("".into());
                        window.set_local_setup_notice(notice.into());
                    }
                    Err(error) => {
                        window.set_local_setup_notice("".into());
                        window.set_local_setup_error(error.into());
                    }
                }
            } else {
                ctrl.stop_aggregator();
                window.set_local_setup_error("".into());
                window.set_local_setup_notice("Stopped built-in local aggregator.".into());
            }
            ctrl.sync_to_window(&window, collector_pref, enabled);
        }
    });

    let weak = window.as_weak();
    let prefs_install = prefs.clone();
    let ctrl_install = controller.clone();
    window.on_install_local_service(move || {
        let Some(window) = weak.upgrade() else {
            return;
        };
        let (col_pref, agg_pref) = read_local_prefs(&prefs_install);
        if let Ok(mut ctrl) = ctrl_install.lock() {
            ctrl.stop_collector();
            let exe = setup::resolve_current_exe();
            let outcome = setup::install_service_for(setup::ServiceTarget::Collector, &exe);
            let failed = outcome.is_err();
            apply_service_report(&window, outcome);
            if failed && col_pref {
                let _ = ctrl.start_collector();
            }
            ctrl.sync_to_window(&window, col_pref, agg_pref);
        }
    });

    let weak = window.as_weak();
    let prefs_uninstall = prefs.clone();
    let ctrl_uninstall = controller.clone();
    window.on_uninstall_local_service(move || {
        let Some(window) = weak.upgrade() else {
            return;
        };
        let (col_pref, agg_pref) = read_local_prefs(&prefs_uninstall);
        if let Ok(mut ctrl) = ctrl_uninstall.lock() {
            let outcome = setup::uninstall_service_for(setup::ServiceTarget::Collector);
            let ok = outcome.is_ok();
            apply_service_report(&window, outcome);
            if ok && col_pref {
                let _ = ctrl.start_collector();
            }
            ctrl.sync_to_window(&window, col_pref, agg_pref);
        }
    });

    let weak = window.as_weak();
    let prefs_agg_install = prefs.clone();
    let ctrl_agg_install = controller.clone();
    window.on_install_local_agg_service(move || {
        let Some(window) = weak.upgrade() else {
            return;
        };
        let (col_pref, agg_pref) = read_local_prefs(&prefs_agg_install);
        if let Ok(mut ctrl) = ctrl_agg_install.lock() {
            ctrl.stop_aggregator();
            let exe = setup::resolve_current_exe();
            let outcome = setup::install_service_for(setup::ServiceTarget::Aggregator, &exe);
            let failed = outcome.is_err();
            apply_service_report(&window, outcome);
            if failed && agg_pref {
                let source = window.get_source().to_string();
                let _ = ctrl.start_aggregator(&source);
            }
            ctrl.sync_to_window(&window, col_pref, agg_pref);
        }
    });

    let weak = window.as_weak();
    let prefs_agg_uninstall = prefs.clone();
    let ctrl_agg_uninstall = controller.clone();
    window.on_uninstall_local_agg_service(move || {
        let Some(window) = weak.upgrade() else {
            return;
        };
        let (col_pref, agg_pref) = read_local_prefs(&prefs_agg_uninstall);
        if let Ok(mut ctrl) = ctrl_agg_uninstall.lock() {
            let outcome = setup::uninstall_service_for(setup::ServiceTarget::Aggregator);
            let ok = outcome.is_ok();
            apply_service_report(&window, outcome);
            if ok && agg_pref {
                let source = window.get_source().to_string();
                let _ = ctrl.start_aggregator(&source);
            }
            ctrl.sync_to_window(&window, col_pref, agg_pref);
        }
    });

    let weak = window.as_weak();
    let prefs_agy = prefs.clone();
    let ctrl_agy = controller.clone();
    window.on_configure_agy_statusline(move || {
        let Some(window) = weak.upgrade() else {
            return;
        };
        let (col_pref, agg_pref) = read_local_prefs(&prefs_agy);
        let exe = setup::resolve_current_exe();
        match setup::configure_agy_statusline(&exe, true) {
            Ok(path) => {
                window.set_local_setup_error("".into());
                window.set_local_setup_notice(
                    format!("Configured Antigravity statusLine in {}.", path.display()).into(),
                );
            }
            Err(error) => {
                window.set_local_setup_notice("".into());
                window.set_local_setup_error(error.to_string().into());
            }
        }
        if let Ok(ctrl) = ctrl_agy.lock() {
            ctrl.sync_to_window(&window, col_pref, agg_pref);
        }
    });

    let weak = window.as_weak();
    let prefs_rm_agy = prefs.clone();
    let ctrl_rm_agy = controller.clone();
    window.on_remove_agy_statusline(move || {
        let Some(window) = weak.upgrade() else {
            return;
        };
        let (col_pref, agg_pref) = read_local_prefs(&prefs_rm_agy);
        match setup::remove_agy_statusline() {
            Ok(true) => {
                window.set_local_setup_error("".into());
                window.set_local_setup_notice(
                    "Removed Antigravity statusLine from settings.json.".into(),
                );
            }
            Ok(false) => {
                window.set_local_setup_error("".into());
                window.set_local_setup_notice("Antigravity statusLine was not configured.".into());
            }
            Err(error) => {
                window.set_local_setup_notice("".into());
                window.set_local_setup_error(error.to_string().into());
            }
        }
        if let Ok(ctrl) = ctrl_rm_agy.lock() {
            ctrl.sync_to_window(&window, col_pref, agg_pref);
        }
    });
}

/// Reads the current local collector and local aggregator toggle flags from shared UI preferences.
fn read_local_prefs(prefs: &Arc<Mutex<preferences::UiPreferences>>) -> (bool, bool) {
    prefs
        .lock()
        .map(|p| (p.local_collector, p.local_aggregator))
        .unwrap_or((false, false))
}

/// Displays a background service install/uninstall result or error on the Settings card.
fn apply_service_report(
    window: &AppWindow,
    outcome: Result<setup::ServiceActionReport, Box<dyn std::error::Error>>,
) {
    match outcome {
        Ok(report) => {
            let message = match report.note {
                Some(note) => format!("{}. {note}", report.summary),
                None => report.summary,
            };
            window.set_local_setup_error("".into());
            window.set_local_setup_notice(message.into());
        }
        Err(error) => {
            window.set_local_setup_notice("".into());
            window.set_local_setup_error(error.to_string().into());
        }
    }
}

/// Applies loaded theme mode, UI scale, and default time range to the Slint window.
fn apply_preferences(window: &AppWindow, prefs: &preferences::UiPreferences) {
    let theme = window.global::<Theme>();
    theme.set_mode(prefs.theme_mode);
    theme.set_scale(prefs.ui_scale);
    window.set_default_range(prefs.default_range);
    window.set_time_range(prefs.default_range);
}

/// Connects theme, UI scaling, and default range callbacks to atomic disk persistence.
fn wire_preferences(
    window: &AppWindow,
    prefs: &Arc<Mutex<preferences::UiPreferences>>,
    state: &Arc<Mutex<view::State>>,
) {
    let weak = window.as_weak();
    let prefs_theme = prefs.clone();
    let state_theme = state.clone();
    window.on_set_theme(move |mode| {
        if let Some(window) = weak.upgrade()
            && let Ok(mut prefs) = prefs_theme.lock()
        {
            prefs.theme_mode = mode;
            window.global::<Theme>().set_mode(mode);
            let _ = preferences::save(&prefs);
            if let Ok(mut state) = state_theme.lock() {
                state.render(&window);
            }
        }
    });

    let weak = window.as_weak();
    let prefs_scale = prefs.clone();
    window.on_set_scale(move |scale| {
        let clamped = scale.clamp(0.85, 1.50);
        if let Some(window) = weak.upgrade()
            && let Ok(mut prefs) = prefs_scale.lock()
        {
            prefs.ui_scale = clamped;
            window.global::<Theme>().set_scale(clamped);
            let _ = preferences::save(&prefs);
        }
    });

    let weak = window.as_weak();
    let prefs_range = prefs.clone();
    let state_range = state.clone();
    window.on_set_default_range(move |range| {
        if let Some(window) = weak.upgrade()
            && let Ok(mut prefs) = prefs_range.lock()
        {
            prefs.default_range = range;
            window.set_default_range(range);
            let _ = preferences::save(&prefs);
            if let Ok(mut state) = state_range.lock() {
                state.apply(
                    view::Action::Range(view::TimeRange::from_index(range)),
                    &window,
                );
                state.render(&window);
            }
        }
    });
}

/// Applies one background poll result onto the UI thread when it still matches the active server.
fn apply_update(
    window: &AppWindow,
    state: &Arc<Mutex<view::State>>,
    source_base: &str,
    update: Update,
) {
    if source_base != window.get_source().as_str() {
        return;
    }
    window.set_online(!matches!(update, Update::Offline(_)));
    match update {
        Update::Data(data) => {
            if let Ok(mut state) = state.lock() {
                state.data = data;
                state.render(window);
            }
            window.set_status("Live".into());
            window.set_settings_notice("".into());
        }
        Update::Connected => window.set_status("Live".into()),
        Update::Offline(message) => window.set_status(message.into()),
    }
}
