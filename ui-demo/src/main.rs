#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]

mod backend;
mod chart;
mod view;

use backend::Update;
use std::{
    sync::{Arc, Mutex, mpsc},
    thread,
};
use token_tracker_demo::connection;

slint::include_modules!();

/// Opens the native dashboard and routes selections and background updates to its view.
fn main() -> Result<(), slint::PlatformError> {
    let window = DemoWindow::new()?;
    let state = Arc::new(Mutex::new(view::State::overview()));

    let apply_action = {
        let state = state.clone();
        let weak = window.as_weak();
        move |action| {
            if let Some(window) = weak.upgrade()
                && let Ok(mut state) = state.lock()
            {
                state.select(action);
                state.render(&window);
            }
        }
    };

    let on_entry = apply_action.clone();
    window.on_select_entry(move |index| on_entry(view::Action::Chat(index)));
    let on_quota = apply_action.clone();
    window.on_select_quota(move |index| on_quota(view::Action::Quota(index)));
    let on_overview = apply_action.clone();
    window.on_overview(move || on_overview(view::Action::Overview));
    let on_range = apply_action.clone();
    window.on_range(move |long_range| on_range(view::Action::Range(long_range)));
    let on_grouping = apply_action.clone();
    window.on_grouping(move || on_grouping(view::Action::Group));
    let on_rank = apply_action.clone();
    window.on_rank(move |index| on_rank(view::Action::Rank(view::Ranking::from_index(index))));
    window.on_estimate_period(move |index| {
        apply_action(view::Action::EstimatePeriod(
            view::EstimatePeriod::from_index(index),
        ));
    });

    let url = connection::load().unwrap_or_else(|error| {
        window.set_settings_error(error.into());
        window.set_editing(true);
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
                window.set_editing(false);
                window.set_settings_error("".into());
                window.set_online(false);
                window.set_status("Connecting".into());
                if let Ok(mut state) = settings_state.lock() {
                    *state = view::State::overview();
                    state.render(&window);
                }
                let _ = change_url.send(base);
            }
            Err(error) => window.set_settings_error(error.into()),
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
        }
        Update::Connected => window.set_status("Live".into()),
        Update::Offline(message) => window.set_status(message.into()),
    }
}
