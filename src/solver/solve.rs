//! Incremental EF-Map trilateration solver.

use std::collections::{HashMap, HashSet, VecDeque};

use nalgebra::Matrix3;

use super::consensus::{ConsensusEdge, ConsensusStatus};
use super::geometry::{
    apply_rigid, disc_level_rotation, dist, is_near_coplanar_tetrahedron, kabsch, parse_orient_json,
    place_tetrahedron, refine_position, rms_residual, trilaterate_three, Vec3, MAX_PROPAGATED_ERROR_LY,
    MIRROR_MARGIN_LY, PERTURBATION_LY,
};

#[derive(Debug, Clone)]
pub struct SolveOptions {
    pub mirror_flipped: bool,
    pub orient_json: Option<String>,
    pub known_system_ids: Vec<u32>,
}

impl Default for SolveOptions {
    fn default() -> Self {
        Self {
            mirror_flipped: false,
            orient_json: None,
            known_system_ids: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlacementStatus {
    Placed,
    Candidate,
    Unplaced,
}

impl PlacementStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Placed => "placed",
            Self::Candidate => "candidate",
            Self::Unplaced => "unplaced",
        }
    }
}

#[derive(Debug, Clone)]
pub struct SolvedSystem {
    pub system_id: u32,
    pub frame_id: Option<u32>,
    pub position_ly: Option<[f64; 3]>,
    pub status: PlacementStatus,
    pub readings: u32,
    pub residual_ly: Option<f64>,
    pub uncertainty_ly: Option<f64>,
    pub propagated_error_ly: Option<f64>,
    pub mirror_margin: Option<f64>,
}

#[derive(Debug, Clone)]
pub struct SolveResult {
    pub systems: Vec<SolvedSystem>,
    pub frames: u32,
    pub placed: u32,
    pub candidates: u32,
    pub unplaced: u32,
}

#[derive(Clone)]
struct NodeState {
    position: Vec3,
    frame_id: u32,
    residual: f64,
    uncertainty: f64,
    propagated: f64,
    mirror_margin: f64,
    readings: u32,
}

fn confirmed_graph(edges: &[ConsensusEdge]) -> HashMap<u32, Vec<(u32, f64)>> {
    let mut graph: HashMap<u32, Vec<(u32, f64)>> = HashMap::new();
    for edge in edges {
        if edge.status != ConsensusStatus::Confirmed {
            continue;
        }
        graph
            .entry(edge.a_id)
            .or_default()
            .push((edge.b_id, edge.distance_ly));
        graph
            .entry(edge.b_id)
            .or_default()
            .push((edge.a_id, edge.distance_ly));
    }
    graph
}

fn connected_components(graph: &HashMap<u32, Vec<(u32, f64)>>) -> Vec<Vec<u32>> {
    let mut seen = HashSet::new();
    let mut components = Vec::new();
    for &start in graph.keys() {
        if !seen.insert(start) {
            continue;
        }
        let mut stack = vec![start];
        let mut component = Vec::new();
        while let Some(node) = stack.pop() {
            component.push(node);
            if let Some(neigh) = graph.get(&node) {
                for &(other, _) in neigh {
                    if seen.insert(other) {
                        stack.push(other);
                    }
                }
            }
        }
        component.sort_unstable();
        components.push(component);
    }
    components
}

fn edge_len(graph: &HashMap<u32, Vec<(u32, f64)>>, a: u32, b: u32) -> Option<f64> {
    graph.get(&a)?.iter().find(|(id, _)| *id == b).map(|(_, d)| *d)
}

