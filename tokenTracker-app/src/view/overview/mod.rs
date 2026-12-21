mod cards;
mod period;

use super::{
    State,
    buckets::{
        TrendBucket, build_chat_summaries, build_model_share_rows, build_trend_chart,
        physical_chart_size,
    },
    list,
};
use crate::{AppWindow, Theme};
use chrono::{DateTime, Local, Utc};
use slint::ComponentHandle;

impl State {
    /// Populates all Overview KPIs, trend chart, heatmap, top models, and recent chats.
    pub(super) fn render_overview(&mut self, window: &AppWindow, now: DateTime<Utc>) {
        window.set_ov_period_label(self.range.label().into());

        let today_local = now.with_timezone(&Local).date_naive();
        let daily_map = self.build_daily_map(today_local);
        let summary = self.compute_period_summary(now, today_local, &daily_map);
        let mut grouped_chats = build_chat_summaries(&self.data, now);
        grouped_chats.sort_by_key(|row| std::cmp::Reverse(row.last_active_ms));

        self.render_current_activity_card(window, now, &grouped_chats);
        cards::render_tokens_card(window, summary.tokens, today_local, &daily_map);
        self.render_top_subscription_card(window, now);
        cards::render_cache_card(window, summary.tokens);

        self.render_overview_trend_chart(window, &summary.series);
        window.set_ov_top_models(list(build_model_share_rows(summary.models, 6)));
        window.set_ov_heatmap(list(cards::build_heatmap(today_local, &daily_map)));

        let (recent_ids, recent_rows) =
            cards::build_recent_chats(&grouped_chats, &self.data.estimates, now);
        self.recent_chats = recent_ids;
        window.set_ov_recent_chats(list(recent_rows));
    }

    /// Rasterizes and binds the main Usage Trend chart for the selected Overview time range.
    fn render_overview_trend_chart(&self, window: &AppWindow, series: &[TrendBucket]) {
        let theme_mode = window.global::<Theme>().get_mode();
        let (phys_w, phys_h, dpr) = physical_chart_size(window, self.chart_logical_size);
        let (trend_image, trend_points, trend_y_ticks) =
            build_trend_chart(series, self.chart_show_usd, theme_mode, phys_w, phys_h, dpr);
        window.set_ov_chart_show_usd(self.chart_show_usd);
        window.set_ov_trend_image(trend_image);
        window.set_ov_trend_points(list(trend_points));
        window.set_ov_trend_y_ticks(list(trend_y_ticks));
    }
}
