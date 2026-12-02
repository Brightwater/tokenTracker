#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]

mod backend;
mod preview;
mod view;

use backend::Update;
use slint::ComponentHandle;
use std::{
    sync::{Arc, Mutex, mpsc},
    thread,
};
use token_tracker_demo::{connection, preferences};

slint::include_modules!();

/// Opens the native dashboard and routes selections, preferences, and background updates to its view.
fn main() -> Result<(), slint::PlatformError> {
    let mut args = std::env::args().skip(1);
    if args.next().as_deref() == Some("--render-previews")
        && let Some(dir) = args.next()
    {
        if let Err(error) = preview::render_all(std::path::Path::new(&dir)) {
            eprintln!("preview render failed: {error}");
            std::process::exit(1);
        }
        return Ok(());
    }

    let window = DemoWindow::new()?;
    let prefs = Arc::new(Mutex::new(preferences::load()));
    let initial_prefs = prefs.lock().map(|p| p.clone()).unwrap_or_default();

    apply_preferences(&window, &initial_prefs);

    let state = Arc::new(Mutex::new(view::State::new(view::TimeRange::from_index(
        initial_prefs.default_range,
    ))));

    let apply_action = {
        let state = state.clone();
        let weak = window.as_weak();
        move |action| {
            if let Some(window) = weak.upgrade()
                && let Ok(mut state) = state.lock()
            {
                state.apply(action, &window);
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
    let chart_resize_state = state.clone();
    let chart_resize_window = window.as_weak();
    window.on_chart_resized(move |w, h| {
        if w > 0
            && h > 0
            && let Some(window) = chart_resize_window.upgrade()
            && let Ok(mut state) = chart_resize_state.lock()
        {
            let next = (w as u32, h as u32);
            if state.chart_logical_size != next {
                state.apply(view::Action::ResizeChart(w, h), &window);
                state.render(&window);
            }
        }
    });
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
    let sub_quota_resize_state = state.clone();
    let sub_quota_resize_window = window.as_weak();
    window.on_sub_quota_chart_resized(move |w, h| {
        if w > 0
            && h > 0
            && let Some(window) = sub_quota_resize_window.upgrade()
            && let Ok(mut state) = sub_quota_resize_state.lock()
        {
            let next = (w as u32, h as u32);
            if state.sub_quota_chart_size != next {
                state.apply(view::Action::ResizeSubQuotaChart(w, h), &window);
                state.render(&window);
            }
        }
    });
    let sub_trend_resize_state = state.clone();
    let sub_trend_resize_window = window.as_weak();
    window.on_sub_trend_chart_resized(move |w, h| {
        if w > 0
            && h > 0
            && let Some(window) = sub_trend_resize_window.upgrade()
            && let Ok(mut state) = sub_trend_resize_state.lock()
        {
            let next = (w as u32, h as u32);
            if state.sub_trend_chart_size != next {
                state.apply(view::Action::ResizeSubTrendChart(w, h), &window);
                state.render(&window);
            }
        }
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
    let on_chat_resize = apply_action;
    window.on_chat_chart_resized(move |w, h| {
        on_chat_resize(view::Action::ResizeChatChart(w, h));
    });

    wire_preferences(&window, &prefs, &state);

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
    let settings_window = window.as_weak();
    let settings_state = state.clone();
    let settings_prefs = prefs.clone();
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
                let _ = change_url.send(base);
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
    thread::spawn(move || {
        backend::poll(base, changes, move |source_base, update| {
            let state = poll_state.clone();
            poll_window
                .upgrade_in_event_loop(move |window| {
                    apply_update(&window, &state, &source_base, update);
                })
                .is_ok()
        });
    });

    window.run()
}

/// Applies loaded theme mode, UI scale, and default time range to the Slint window.
fn apply_preferences(window: &DemoWindow, prefs: &preferences::UiPreferences) {
    let theme = window.global::<Theme>();
    theme.set_mode(prefs.theme_mode);
    theme.set_scale(prefs.ui_scale);
    window.set_default_range(prefs.default_range);
    window.set_time_range(prefs.default_range);
}

/// Connects theme, UI scaling, and default range callbacks to atomic disk persistence.
fn wire_preferences(
    window: &DemoWindow,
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
    window: &DemoWindow,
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