fn find_bootstrap(component: &[u32], graph: &HashMap<u32, Vec<(u32, f64)>>) -> Option<[u32; 4]> {
    let nodes: HashSet<u32> = component.iter().copied().collect();
    for i in 0..component.len() {
        let a = component[i];
        let Some(na) = graph.get(&a) else { continue };
        let neigh_a: Vec<u32> = na.iter().map(|(id, _)| *id).filter(|id| nodes.contains(id)).collect();
        for j in 0..neigh_a.len() {
            let b = neigh_a[j];
            if b <= a {
                continue;
            }
            for k in (j + 1)..neigh_a.len() {
                let c = neigh_a[k];
                if edge_len(graph, b, c).is_none() {
                    continue;
                }
                for m in (k + 1)..neigh_a.len() {
                    let d = neigh_a[m];
                    if edge_len(graph, b, d).is_none() || edge_len(graph, c, d).is_none() {
                        continue;
                    }
                    let d01 = edge_len(graph, a, b).unwrap();
                    let d02 = edge_len(graph, a, c).unwrap();
                    let d03 = edge_len(graph, a, d).unwrap();
                    let d12 = edge_len(graph, b, c).unwrap();
                    let d13 = edge_len(graph, b, d).unwrap();
                    let d23 = edge_len(graph, c, d).unwrap();
                    if !is_near_coplanar_tetrahedron(d01, d02, d03, d12, d13, d23) {
                        return Some([a, b, c, d]);
                    }
                }
            }
        }
    }
    None
}

fn readings_to_placed(
    node: u32,
    graph: &HashMap<u32, Vec<(u32, f64)>>,
    placed: &HashMap<u32, NodeState>,
) -> Vec<(u32, Vec3, f64)> {
    graph
        .get(&node)
        .into_iter()
        .flatten()
        .filter_map(|(other, distance)| {
            placed.get(other).map(|state| (*other, state.position, *distance))
        })
        .collect()
}

fn best_anchor_triple(readings: &[(u32, Vec3, f64)]) -> Option<[(Vec3, f64); 3]> {
    if readings.len() < 3 {
        return None;
    }
    let mut best = None;
    let mut best_area = 0.0;
    for i in 0..readings.len() {
        for j in (i + 1)..readings.len() {
            for k in (j + 1)..readings.len() {
                let a = readings[i].1;
                let b = readings[j].1;
                let c = readings[k].1;
                let area = (b - a).cross(&(c - a)).norm();
                if area > best_area {
                    best_area = area;
                    best = Some([
                        (readings[i].1, readings[i].2),
                        (readings[j].1, readings[j].2),
                        (readings[k].1, readings[k].2),
                    ]);
                }
            }
        }
    }
    if best_area < 1e-6 {
        None
    } else {
        best
    }
}

fn try_place(
    readings: &[(u32, Vec3, f64)],
    placed: &HashMap<u32, NodeState>,
) -> Option<(Vec3, f64, f64, f64)> {
    if readings.len() < 4 {
        return None;
    }
    let triple = best_anchor_triple(readings)?;
    let candidates = trilaterate_three(
        triple[0].0,
        triple[0].1,
        triple[1].0,
        triple[1].1,
        triple[2].0,
        triple[2].1,
    );
    if candidates.is_empty() {
        return None;
    }
    let anchors: Vec<(Vec3, f64)> = readings.iter().map(|(_, p, d)| (*p, *d)).collect();
    // Score the closed-form mirrors against every reading before refinement so a
    // later LM step cannot drag both mirrors onto the same local minimum.
    let mut scored: Vec<(Vec3, f64)> = candidates
        .into_iter()
        .map(|p| (p, rms_residual(p, &anchors)))
        .collect();
    scored.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));
    let (raw_best, raw_rms) = scored[0];
    let mirror_margin = if scored.len() > 1 {
        scored[1].1 - raw_rms
    } else {
        f64::INFINITY
    };
    if scored.len() > 1 && mirror_margin < MIRROR_MARGIN_LY {
        return None;
    }
    let (best_pos, best_rms) = refine_position(raw_best, &anchors);
    if best_rms > 0.6 {
        return None;
    }

    let max_anchor_uncertainty = readings
        .iter()
        .filter_map(|(id, _, _)| placed.get(id).map(|s| s.uncertainty))
        .fold(0.0, f64::max);
    let mut baseline: f64 = 0.0;
    for i in 0..readings.len() {
        for j in (i + 1)..readings.len() {
            baseline = baseline.max(dist(readings[i].1, readings[j].1));
        }
    }
    let centroid = readings.iter().map(|(_, p, _)| *p).sum::<Vec3>() / readings.len() as f64;
    let range = dist(best_pos, centroid);
    let gdop = if baseline > 1e-6 { (range / baseline).max(1.0) } else { 100.0 };
    let propagated = max_anchor_uncertainty + best_rms + PERTURBATION_LY * gdop;
    if propagated > MAX_PROPAGATED_ERROR_LY {
        return None;
    }
    Some((best_pos, best_rms, propagated, mirror_margin))
}

