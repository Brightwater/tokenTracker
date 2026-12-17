mod charts;

use super::{
    State, add_tokens, cache_rate_text, compact, format_reset, format_usd, format_usd_exact, list,
    token_split_text,
};
use crate::{DemoWindow, ModelShareRow, SubscriptionTab, SubscriptionWindowCard};
use chrono::{DateTime, Utc};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use token_tracker_protocol::{Tokens, dashboard::QuotaPoint};

/// Canonical identity of one selectable subscription (provider + account/model-group).
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct SubscriptionKey {
    pub(super) provider: String,
    pub(super) account: String,
}

impl State {
    /// Populates the Subscriptions view for all tracked subscriptions and the active selection.
    pub(super) fn render_subscriptions(&mut self, window: &DemoWindow, now: DateTime<Utc>) {
        let ordered = self.ordered_subscriptions();
        let tabs: Vec<SubscriptionTab> = ordered
            .iter()
            .map(|k| SubscriptionTab {
                label: format!("{} · {}", k.provider, k.account).into(),
                sublabel: k.provider.clone().into(),
            })
            .collect();
        window.set_sub_tabs(list(tabs));

        if ordered.is_empty() {
            clear_subscriptions_view(window);
            return;
        }

        if self.selected_subscription >= ordered.len() {
            self.selected_subscription = 0;
        }
        window.set_sub_selected_tab(self.selected_subscription as i32);
        window.set_sub_range(self.sub_range.to_index());
        window.set_sub_chart_show_usd(self.sub_chart_show_usd);

        let active = &ordered[self.selected_subscription];
        window.set_sub_title(format!("{} · {}", active.provider, active.account).into());

        let values: Vec<_> = self
            .data
            .subscription_values
            .iter()
            .filter(|v| v.provider == active.provider && v.account == active.account)
            .collect();
        render_value_kpis(window, &values);

        let mut by_window: BTreeMap<String, Vec<&QuotaPoint>> = BTreeMap::new();
        for q in &self.data.quota {
            if q.provider == active.provider && q.account == active.account {
                by_window.entry(q.window.clone()).or_default().push(q);
            }
        }
        render_window_cards(window, &by_window, &values, now);

        self.render_subscription_quota_charts(window, &by_window, now);
        self.render_subscription_trend_chart(window, active, now);
        self.render_subscription_models(window, active);
    }

    /// Collects all tracked subscriptions and ranks them by value estimates and utilization.
    fn ordered_subscriptions(&self) -> Vec<SubscriptionKey> {
        let mut keys: BTreeSet<SubscriptionKey> = BTreeSet::new();
        for q in &self.data.quota {
            keys.insert(SubscriptionKey {
                provider: q.provider.clone(),
                account: q.account.clone(),
            });
        }
        for v in &self.data.subscription_values {
            keys.insert(SubscriptionKey {
                provider: v.provider.clone(),
                account: v.account.clone(),
            });
        }

        let mut ordered: Vec<SubscriptionKey> = keys.into_iter().collect();
        ordered.sort_by(|a, b| {
            let score = |k: &SubscriptionKey| -> (bool, i64, i64) {
                let has_val = self
                    .data
                    .subscription_values
                    .iter()
                    .any(|v| v.provider == k.provider && v.account == k.account);
                let obs_cents = self
                    .data
                    .subscription_values
                    .iter()
                    .filter(|v| v.provider == k.provider && v.account == k.account)
                    .map(|v| (v.observed_usd * 100.0) as i64)
                    .max()
                    .unwrap_or(0);
                let max_used = self
                    .data
                    .quota
                    .iter()
                    .filter(|q| q.provider == k.provider && q.account == k.account)
                    .map(|q| (q.used * 10.0) as i64)
                    .max()
                    .unwrap_or(0);
                (has_val, obs_cents, max_used)
            };
            score(b).cmp(&score(a)).then_with(|| a.cmp(b))
        });
        ordered
    }

    /// Aggregates matched chats into token KPIs, cache efficiency, and the Models Used list.
    fn render_subscription_models(&self, window: &DemoWindow, active: &SubscriptionKey) {
        let mut sub_tokens = Tokens::default();
        let mut models: HashMap<String, (Tokens, f64, bool)> = HashMap::new();
        for chat in &self.data.chats {
            if charts::chat_matches_subscription(
                &chat.chat.client,
                &chat.model,
                chat.provider.as_deref(),
                &active.provider,
                &active.account,
            ) {
                sub_tokens = add_tokens(sub_tokens, chat.tokens);
                let entry =
                    models
                        .entry(chat.model.clone())
                        .or_insert((Tokens::default(), 0.0, false));
                entry.0 = add_tokens(entry.0, chat.tokens);
                if let Some(usd) = chat.usd {
                    entry.1 += usd;
                    entry.2 = true;
                }
            }
        }

        window.set_sub_tokens(compact(sub_tokens.total()).into());
        window.set_sub_tokens_note(token_split_text(sub_tokens).into());
        window.set_sub_cache_rate(cache_rate_text(sub_tokens).into());
        window.set_sub_cache_note(format!("{} models matched", models.len()).into());

        let mut model_rows: Vec<(String, Tokens, Option<f64>)> = models
            .into_iter()
            .map(|(name, (tok, usd, has_usd))| (name, tok, has_usd.then_some(usd)))
            .collect();
        model_rows.sort_by_key(|m| std::cmp::Reverse(m.1.total()));
        let peak = model_rows.first().map(|m| m.1.total().max(1)).unwrap_or(1) as f32;

        window.set_sub_models(list(
            model_rows
                .into_iter()
                .take(8)
                .map(|(name, tok, usd)| ModelShareRow {
                    name: name.into(),
                    provider: "".into(),
                    tokens_text: compact(tok.total()).into(),
                    usd_text: format_usd(usd).into(),
                    share: (tok.total() as f32 / peak).clamp(0.0, 1.0),
                })
                .collect(),
        ));
    }
}

