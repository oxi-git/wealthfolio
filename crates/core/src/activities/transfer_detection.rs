//! Automatic internal-transfer detection (the "financial nucleus" matcher).
//!
//! Spending neutralization keys off `source_group_id`: two legs that share a
//! group are treated as an internal move and excluded from spending totals (see
//! `wealthfolio-spending`). Activities imported from separate bank files, however,
//! arrive as UNLINKED `TRANSFER_OUT` / `TRANSFER_IN` rows, so an internal transfer
//! between the user's own accounts would otherwise be counted as spending. This
//! module finds the opposite legs of such transfers so a caller can link them.
//!
//! The matcher is pure and deterministic. Persisting the link (assigning a shared
//! `source_group_id`) is the caller's responsibility.

use std::collections::HashSet;

use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

use super::{Activity, ACTIVITY_TYPE_TRANSFER_IN, ACTIVITY_TYPE_TRANSFER_OUT};

/// Tuning for [`detect_internal_transfers`].
#[derive(Debug, Clone)]
pub struct TransferDetectionConfig {
    /// Maximum number of days the two legs may differ by and still match
    /// (the "collision window" — banks often post the two legs on different days).
    pub window_days: i64,
    /// Maximum absolute difference between the two legs' amounts.
    pub amount_tolerance: Decimal,
}

impl Default for TransferDetectionConfig {
    fn default() -> Self {
        Self {
            window_days: 5,
            amount_tolerance: Decimal::new(1, 2), // 0.01
        }
    }
}

/// How safe a detected match is to act on automatically.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum TransferMatchConfidence {
    /// Same day and exact amount — safe to link automatically.
    High,
    /// Within the date window / amount tolerance but not exact — needs user review.
    NeedsReview,
}

/// A matched pair of opposite transfer legs, identified by activity id.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DetectedTransfer {
    pub transfer_out_id: String,
    pub transfer_in_id: String,
    pub confidence: TransferMatchConfidence,
}

fn transfer_amount(activity: &Activity) -> Option<Decimal> {
    activity.amount.map(|a| a.abs())
}

