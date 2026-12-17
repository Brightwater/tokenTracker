mod cards;
mod period;

use super::{
    State,
    buckets::{TrendBucket, build_trend_chart},
    list,
};
use crate::{DemoWindow, Theme};
use chrono::{DateTime, Local, Utc};
use slint::ComponentHandle;

impl State {
    /// Populates all Overview KPIs, trend chart, heatmap, top models, and recent chats.
    pub(super) fn render_overview(&mut self, window: &DemoWindow, now: DateTime<Utc>) {
        window.set_ov_period_label(self.range.label().into());

        let today_local = now.with_timezone(&Local).date_naive();
        let daily_map = self.build_daily_map(today_local);
        let summary = self.compute_period_summary(now, today_local, &daily_map);
        let grouped_chats = self.group_chats_by_recency();

        self.render_current_activity_card(window, now, &grouped_chats);
        cards::render_tokens_card(window, summary.tokens, today_local, &daily_map);
        self.render_top_subscription_card(window, now);
        cards::render_cache_card(window, summary.tokens);

        self.render_overview_trend_chart(window, &summary.series);
        window.set_ov_top_models(list(cards::build_top_models(summary.models)));
        window.set_ov_heatmap(list(cards::build_heatmap(today_local, &daily_map)));

        let (recent_ids, recent_rows) = cards::build_recent_chats(&grouped_chats, now);
        self.recent_chats = recent_ids;
        window.set_ov_recent_chats(list(recent_rows));
    }

    /// Rasterizes and binds the main Usage Trend chart for the selected Overview time range.
    fn render_overview_trend_chart(&self, window: &DemoWindow, series: &[TrendBucket]) {
        let theme_mode = window.global::<Theme>().get_mode();
        let dpr = window.window().scale_factor().max(1.0);
        let phys_w = (self.chart_logical_size.0 as f32 * dpr).round() as u32;
        let phys_h = (self.chart_logical_size.1 as f32 * dpr).round() as u32;
        let (trend_image, trend_points, trend_y_ticks) =
            build_trend_chart(series, self.chart_show_usd, theme_mode, phys_w, phys_h, dpr);
        window.set_ov_chart_show_usd(self.chart_show_usd);
        window.set_ov_trend_image(trend_image);
        window.set_ov_trend_points(list(trend_points));
        window.set_ov_trend_y_ticks(list(trend_y_ticks));
    }
}
