//! Distance consensus from independent player accounts.

use std::collections::{BTreeMap, HashMap};

use super::geometry::{CONSENSUS_AGREE_LY, ROUNDING_LY};

#[derive(Debug, Clone)]
pub struct DistanceObservation {
    pub observer_system_id: u32,
    pub target_system_id: u32,
    pub distance_ly: f64,
    pub submitted_by: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConsensusStatus {
    Confirmed,
    Unconfirmed,
    Conflict,
}

impl ConsensusStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Confirmed => "confirmed",
            Self::Unconfirmed => "unconfirmed",
            Self::Conflict => "conflict",
        }
    }
}

#[derive(Debug, Clone)]
pub struct ConsensusEdge {
    pub a_id: u32,
    pub b_id: u32,
    pub distance_ly: f64,
    pub agreeing_accounts: u32,
    pub status: ConsensusStatus,
}

pub fn canonical_pair(a: u32, b: u32) -> (u32, u32) {
    if a < b {
        (a, b)
    } else {
        (b, a)
    }
}

fn median(values: &mut [f64]) -> f64 {
    values.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let n = values.len();
    if n == 0 {
        0.0
    } else if n % 2 == 1 {
        values[n / 2]
    } else {
        (values[n / 2 - 1] + values[n / 2]) / 2.0
    }
}

/// Build canonical consensus edges from raw observations.
///
/// A pair is `confirmed` when at least two distinct `submitted_by` accounts
/// agree within 0.1 ly. It is `conflict` when account-level readings disagree
/// by more than 0.1 ly. The stored distance is the median of per-account medians.
pub fn build_consensus(observations: &[DistanceObservation]) -> Vec<ConsensusEdge> {
    let mut grouped: BTreeMap<(u32, u32), HashMap<String, Vec<f64>>> = BTreeMap::new();
    for obs in observations {
        if obs.observer_system_id == obs.target_system_id {
            continue;
        }
        let pair = canonical_pair(obs.observer_system_id, obs.target_system_id);
        grouped
            .entry(pair)
            .or_default()
            .entry(obs.submitted_by.clone())
            .or_default()
            .push(obs.distance_ly);
    }

    let mut edges = Vec::new();
    for ((a_id, b_id), accounts) in grouped {
        let mut account_medians = Vec::new();
        for (_account, mut readings) in accounts {
            account_medians.push(median(&mut readings));
        }
        if account_medians.is_empty() {
            continue;
        }
        let min = account_medians
            .iter()
            .copied()
            .fold(f64::INFINITY, f64::min);
        let max = account_medians
            .iter()
            .copied()
            .fold(f64::NEG_INFINITY, f64::max);
        let status = if max - min > CONSENSUS_AGREE_LY + 1e-9 {
            ConsensusStatus::Conflict
        } else if account_medians.len() >= 2 {
            ConsensusStatus::Confirmed
        } else {
            ConsensusStatus::Unconfirmed
        };

        // Robust estimate: median of agreeing accounts. On conflict, still
        // record the overall median so operators can inspect the pair.
        let agreeing = if status == ConsensusStatus::Conflict {
            account_medians.len() as u32
        } else {
            let mut agreeing_vals: Vec<f64> = account_medians
                .iter()
                .copied()
                .filter(|v| (*v - median(&mut account_medians.clone())).abs() <= ROUNDING_LY)
                .collect();
            if agreeing_vals.is_empty() {
                agreeing_vals = account_medians.clone();
            }
            agreeing_vals.len() as u32
        };

        edges.push(ConsensusEdge {
            a_id,
            b_id,
            distance_ly: median(&mut account_medians),
            agreeing_accounts: agreeing,
            status,
        });
    }
    edges
}

#[cfg(test)]
mod tests {
    use super::*;

    fn obs(a: u32, b: u32, d: f64, who: &str) -> DistanceObservation {
        DistanceObservation {
            observer_system_id: a,
            target_system_id: b,
            distance_ly: d,
            submitted_by: who.to_string(),
        }
    }

    #[test]
    fn two_accounts_within_tenth_are_confirmed() {
        let edges = build_consensus(&[
            obs(2, 1, 10.0, "acct-a"),
            obs(1, 2, 10.1, "acct-b"),
        ]);
        assert_eq!(edges.len(), 1);
        assert_eq!(edges[0].a_id, 1);
        assert_eq!(edges[0].b_id, 2);
        assert_eq!(edges[0].status, ConsensusStatus::Confirmed);
        assert!(edges[0].agreeing_accounts >= 2);
    }

    #[test]
    fn disagreement_beyond_tenth_is_conflict() {
        let edges = build_consensus(&[
            obs(1, 2, 10.0, "acct-a"),
            obs(1, 2, 10.3, "acct-b"),
        ]);
        assert_eq!(edges[0].status, ConsensusStatus::Conflict);
    }

    #[test]
    fn single_account_stays_unconfirmed() {
        let edges = build_consensus(&[obs(1, 2, 4.2, "acct-a")]);
        assert_eq!(edges[0].status, ConsensusStatus::Unconfirmed);
    }
}
