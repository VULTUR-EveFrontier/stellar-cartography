//! Distance consensus from independent player accounts and trusted scouts.

use std::collections::{BTreeMap, HashMap, HashSet};

use super::geometry::CONSENSUS_AGREE_LY;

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

pub fn normalize_subject(subject: &str) -> String {
    subject.trim().to_ascii_lowercase()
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

fn agrees(a: f64, b: f64) -> bool {
    (a - b).abs() <= CONSENSUS_AGREE_LY + 1e-9
}

/// Largest cluster of account medians that agree within 0.1 ly.
fn largest_agreeing_cluster(values: &[f64]) -> Vec<f64> {
    let mut best = Vec::new();
    for &pivot in values {
        let cluster: Vec<f64> = values.iter().copied().filter(|v| agrees(*v, pivot)).collect();
        if cluster.len() > best.len() {
            best = cluster;
        }
    }
    best
}

/// Build canonical consensus edges from raw observations.
///
/// Precedence:
/// 1. Subjects are normalized (trim + lowercase). Each account contributes its median reading.
/// 2. `conflict` if two trusted scouts disagree by more than 0.1 ly.
/// 3. `conflict` if a trusted scout disagrees by more than 0.1 ly with a >=2-account agreeing cluster.
/// 4. `confirmed` if at least one trusted scout submitted the pair and there is no conflict.
///    Untrusted outliers are ignored and cannot block a trusted scout.
/// 5. Otherwise `confirmed` if >= 2 distinct accounts agree within 0.1 ly and no account-level
///    disagreement exceeds 0.1 ly.
/// 6. Otherwise `unconfirmed` (including a lone untrusted reading).
///
/// The stored distance is the median of trusted readings when any trusted scout is present,
/// otherwise the median of the agreeing accounts.
pub fn build_consensus(observations: &[DistanceObservation]) -> Vec<ConsensusEdge> {
    build_consensus_with_trusted(observations, &HashSet::new())
}

pub fn build_consensus_with_trusted(
    observations: &[DistanceObservation],
    trusted_scouts: &HashSet<String>,
) -> Vec<ConsensusEdge> {
    let trusted: HashSet<String> = trusted_scouts.iter().map(|s| normalize_subject(s)).collect();
    let mut grouped: BTreeMap<(u32, u32), HashMap<String, Vec<f64>>> = BTreeMap::new();
    for obs in observations {
        if obs.observer_system_id == obs.target_system_id {
            continue;
        }
        let pair = canonical_pair(obs.observer_system_id, obs.target_system_id);
        grouped
            .entry(pair)
            .or_default()
            .entry(normalize_subject(&obs.submitted_by))
            .or_default()
            .push(obs.distance_ly);
    }

    let mut edges = Vec::new();
    for ((a_id, b_id), accounts) in grouped {
        let mut account_medians: Vec<(String, f64)> = accounts
            .into_iter()
            .map(|(account, mut readings)| (account, median(&mut readings)))
            .collect();
        if account_medians.is_empty() {
            continue;
        }

        let trusted_vals: Vec<f64> = account_medians
            .iter()
            .filter(|(account, _)| trusted.contains(account))
            .map(|(_, value)| *value)
            .collect();
        let all_vals: Vec<f64> = account_medians.iter().map(|(_, value)| *value).collect();
        let cluster = largest_agreeing_cluster(&all_vals);
        let cluster_median = if cluster.is_empty() {
            median(&mut all_vals.clone())
        } else {
            median(&mut cluster.clone())
        };

        let trusted_conflict = trusted_vals.iter().enumerate().any(|(i, a)| {
            trusted_vals.iter().skip(i + 1).any(|b| !agrees(*a, *b))
        });
        let trusted_vs_consensus = cluster.len() >= 2
            && trusted_vals.iter().any(|value| !agrees(*value, cluster_median));
        let untrusted_only_conflict = trusted_vals.is_empty() && {
            let min = all_vals.iter().copied().fold(f64::INFINITY, f64::min);
            let max = all_vals.iter().copied().fold(f64::NEG_INFINITY, f64::max);
            max - min > CONSENSUS_AGREE_LY + 1e-9
        };

        let status = if trusted_conflict || trusted_vs_consensus || untrusted_only_conflict {
            ConsensusStatus::Conflict
        } else if !trusted_vals.is_empty() || cluster.len() >= 2 {
            ConsensusStatus::Confirmed
        } else {
            ConsensusStatus::Unconfirmed
        };

        let mut estimate_vals = if !trusted_vals.is_empty() && status != ConsensusStatus::Conflict {
            trusted_vals.clone()
        } else if cluster.len() >= 2 {
            cluster.clone()
        } else {
            all_vals.clone()
        };
        let agreeing = if status == ConsensusStatus::Confirmed {
            if !trusted_vals.is_empty() {
                trusted_vals.len() as u32
            } else {
                cluster.len() as u32
            }
        } else {
            all_vals.len() as u32
        };

        account_medians.clear();

        edges.push(ConsensusEdge {
            a_id,
            b_id,
            distance_ly: median(&mut estimate_vals),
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

    #[test]
    fn single_trusted_scout_confirms_without_second_account() {
        let trusted = ["0xscout".to_string()].into_iter().collect();
        let edges = build_consensus_with_trusted(&[obs(1, 2, 4.2, "0xScout")], &trusted);
        assert_eq!(edges[0].status, ConsensusStatus::Confirmed);
        assert!((edges[0].distance_ly - 4.2).abs() < 1e-9);
    }

    #[test]
    fn lone_untrusted_user_stays_unconfirmed_even_with_trusted_list() {
        let trusted = ["0xscout".to_string()].into_iter().collect();
        let edges = build_consensus_with_trusted(&[obs(1, 2, 4.2, "0xtroll")], &trusted);
        assert_eq!(edges[0].status, ConsensusStatus::Unconfirmed);
    }

    #[test]
    fn untrusted_troll_cannot_block_trusted_scout() {
        let trusted = ["0xscout".to_string()].into_iter().collect();
        let edges = build_consensus_with_trusted(
            &[obs(1, 2, 4.2, "0xscout"), obs(1, 2, 9.9, "0xtroll")],
            &trusted,
        );
        assert_eq!(edges[0].status, ConsensusStatus::Confirmed);
        assert!((edges[0].distance_ly - 4.2).abs() < 1e-9);
    }

    #[test]
    fn disagreeing_trusted_scouts_flag_conflict() {
        let trusted = ["0xscout-a".to_string(), "0xscout-b".to_string()]
            .into_iter()
            .collect();
        let edges = build_consensus_with_trusted(
            &[obs(1, 2, 4.2, "0xscout-a"), obs(1, 2, 4.5, "0xscout-b")],
            &trusted,
        );
        assert_eq!(edges[0].status, ConsensusStatus::Conflict);
    }
}