/// Resets all Subscriptions page properties when no quota or subscription data exists yet.
fn clear_subscriptions_view(window: &DemoWindow) {
    window.set_sub_selected_tab(0);
    window.set_sub_title("No subscriptions tracked".into());
    window.set_sub_subtitle("Quota readings will appear here once collectors report them".into());
    window.set_sub_est_monthly("—".into());
    window.set_sub_est_monthly_note("No quota samples yet".into());
    window.set_sub_est_monthly_badge("".into());
    window.set_sub_est_monthly_warn(false);
    window.set_sub_observed_value("$0.00".into());
    window.set_sub_observed_note("Matched API equivalent".into());
    window.set_sub_tokens("0".into());
    window.set_sub_tokens_note("In 0 · Out 0 · Cached 0".into());
    window.set_sub_cache_rate("—".into());
    window.set_sub_cache_note("No matched models yet".into());
    window.set_sub_windows(list(Vec::new()));
    window.set_sub_quota_primary_label("".into());
    window.set_sub_quota_secondary_label("".into());
    window.set_sub_burn_subtitle("".into());
    window.set_sub_burn_image(slint::Image::default());
    window.set_sub_burn_points(list(Vec::new()));
    window.set_sub_burn_y_ticks(list(Vec::new()));
    window.set_sub_cum_subtitle("".into());
    window.set_sub_cum_image(slint::Image::default());
    window.set_sub_cum_points(list(Vec::new()));
    window.set_sub_cum_y_ticks(list(Vec::new()));
    window.set_sub_trend_subtitle("".into());
    window.set_sub_trend_image(slint::Image::default());
    window.set_sub_trend_points(list(Vec::new()));
    window.set_sub_trend_y_ticks(list(Vec::new()));
    window.set_sub_models(list(Vec::new()));
}

/// Populates the estimated monthly value and observed API equivalent KPI cards for one subscription.
fn render_value_kpis(
    window: &DemoWindow,
    values: &[&token_tracker_protocol::dashboard::SubscriptionValue],
) {
    let primary_val = values
        .iter()
        .find(|v| v.monthly_usd.is_some())
        .or_else(|| values.first())
        .copied();

    if let Some(val) = primary_val {
        let main_text = val
            .monthly_usd
            .map(|m| format!("{}/mo", format_usd_exact(m)))
            .unwrap_or_else(|| format!("{}/win", format_usd_exact(val.full_window_usd)));
        window.set_sub_est_monthly(main_text.into());
        let corr_note = val
            .correlation
            .map(|r| format!(" · r={r:.2}"))
            .unwrap_or_default();
        window.set_sub_est_monthly_note(
            format!(
                "{} samples · {:.1}% observed{corr_note}",
                val.sample_count, val.observed_points
            )
            .into(),
        );
        if val.warning.is_some() {
            window.set_sub_est_monthly_badge("Low conf.".into());
            window.set_sub_est_monthly_warn(true);
        } else {
            window.set_sub_est_monthly_badge("Reliable".into());
            window.set_sub_est_monthly_warn(false);
        }
        window.set_sub_observed_value(format_usd_exact(val.observed_usd).into());
        window.set_sub_observed_note(
            format!(
                "Across {} window ({:.1}% used)",
                val.window, val.observed_points
            )
            .into(),
        );
    } else {
        window.set_sub_est_monthly("—".into());
        window.set_sub_est_monthly_note("Needs more quota movement to extrapolate".into());
        window.set_sub_est_monthly_badge("".into());
        window.set_sub_est_monthly_warn(false);
        window.set_sub_observed_value("$0.00".into());
        window.set_sub_observed_note("Waiting for matched chat deltas".into());
    }
}

/// Builds per-window quota summary cards (e.g. 5h and Weekly) for the active subscription.
fn render_window_cards(
    window: &DemoWindow,
    by_window: &BTreeMap<String, Vec<&QuotaPoint>>,
    values: &[&token_tracker_protocol::dashboard::SubscriptionValue],
    now: DateTime<Utc>,
) {
    let mut window_cards = Vec::new();
    for (win_name, pts) in by_window {
        let Some(latest) = pts.iter().max_by_key(|p| p.time_ms) else {
            continue;
        };
        let matched_val = values.iter().find(|v| v.window == *win_name);
        let full_usd = matched_val
            .map(|v| format!("Est. 100%: {}", format_usd_exact(v.full_window_usd)))
            .unwrap_or_else(|| "Est. 100%: —".into());
        let monthly_usd = matched_val
            .and_then(|v| v.monthly_usd)
            .map(|m| format!("{}/mo", format_usd_exact(m)))
            .unwrap_or_default();
        let warning = matched_val
            .and_then(|v| v.warning.clone())
            .unwrap_or_default();

        window_cards.push(SubscriptionWindowCard {
            window_label: win_name.clone().into(),
            used_text: format!("{:.1}%", latest.used).into(),
            progress: (latest.used / 100.0) as f32,
            reset_text: format_reset(latest.reset_ms, now).into(),
            full_window_usd: full_usd.into(),
            monthly_usd: monthly_usd.into(),
            warning: warning.into(),
        });
    }
    window.set_sub_subtitle(format!("{} tracked quota window(s)", window_cards.len()).into());
    window.set_sub_windows(list(window_cards));
}