/// Finds opposite legs of likely internal transfers among UNLINKED cash transfers.
///
/// A `TRANSFER_OUT` matches a `TRANSFER_IN` when both are still ungrouped, sit on
/// different accounts, share a currency, have amounts within `amount_tolerance`,
/// and fall within `window_days` of each other. Matching is greedy and one-to-one:
/// legs are paired nearest-date-first (ties broken by activity id) so the result
/// is deterministic and each leg is used at most once.
pub fn detect_internal_transfers(
    activities: &[Activity],
    config: &TransferDetectionConfig,
) -> Vec<DetectedTransfer> {
    let is_unlinked = |a: &&Activity, ty: &str| {
        a.source_group_id.is_none() && a.effective_type() == ty && a.amount.is_some()
    };

    let mut outs: Vec<&Activity> = activities
        .iter()
        .filter(|a| is_unlinked(a, ACTIVITY_TYPE_TRANSFER_OUT))
        .collect();
    let mut ins: Vec<&Activity> = activities
        .iter()
        .filter(|a| is_unlinked(a, ACTIVITY_TYPE_TRANSFER_IN))
        .collect();

    // Deterministic processing order: by date, then id.
    outs.sort_by(|a, b| (a.effective_date(), &a.id).cmp(&(b.effective_date(), &b.id)));
    ins.sort_by(|a, b| (a.effective_date(), &a.id).cmp(&(b.effective_date(), &b.id)));

    let mut used_in: HashSet<&str> = HashSet::new();
    let mut detected = Vec::new();

    for out in &outs {
        let (Some(out_amount), out_date) = (transfer_amount(out), out.effective_date()) else {
            continue;
        };

        // Among the still-unused inbound legs, pick the nearest by date.
        let mut best: Option<(&Activity, i64)> = None;
        for cand in &ins {
            if used_in.contains(cand.id.as_str())
                || cand.account_id == out.account_id
                || cand.currency != out.currency
            {
                continue;
            }
            let Some(cand_amount) = transfer_amount(cand) else {
                continue;
            };
            if (cand_amount - out_amount).abs() > config.amount_tolerance {
                continue;
            }
            let day_gap = (cand.effective_date() - out_date).num_days().abs();
            if day_gap > config.window_days {
                continue;
            }
            // Nearer date wins; `ins` is sorted so equal gaps keep the earlier leg.
            if best.is_none_or(|(_, best_gap)| day_gap < best_gap) {
                best = Some((cand, day_gap));
            }
        }

        if let Some((matched, gap)) = best {
            used_in.insert(matched.id.as_str());
            // High confidence = same day AND exact amount; everything else is a
            // looser match the user should confirm before it neutralizes spending.
            let exact_amount = transfer_amount(matched) == Some(out_amount);
            let confidence = if gap == 0 && exact_amount {
                TransferMatchConfidence::High
            } else {
                TransferMatchConfidence::NeedsReview
            };
            detected.push(DetectedTransfer {
                transfer_out_id: out.id.clone(),
                transfer_in_id: matched.id.clone(),
                confidence,
            });
        }
    }

    detected
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::activities::ActivityStatus;
    use chrono::{TimeZone, Utc};

    fn tx(
        id: &str,
        account: &str,
        ty: &str,
        amount: i64,
        day: u32,
        currency: &str,
        group: Option<&str>,
    ) -> Activity {
        Activity {
            id: id.to_string(),
            account_id: account.to_string(),
            asset_id: None,
            activity_type: ty.to_string(),
            activity_type_override: None,
            source_type: None,
            subtype: None,
            status: ActivityStatus::Posted,
            activity_date: Utc.with_ymd_and_hms(2024, 1, day, 0, 0, 0).unwrap(),
            settlement_date: None,
            quantity: None,
            unit_price: None,
            amount: Some(Decimal::new(amount, 0)),
            fee: None,
            currency: currency.to_string(),
            fx_rate: None,
            notes: None,
            metadata: None,
            source_system: None,
            source_record_id: None,
            source_group_id: group.map(str::to_string),
            idempotency_key: None,
            import_run_id: None,
            is_user_modified: false,
            needs_review: false,
            created_at: Utc::now(),
            updated_at: Utc::now(),
        }
    }

    #[test]
    fn matches_opposite_legs_across_accounts_high_confidence() {
        // Same day + exact amount → safe to auto-link.
        let acts = vec![
            tx("o1", "A", "TRANSFER_OUT", 100, 10, "EUR", None),
            tx("i1", "B", "TRANSFER_IN", 100, 10, "EUR", None),
        ];
        assert_eq!(
            detect_internal_transfers(&acts, &TransferDetectionConfig::default()),
            vec![DetectedTransfer {
                transfer_out_id: "o1".to_string(),
                transfer_in_id: "i1".to_string(),
                confidence: TransferMatchConfidence::High,
            }]
        );
    }

    #[test]
    fn windowed_match_needs_review() {
        // Within the window but not same-day → flagged for review, not auto-linked.
        let acts = vec![
            tx("o", "A", "TRANSFER_OUT", 100, 10, "EUR", None),
            tx("i", "B", "TRANSFER_IN", 100, 12, "EUR", None), // 2-day gap, exact amount
        ];
        let got = detect_internal_transfers(&acts, &TransferDetectionConfig::default());
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].confidence, TransferMatchConfidence::NeedsReview);
    }

    #[test]
    fn respects_date_window() {
        let cfg = TransferDetectionConfig::default(); // window 5 days
        let near = vec![
            tx("o", "A", "TRANSFER_OUT", 100, 10, "EUR", None),
            tx("i", "B", "TRANSFER_IN", 100, 13, "EUR", None), // 3-day gap
        ];
        assert_eq!(detect_internal_transfers(&near, &cfg).len(), 1);

        let far = vec![
            tx("o", "A", "TRANSFER_OUT", 100, 10, "EUR", None),
            tx("i", "B", "TRANSFER_IN", 100, 20, "EUR", None), // 10-day gap
        ];
        assert!(detect_internal_transfers(&far, &cfg).is_empty());
    }

    #[test]
    fn respects_amount_tolerance() {
        let acts = vec![
            tx("o", "A", "TRANSFER_OUT", 100, 10, "EUR", None),
            tx("i", "B", "TRANSFER_IN", 105, 10, "EUR", None),
        ];
        assert!(detect_internal_transfers(&acts, &TransferDetectionConfig::default()).is_empty());
    }

    #[test]
    fn skips_grouped_same_account_and_other_currency() {
        let cfg = TransferDetectionConfig::default();

        let grouped = vec![
            tx("o", "A", "TRANSFER_OUT", 100, 10, "EUR", Some("g1")),
            tx("i", "B", "TRANSFER_IN", 100, 10, "EUR", Some("g1")),
        ];
        assert!(detect_internal_transfers(&grouped, &cfg).is_empty());

        let same_account = vec![
            tx("o", "A", "TRANSFER_OUT", 100, 10, "EUR", None),
            tx("i", "A", "TRANSFER_IN", 100, 10, "EUR", None),
        ];
        assert!(detect_internal_transfers(&same_account, &cfg).is_empty());

        let other_currency = vec![
            tx("o", "A", "TRANSFER_OUT", 100, 10, "EUR", None),
            tx("i", "B", "TRANSFER_IN", 100, 10, "USD", None),
        ];
        assert!(detect_internal_transfers(&other_currency, &cfg).is_empty());
    }

    #[test]
    fn one_to_one_picks_nearest_date() {
        let acts = vec![
            tx("out", "A", "TRANSFER_OUT", 100, 10, "EUR", None),
            tx("in_far", "B", "TRANSFER_IN", 100, 14, "EUR", None), // gap 4
            tx("in_near", "B", "TRANSFER_IN", 100, 11, "EUR", None), // gap 1
        ];
        assert_eq!(
            detect_internal_transfers(&acts, &TransferDetectionConfig::default()),
            vec![DetectedTransfer {
                transfer_out_id: "out".to_string(),
                transfer_in_id: "in_near".to_string(),
                confidence: TransferMatchConfidence::NeedsReview,
            }]
        );
    }
}
