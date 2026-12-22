use std::collections::HashMap;

use stellar_cartography::solver::consensus::{
    build_consensus, build_consensus_with_trusted, ConsensusStatus, DistanceObservation,
};
use stellar_cartography::solver::geometry::{
    cayley_menger_volume, is_near_coplanar_tetrahedron, round_tenth,
};
use stellar_cartography::solver::solve::{procrustes_rms, solve_from_consensus, PlacementStatus, SolveOptions};

fn dist(a: [f64; 3], b: [f64; 3]) -> f64 {
    let dx = a[0] - b[0];
    let dy = a[1] - b[1];
    let dz = a[2] - b[2];
    (dx * dx + dy * dy + dz * dz).sqrt()
}

fn observations_for(
    truth: &HashMap<u32, [f64; 3]>,
    pairs: &[(u32, u32)],
    accounts: &[&str],
) -> Vec<DistanceObservation> {
    let mut out = Vec::new();
    for &(a, b) in pairs {
        let d = round_tenth(dist(truth[&a], truth[&b]));
        for account in accounts {
            out.push(DistanceObservation {
                observer_system_id: a,
                target_system_id: b,
                distance_ly: d,
                submitted_by: (*account).to_string(),
            });
        }
    }
    out
}

fn complete_pairs(ids: &[u32]) -> Vec<(u32, u32)> {
    let mut pairs = Vec::new();
    for i in 0..ids.len() {
        for j in (i + 1)..ids.len() {
            pairs.push((ids[i], ids[j]));
        }
    }
    pairs
}

fn starfield() -> HashMap<u32, [f64; 3]> {
    HashMap::from([
        (1, [0.0, 0.0, 0.0]),
        (2, [12.0, 0.4, 0.2]),
        (3, [1.5, 11.0, 0.3]),
        (4, [2.0, 1.8, 10.5]),
        (5, [8.0, 7.5, 3.2]),
        (6, [4.5, 3.0, 8.8]),
        (7, [10.2, 2.4, 6.1]),
        (8, [3.3, 9.1, 5.4]),
        (9, [7.7, 1.1, 9.6]),
        (10, [5.5, 6.6, 1.4]),
        (11, [9.4, 8.2, 7.0]),
        (12, [1.2, 4.8, 6.7]),
    ])
}

#[test]
fn synthetic_starfield_places_within_half_light_year() {
    let truth = starfield();
    let ids: Vec<u32> = truth.keys().copied().collect();
    let obs = observations_for(&truth, &complete_pairs(&ids), &["pilot-a", "pilot-b"]);
    let consensus = build_consensus(&obs);
    assert!(consensus.iter().all(|e| e.status == ConsensusStatus::Confirmed));

    let result = solve_from_consensus(
        &consensus,
        &SolveOptions {
            known_system_ids: ids.clone(),
            ..SolveOptions::default()
        },
    );
    assert!(
        result.placed >= 10,
        "expected most stars placed, got {}",
        result.placed
    );

    let mut solved = HashMap::new();
    for system in &result.systems {
        if system.status == PlacementStatus::Placed {
            solved.insert(system.system_id, system.position_ly.unwrap());
        }
    }
    let rms = procrustes_rms(&solved, &truth);
    assert!(rms < 0.5, "RMS {rms} exceeded 0.5 ly");

    for system in &result.systems {
        if system.status == PlacementStatus::Placed {
            assert!(system.uncertainty_ly.unwrap_or(99.0) < 2.0);
        }
    }
}

#[test]
fn coplanar_bootstrap_is_rejected() {
    let truth = HashMap::from([
        (1, [0.0, 0.0, 0.0]),
        (2, [6.0, 0.0, 0.0]),
        (3, [0.0, 8.0, 0.0]),
        (4, [6.0, 8.0, 0.0]),
        (5, [3.0, 4.0, 0.0]),
    ]);
    assert!(is_near_coplanar_tetrahedron(6.0, 8.0, 10.0, 10.0, 8.0, 6.0));
    assert!(cayley_menger_volume(6.0, 8.0, 10.0, 10.0, 8.0, 6.0) < 0.5);

    let ids: Vec<u32> = truth.keys().copied().collect();
    let obs = observations_for(&truth, &complete_pairs(&ids), &["pilot-a", "pilot-b"]);
    let consensus = build_consensus(&obs);
    let result = solve_from_consensus(
        &consensus,
        &SolveOptions {
            known_system_ids: ids,
            ..SolveOptions::default()
        },
    );
    assert_eq!(result.placed, 0, "near-coplanar tetrahedra must not bootstrap");
}

#[test]
fn mirror_ambiguity_is_rejected_without_fourth_reading() {
    // Three anchors in a plane plus a target with only those three readings
    // cannot distinguish the mirror. The solver requires >=4 readings.
    let truth = starfield();
    let ids = vec![1, 2, 3, 4, 5];
    let mut pairs = complete_pairs(&[1, 2, 3, 4]);
    pairs.push((5, 1));
    pairs.push((5, 2));
    pairs.push((5, 3));
    let obs = observations_for(&truth, &pairs, &["pilot-a", "pilot-b"]);
    let consensus = build_consensus(&obs);
    let result = solve_from_consensus(
        &consensus,
        &SolveOptions {
            known_system_ids: ids,
            ..SolveOptions::default()
        },
    );
    let five = result.systems.iter().find(|s| s.system_id == 5).unwrap();
    assert_ne!(five.status, PlacementStatus::Placed);
}