fn perturb_uncertainty(position: Vec3, readings: &[(u32, Vec3, f64)], residual: f64) -> f64 {
    let mut max_shift: f64 = 0.0;
    for skip in 0..readings.len() {
        for sign in [-1.0, 1.0] {
            let mut anchors: Vec<(Vec3, f64)> = readings
                .iter()
                .enumerate()
                .map(|(idx, (_, p, d))| {
                    if idx == skip {
                        (*p, (*d + sign * PERTURBATION_LY).max(0.0))
                    } else {
                        (*p, *d)
                    }
                })
                .collect();
            let (refined, _) = refine_position(position, &anchors);
            max_shift = max_shift.max(dist(refined, position));
            anchors.clear();
        }
    }
    (max_shift + residual).max(residual)
}

fn grow_frame(
    component: &[u32],
    graph: &HashMap<u32, Vec<(u32, f64)>>,
    frame_id: u32,
) -> HashMap<u32, NodeState> {
    let mut placed = HashMap::new();
    let Some(tetra) = find_bootstrap(component, graph) else {
        return placed;
    };
    let d01 = edge_len(graph, tetra[0], tetra[1]).unwrap();
    let d02 = edge_len(graph, tetra[0], tetra[2]).unwrap();
    let d03 = edge_len(graph, tetra[0], tetra[3]).unwrap();
    let d12 = edge_len(graph, tetra[1], tetra[2]).unwrap();
    let d13 = edge_len(graph, tetra[1], tetra[3]).unwrap();
    let d23 = edge_len(graph, tetra[2], tetra[3]).unwrap();
    let Some(points) = place_tetrahedron(d01, d02, d03, d12, d13, d23) else {
        return placed;
    };
    for (idx, system_id) in tetra.iter().enumerate() {
        placed.insert(
            *system_id,
            NodeState {
                position: points[idx],
                frame_id,
                residual: 0.05,
                uncertainty: 0.1,
                propagated: 0.1,
                mirror_margin: 1.0,
                readings: 3,
            },
        );
    }

    let mut progress = true;
    while progress {
        progress = false;
        for &node in component {
            if placed.contains_key(&node) {
                continue;
            }
            let readings = readings_to_placed(node, graph, &placed);
            if readings.len() < 4 {
                continue;
            }
            if let Some((position, residual, propagated, mirror_margin)) = try_place(&readings, &placed)
            {
                let uncertainty = perturb_uncertainty(position, &readings, residual);
                placed.insert(
                    node,
                    NodeState {
                        position,
                        frame_id,
                        residual,
                        uncertainty,
                        propagated,
                        mirror_margin,
                        readings: readings.len() as u32,
                    },
                );
                progress = true;
            }
        }
    }
    placed
}

