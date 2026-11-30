use crate::{DemoWindow, Theme, view};
use slint::{
    ComponentHandle, PhysicalSize, Rgb8Pixel,
    platform::{
        Platform, PlatformError, WindowAdapter,
        software_renderer::{MinimalSoftwareWindow, RepaintBufferType},
    },
};
use std::{fs, io::Write, path::Path, rc::Rc};
use token_tracker_demo::connection;
use token_tracker_protocol::dashboard::Dashboard;

/// Headless Slint platform backed by one software-rendered window for screenshot previews.
struct PreviewPlatform {
    window: Rc<MinimalSoftwareWindow>,
}

impl Platform for PreviewPlatform {
    /// Returns the single offscreen software window adapter.
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, PlatformError> {
        Ok(self.window.clone())
    }
}

/// Renders headless PPM screenshots of all views, themes, and scales into `out_dir`.
pub fn render_all(out_dir: &Path) -> Result<(), Box<dyn std::error::Error>> {
    fs::create_dir_all(out_dir)?;

    let sw_window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    let width: u32 = 1240;
    let height: u32 = 820;
    sw_window.set_size(PhysicalSize::new(width, height));

    slint::platform::set_platform(Box::new(PreviewPlatform {
        window: sw_window.clone(),
    }))?;

    let window = DemoWindow::new()?;
    let url = connection::load()
        .unwrap_or_else(|_| reqwest::Url::parse(connection::DEFAULT).expect("valid loopback URL"));
    let base = url.as_str().trim_end_matches('/').to_owned();
    let (host, port) = connection::fields(&url);
    window.set_source(base.clone().into());
    window.set_saved_host(host.into());
    window.set_saved_port(port.into());

    let dashboard = fetch_live_dashboard(&base);
    window.set_online(dashboard.is_some());
    window.set_status(
        if dashboard.is_some() {
            "Live"
        } else {
            "Offline"
        }
        .into(),
    );

    let state = std::rc::Rc::new(std::cell::RefCell::new(view::State::new(
        view::TimeRange::Week,
    )));
    if let Some(data) = dashboard {
        state.borrow_mut().data = data;
    }

    let resize_state = state.clone();
    let resize_window = window.as_weak();
    window.on_chart_resized(move |w, h| {
        if w > 0
            && h > 0
            && let Some(window) = resize_window.upgrade()
        {
            let next = (w as u32, h as u32);
            let mut st = resize_state.borrow_mut();
            if st.chart_logical_size != next {
                st.apply(view::Action::ResizeChart(w, h), &window);
                st.render(&window);
            }
        }
    });
    state.borrow_mut().render(&window);

    let captures: &[(&str, i32, i32, f32)] = &[
        ("01-overview-dark.ppm", 0, 1, 1.0),
        ("02-overview-light.ppm", 0, 0, 1.0),
        ("03-overview-oled.ppm", 0, 2, 1.0),
        ("04-overview-scale-125.ppm", 0, 1, 1.25),
        ("05-subscriptions-dark.ppm", 1, 1, 1.0),
        ("06-chats-dark.ppm", 2, 1, 1.0),
        ("07-settings-dark.ppm", 3, 1, 1.0),
    ];

    let mut buffer = vec![Rgb8Pixel::new(0, 0, 0); (width * height) as usize];
    for &(filename, page, theme_mode, scale) in captures {
        window.set_active_page(page);
        let theme = window.global::<Theme>();
        theme.set_mode(theme_mode);
        theme.set_scale(scale);
        state.borrow_mut().render(&window);

        slint::platform::update_timers_and_animations();
        sw_window.draw_if_needed(|renderer| {
            renderer.render(&mut buffer, width as usize);
        });
        // Second pass picks up any 1:1 chart re-render triggered by initial layout sizing.
        slint::platform::update_timers_and_animations();
        sw_window.draw_if_needed(|renderer| {
            renderer.render(&mut buffer, width as usize);
        });
        write_ppm(&out_dir.join(filename), width, height, &buffer)?;
    }

    // Extra capture: 30D Overview in API $ mode (dense spline + peak/latest callouts)
    window.set_active_page(0);
    let theme = window.global::<Theme>();
    theme.set_mode(1);
    theme.set_scale(1.0);
    {
        let mut st = state.borrow_mut();
        st.apply(view::Action::Range(view::TimeRange::Month), &window);
        st.apply(view::Action::ToggleChartMode(true), &window);
        st.render(&window);
    }
    slint::platform::update_timers_and_animations();
    sw_window.draw_if_needed(|renderer| {
        renderer.render(&mut buffer, width as usize);
    });
    slint::platform::update_timers_and_animations();
    sw_window.draw_if_needed(|renderer| {
        renderer.render(&mut buffer, width as usize);
    });
    write_ppm(
        &out_dir.join("08-overview-30d-usd.ppm"),
        width,
        height,
        &buffer,
    )?;
    Ok(())
}

/// Fetches a live dashboard snapshot from the configured aggregator for realistic previews.
fn fetch_live_dashboard(base: &str) -> Option<Dashboard> {
    let client = reqwest::blocking::Client::builder()
        .timeout(std::time::Duration::from_secs(5))
        .build()
        .ok()?;
    client
        .get(format!("{base}/v1/dashboard"))
        .send()
        .ok()?
        .error_for_status()
        .ok()?
        .json()
        .ok()
}

/// Writes an RGB8 pixel buffer to a binary PPM (P6) image file.
fn write_ppm(
    path: &Path,
    width: u32,
    height: u32,
    pixels: &[Rgb8Pixel],
) -> Result<(), std::io::Error> {
    let mut file = fs::File::create(path)?;
    write!(file, "P6\n{width} {height}\n255\n")?;
    let mut bytes = Vec::with_capacity(pixels.len() * 3);
    for px in pixels {
        bytes.push(px.r);
        bytes.push(px.g);
        bytes.push(px.b);
    }
    file.write_all(&bytes)
}