#[test]
fn two_account_consensus_and_conflict_detection() {
    let confirmed = build_consensus(&[
        DistanceObservation {
            observer_system_id: 1,
            target_system_id: 2,
            distance_ly: 8.4,
            submitted_by: "a".into(),
        },
        DistanceObservation {
            observer_system_id: 2,
            target_system_id: 1,
            distance_ly: 8.4,
            submitted_by: "b".into(),
        },
    ]);
    assert_eq!(confirmed[0].status, ConsensusStatus::Confirmed);

    let conflict = build_consensus(&[
        DistanceObservation {
            observer_system_id: 1,
            target_system_id: 2,
            distance_ly: 8.4,
            submitted_by: "a".into(),
        },
        DistanceObservation {
            observer_system_id: 1,
            target_system_id: 2,
            distance_ly: 9.0,
            submitted_by: "b".into(),
        },
    ]);
    assert_eq!(conflict[0].status, ConsensusStatus::Conflict);
}

#[test]
fn propagated_error_above_two_ly_is_rejected() {
    // A well-conditioned bootstrap plus a tight cluster. A distant star measured
    // only from that cluster inherits a large propagated error and must stay unplaced.
    let mut truth = HashMap::from([
        (1, [0.0, 0.0, 0.0]),
        (2, [10.0, 0.2, 0.1]),
        (3, [0.3, 10.0, 0.1]),
        (4, [0.2, 0.3, 10.0]),
        (5, [20.0, 20.0, 0.0]),
        (6, [20.4, 20.1, 0.2]),
        (7, [20.1, 20.5, 0.1]),
        (8, [20.2, 20.2, 0.4]),
    ]);
    truth.insert(9, [20.0, 20.0, 250.0]);
    let mut pairs = complete_pairs(&[1, 2, 3, 4, 5, 6, 7, 8]);
    pairs.extend([(9, 5), (9, 6), (9, 7), (9, 8)]);
    let obs = observations_for(&truth, &pairs, &["pilot-a", "pilot-b"]);
    let consensus = build_consensus(&obs);
    let result = solve_from_consensus(
        &consensus,
        &SolveOptions {
            known_system_ids: truth.keys().copied().collect(),
            ..SolveOptions::default()
        },
    );
    let far = result.systems.iter().find(|s| s.system_id == 9).unwrap();
    assert_ne!(
        far.status,
        PlacementStatus::Placed,
        "stars with propagated error > 2 ly must be rejected"
    );
}

#[test]
fn single_trusted_scout_can_solve_starfield_alone() {
    let truth = starfield();
    let ids: Vec<u32> = truth.keys().copied().collect();
    let obs = observations_for(&truth, &complete_pairs(&ids), &["0xscout"]);
    let untrusted = build_consensus(&obs);
    assert!(untrusted.iter().all(|e| e.status == ConsensusStatus::Unconfirmed));

    let trusted = ["0xscout".to_string()].into_iter().collect();
    let consensus = build_consensus_with_trusted(&obs, &trusted);
    assert!(consensus.iter().all(|e| e.status == ConsensusStatus::Confirmed));

    let result = solve_from_consensus(
        &consensus,
        &SolveOptions {
            known_system_ids: ids.clone(),
            ..SolveOptions::default()
        },
    );
    assert!(result.placed >= 10, "trusted scout alone should place the starfield");
    let mut solved = HashMap::new();
    for system in &result.systems {
        if system.status == PlacementStatus::Placed {
            solved.insert(system.system_id, system.position_ly.unwrap());
        }
    }
    let rms = procrustes_rms(&solved, &truth);
    assert!(rms < 0.5, "RMS {rms} exceeded 0.5 ly");
}

#[test]
fn frames_merge_when_cross_edges_appear() {
    let mut truth = HashMap::new();
    // Frame A
    truth.insert(1, [0.0, 0.0, 0.0]);
    truth.insert(2, [9.0, 0.2, 0.1]);
    truth.insert(3, [0.4, 9.0, 0.2]);
    truth.insert(4, [0.3, 0.4, 9.0]);
    truth.insert(5, [4.0, 4.0, 3.5]);
    // Frame B, translated far away so they start disconnected
    truth.insert(11, [200.0, 0.0, 0.0]);
    truth.insert(12, [209.0, 0.2, 0.1]);
    truth.insert(13, [200.4, 9.0, 0.2]);
    truth.insert(14, [200.3, 0.4, 9.0]);
    truth.insert(15, [204.0, 4.0, 3.5]);

    let mut pairs = complete_pairs(&[1, 2, 3, 4, 5]);
    pairs.extend(complete_pairs(&[11, 12, 13, 14, 15]));
    let obs = observations_for(&truth, &pairs, &["pilot-a", "pilot-b"]);
    let consensus = build_consensus(&obs);
    let before = solve_from_consensus(
        &consensus,
        &SolveOptions {
            known_system_ids: truth.keys().copied().collect(),
            ..SolveOptions::default()
        },
    );
    assert!(before.frames >= 2, "disconnected tetrahedra should form separate frames");

    // Cross edges from every B node to four A nodes so B can be trilaterated into A.
    for b in [11, 12, 13, 14, 15] {
        for a in [1, 2, 3, 4] {
            pairs.push((a, b));
        }
    }
    let obs = observations_for(&truth, &pairs, &["pilot-a", "pilot-b"]);
    let consensus = build_consensus(&obs);
    let after = solve_from_consensus(
        &consensus,
        &SolveOptions {
            known_system_ids: truth.keys().copied().collect(),
            ..SolveOptions::default()
        },
    );
    assert_eq!(after.frames, 1, "confirmed cross-edges should merge frames");
    assert!(after.placed >= 8);
}