fn merge_frames(
    placed: &mut HashMap<u32, NodeState>,
    graph: &HashMap<u32, Vec<(u32, f64)>>,
) {
    loop {
        let mut frames: HashMap<u32, Vec<u32>> = HashMap::new();
        for (id, state) in placed.iter() {
            frames.entry(state.frame_id).or_default().push(*id);
        }
        if frames.len() < 2 {
            break;
        }
        let mut frame_ids: Vec<u32> = frames.keys().copied().collect();
        frame_ids.sort_unstable();
        let mut merged = false;
        'outer: for i in 0..frame_ids.len() {
            for j in (i + 1)..frame_ids.len() {
                let fa = frame_ids[i];
                let fb = frame_ids[j];
                // Cross-frame confirmed edges: trilaterate B nodes into A using those edges.
                let nodes_b = frames.get(&fb).cloned().unwrap_or_default();
                let mut transformed = HashMap::new();
                for node_b in &nodes_b {
                    let mut anchors = Vec::new();
                    if let Some(neigh) = graph.get(node_b) {
                        for (other, distance) in neigh {
                            if let Some(state) = placed.get(other) {
                                if state.frame_id == fa {
                                    anchors.push((*other, state.position, *distance));
                                }
                            }
                        }
                    }
                    if anchors.len() >= 4 {
                        if let Some((pos, residual, propagated, margin)) =
                            try_place(&anchors, placed)
                        {
                            transformed.insert(*node_b, (pos, residual, propagated, margin, anchors.len() as u32));
                        }
                    }
                }

                if transformed.len() >= 3 {
                    // Align remaining B nodes with Kabsch using the newly placed overlap.
                    let mut src = Vec::new();
                    let mut dst = Vec::new();
                    for (id, (pos, _, _, _, _)) in &transformed {
                        src.push(placed[id].position);
                        dst.push(*pos);
                    }
                    if let Some((rotation, translation)) = kabsch(&src, &dst) {
                        for node_b in &nodes_b {
                            if let Some((pos, residual, propagated, margin, readings)) =
                                transformed.get(node_b)
                            {
                                if let Some(state) = placed.get_mut(node_b) {
                                    state.position = *pos;
                                    state.frame_id = fa;
                                    state.residual = *residual;
                                    state.propagated = *propagated;
                                    state.mirror_margin = *margin;
                                    state.readings = *readings;
                                }
                            } else if let Some(state) = placed.get_mut(node_b) {
                                state.position = apply_rigid(state.position, &rotation, translation);
                                state.frame_id = fa;
                            }
                        }
                        merged = true;
                        break 'outer;
                    }
                }
            }
        }
        if !merged {
            break;
        }
    }
}

fn apply_gauge(placed: &mut HashMap<u32, NodeState>, options: &SolveOptions) {
    if placed.is_empty() {
        return;
    }
    let mut frames: HashMap<u32, Vec<u32>> = HashMap::new();
    for (id, state) in placed.iter() {
        frames.entry(state.frame_id).or_default().push(*id);
    }
    for ids in frames.values() {
        let points: Vec<Vec3> = ids.iter().map(|id| placed[id].position).collect();
        let (rotation, translation) = if let Some(raw) = options.orient_json.as_deref() {
            parse_orient_json(raw).unwrap_or_else(|| (disc_level_rotation(&points), Vec3::zeros()))
        } else {
            (disc_level_rotation(&points), Vec3::zeros())
        };
        let centroid = points.iter().copied().sum::<Vec3>() / points.len() as f64;
        for id in ids {
            if let Some(state) = placed.get_mut(id) {
                let centered = state.position - centroid;
                let mut oriented = rotation * centered + translation;
                if options.mirror_flipped {
                    oriented.z = -oriented.z;
                }
                state.position = oriented;
            }
        }
    }
}

/// Solve a map from confirmed consensus edges. Seed coordinates are never consulted.
pub fn solve_from_consensus(edges: &[ConsensusEdge], options: &SolveOptions) -> SolveResult {
    let graph = confirmed_graph(edges);
    let components = connected_components(&graph);
    let mut placed: HashMap<u32, NodeState> = HashMap::new();
    let mut frames = 0u32;
    for component in components {
        frames += 1;
        let grown = grow_frame(&component, &graph, frames);
        placed.extend(grown);
    }
    merge_frames(&mut placed, &graph);
    apply_gauge(&mut placed, options);

    let mut reading_counts: HashMap<u32, u32> = HashMap::new();
    for edge in edges {
        *reading_counts.entry(edge.a_id).or_default() += 1;
        *reading_counts.entry(edge.b_id).or_default() += 1;
    }

    let mut ids: HashSet<u32> = options.known_system_ids.iter().copied().collect();
    ids.extend(graph.keys().copied());
    ids.extend(placed.keys().copied());

    let mut systems = Vec::new();
    for system_id in ids {
        if let Some(state) = placed.get(&system_id) {
            systems.push(SolvedSystem {
                system_id,
                frame_id: Some(state.frame_id),
                position_ly: Some([state.position.x, state.position.y, state.position.z]),
                status: PlacementStatus::Placed,
                readings: state.readings.max(*reading_counts.get(&system_id).unwrap_or(&0)),
                residual_ly: Some(state.residual),
                uncertainty_ly: Some(state.uncertainty),
                propagated_error_ly: Some(state.propagated),
                mirror_margin: Some(state.mirror_margin),
            });
        } else {
            let readings = *reading_counts.get(&system_id).unwrap_or(&0);
            let status = if readings > 0 {
                PlacementStatus::Candidate
            } else {
                PlacementStatus::Unplaced
            };
            systems.push(SolvedSystem {
                system_id,
                frame_id: None,
                position_ly: None,
                status,
                readings,
                residual_ly: None,
                uncertainty_ly: None,
                propagated_error_ly: None,
                mirror_margin: None,
            });
        }
    }
    systems.sort_by_key(|s| s.system_id);
    let placed_n = systems
        .iter()
        .filter(|s| s.status == PlacementStatus::Placed)
        .count() as u32;
    let candidates = systems
        .iter()
        .filter(|s| s.status == PlacementStatus::Candidate)
        .count() as u32;
    let unplaced = systems
        .iter()
        .filter(|s| s.status == PlacementStatus::Unplaced)
        .count() as u32;
    let frame_count = placed
        .values()
        .map(|s| s.frame_id)
        .collect::<HashSet<_>>()
        .len() as u32;

    SolveResult {
        systems,
        frames: frame_count,
        placed: placed_n,
        candidates,
        unplaced,
    }
}

/// Align two maps with a rigid transform (used by tests to score placement).
pub fn procrustes_rms(solved: &HashMap<u32, [f64; 3]>, truth: &HashMap<u32, [f64; 3]>) -> f64 {
    let mut src = Vec::new();
    let mut dst = Vec::new();
    for (id, pos) in solved {
        if let Some(t) = truth.get(id) {
            src.push(Vec3::new(pos[0], pos[1], pos[2]));
            dst.push(Vec3::new(t[0], t[1], t[2]));
        }
    }
    if src.len() < 3 {
        return f64::INFINITY;
    }
    // Try both chiralities.
    let mut best = f64::INFINITY;
    for flip in [false, true] {
        let flipped: Vec<Vec3> = src
            .iter()
            .map(|p| {
                if flip {
                    Vec3::new(p.x, p.y, -p.z)
                } else {
                    *p
                }
            })
            .collect();
        if let Some((rotation, translation)) = kabsch(&flipped, &dst) {
            let mut sum = 0.0;
            for (s, t) in flipped.iter().zip(dst.iter()) {
                sum += dist(apply_rigid(*s, &rotation, translation), *t).powi(2);
            }
            best = best.min((sum / flipped.len() as f64).sqrt());
        }
    }
    best
}

#[allow(dead_code)]
fn _keep_imports() {
    let _ = Matrix3::<f64>::identity();
    let _ = VecDeque::<u32>::new();
    let _ = rms_residual(Vec3::zeros(), &[]);
}
