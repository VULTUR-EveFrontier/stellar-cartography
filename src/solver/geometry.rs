//! 3D geometry helpers for Cycle 8 trilateration.

use nalgebra::{Matrix3, Vector3};

pub type Vec3 = Vector3<f64>;

pub const ROUNDING_LY: f64 = 0.1;
pub const CONSENSUS_AGREE_LY: f64 = 0.1;
pub const MIRROR_MARGIN_LY: f64 = 0.15;
pub const MAX_PROPAGATED_ERROR_LY: f64 = 2.0;
pub const COPLANAR_VOLUME_LY3: f64 = 0.5;
pub const HUBER_DELTA_LY: f64 = 0.15;
pub const PERTURBATION_LY: f64 = 0.05;

pub fn dist(a: Vec3, b: Vec3) -> f64 {
    (a - b).norm()
}

pub fn round_tenth(value: f64) -> f64 {
    (value * 10.0).round() / 10.0
}

/// Tetrahedron volume from six edge lengths via the Cayley–Menger determinant.
pub fn cayley_menger_volume(
    d01: f64,
    d02: f64,
    d03: f64,
    d12: f64,
    d13: f64,
    d23: f64,
) -> f64 {
    let s01 = d01 * d01;
    let s02 = d02 * d02;
    let s03 = d03 * d03;
    let s12 = d12 * d12;
    let s13 = d13 * d13;
    let s23 = d23 * d23;

    // 288 V^2 = det(CM) for the 5x5 Cayley–Menger matrix.
    let cm = nalgebra::Matrix5::from_row_slice(&[
        0.0, 1.0, 1.0, 1.0, 1.0, 1.0, 0.0, s01, s02, s03, 1.0, s01, 0.0, s12, s13, 1.0, s02, s12,
        0.0, s23, 1.0, s03, s13, s23, 0.0,
    ]);
    let det = cm.determinant();
    if det <= 0.0 {
        0.0
    } else {
        (det / 288.0).sqrt()
    }
}

pub fn tetrahedron_volume(a: Vec3, b: Vec3, c: Vec3, d: Vec3) -> f64 {
    ((b - a).cross(&(c - a)).dot(&(d - a))).abs() / 6.0
}

pub fn is_near_coplanar_tetrahedron(
    d01: f64,
    d02: f64,
    d03: f64,
    d12: f64,
    d13: f64,
    d23: f64,
) -> bool {
    cayley_menger_volume(d01, d02, d03, d12, d13, d23) < COPLANAR_VOLUME_LY3
}

/// Closed-form intersection of three spheres. Returns 0, 1, or 2 points.
pub fn trilaterate_three(
    p1: Vec3,
    r1: f64,
    p2: Vec3,
    r2: f64,
    p3: Vec3,
    r3: f64,
) -> Vec<Vec3> {
    let ex_raw = p2 - p1;
    let d = ex_raw.norm();
    if d < 1e-9 {
        return Vec::new();
    }
    let ex = ex_raw / d;
    let p3p1 = p3 - p1;
    let i = ex.dot(&p3p1);
    let ey_raw = p3p1 - ex * i;
    let ey_norm = ey_raw.norm();
    if ey_norm < 1e-9 {
        return Vec::new();
    }
    let ey = ey_raw / ey_norm;
    let ez = ex.cross(&ey);
    let j = ey.dot(&p3p1);
    if j.abs() < 1e-9 {
        return Vec::new();
    }

    let x = (r1 * r1 - r2 * r2 + d * d) / (2.0 * d);
    let y = (r1 * r1 - r3 * r3 + i * i + j * j) / (2.0 * j) - (i / j) * x;
    let z2 = r1 * r1 - x * x - y * y;
    if z2 < -1e-6 {
        return Vec::new();
    }
    let z = z2.max(0.0).sqrt();
    let base = p1 + ex * x + ey * y;
    if z < 1e-9 {
        vec![base]
    } else {
        vec![base + ez * z, base - ez * z]
    }
}

pub fn rms_residual(point: Vec3, anchors: &[(Vec3, f64)]) -> f64 {
    if anchors.is_empty() {
        return 0.0;
    }
    let sum_sq: f64 = anchors
        .iter()
        .map(|(anchor, radius)| {
            let err = dist(point, *anchor) - *radius;
            err * err
        })
        .sum();
    (sum_sq / anchors.len() as f64).sqrt()
}

fn huber_weight(residual: f64) -> f64 {
    let abs = residual.abs();
    if abs <= HUBER_DELTA_LY {
        1.0
    } else {
        HUBER_DELTA_LY / abs
    }
}

/// Huber-weighted Levenberg–Marquardt refinement of a 3D position.
pub fn refine_position(start: Vec3, anchors: &[(Vec3, f64)]) -> (Vec3, f64) {
    if anchors.len() < 3 {
        return (start, rms_residual(start, anchors));
    }

    let mut x = start;
    let mut lambda = 1e-3;
    let mut best_rms = rms_residual(x, anchors);

    for _ in 0..40 {
        let mut jtwj = Matrix3::<f64>::zeros();
        let mut jtwr = Vec3::zeros();
        for (anchor, radius) in anchors {
            let delta = x - *anchor;
            let range = delta.norm().max(1e-9);
            let residual = range - *radius;
            let weight = huber_weight(residual);
            let jac = delta / range;
            jtwj += jac * jac.transpose() * weight;
            jtwr += jac * (weight * residual);
        }
        for i in 0..3 {
            jtwj[(i, i)] += lambda;
        }
        let Some(step) = jtwj.lu().solve(&(-jtwr)) else {
            break;
        };
        let candidate = x + step;
        let rms = rms_residual(candidate, anchors);
        if rms <= best_rms {
            x = candidate;
            best_rms = rms;
            lambda = (lambda * 0.5).max(1e-9);
            if step.norm() < 1e-9 {
                break;
            }
        } else {
            lambda = (lambda * 4.0).min(1e6);
        }
    }

    (x, best_rms)
}

/// Place four mutually measured points as a tetrahedron with canonical chirality.
pub fn place_tetrahedron(d01: f64, d02: f64, d03: f64, d12: f64, d13: f64, d23: f64) -> Option<[Vec3; 4]> {
    if is_near_coplanar_tetrahedron(d01, d02, d03, d12, d13, d23) {
        return None;
    }
    let p0 = Vec3::zeros();
    let p1 = Vec3::new(d01, 0.0, 0.0);
    let x2 = (d02 * d02 - d12 * d12 + d01 * d01) / (2.0 * d01.max(1e-9));
    let y2_sq = d02 * d02 - x2 * x2;
    if y2_sq <= 1e-9 {
        return None;
    }
    let p2 = Vec3::new(x2, y2_sq.sqrt(), 0.0);
    let candidates = trilaterate_three(p0, d03, p1, d13, p2, d23);
    let p3 = candidates.into_iter().max_by(|a, b| {
        tetrahedron_volume(p0, p1, p2, *a)
            .partial_cmp(&tetrahedron_volume(p0, p1, p2, *b))
            .unwrap_or(std::cmp::Ordering::Equal)
    })?;
    if tetrahedron_volume(p0, p1, p2, p3) < COPLANAR_VOLUME_LY3 {
        return None;
    }
    Some([p0, p1, p2, p3])
}

/// Kabsch alignment of `source` onto `target`. Returns rotation and translation.
pub fn kabsch(source: &[Vec3], target: &[Vec3]) -> Option<(Matrix3<f64>, Vec3)> {
    if source.len() < 3 || source.len() != target.len() {
        return None;
    }
    let n = source.len() as f64;
    let src_centroid = source.iter().copied().sum::<Vec3>() / n;
    let tgt_centroid = target.iter().copied().sum::<Vec3>() / n;

    let mut covariance = Matrix3::<f64>::zeros();
    for (s, t) in source.iter().zip(target.iter()) {
        covariance += (s - src_centroid) * (t - tgt_centroid).transpose();
    }
    let svd = covariance.svd(true, true);
    let u = svd.u?;
    let v_t = svd.v_t?;
    let mut rotation = v_t.transpose() * u.transpose();
    if rotation.determinant() < 0.0 {
        let mut vt = v_t;
        vt.row_mut(2).neg_mut();
        rotation = vt.transpose() * u.transpose();
    }
    let translation = tgt_centroid - rotation * src_centroid;
    Some((rotation, translation))
}

pub fn apply_rigid(point: Vec3, rotation: &Matrix3<f64>, translation: Vec3) -> Vec3 {
    rotation * point + translation
}

/// Level a galactic disc by rotating the smallest PCA axis onto +Z.
pub fn disc_level_rotation(points: &[Vec3]) -> Matrix3<f64> {
    if points.len() < 3 {
        return Matrix3::identity();
    }
    let n = points.len() as f64;
    let centroid = points.iter().copied().sum::<Vec3>() / n;
    let mut cov = Matrix3::<f64>::zeros();
    for p in points {
        let d = p - centroid;
        cov += d * d.transpose();
    }
    let eigen = cov.symmetric_eigen();
    let mut order = [0, 1, 2];
    order.sort_by(|&a, &b| {
        eigen.eigenvalues[a]
            .partial_cmp(&eigen.eigenvalues[b])
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    // Columns: largest, middle, smallest variance → X, Y, Z.
    let x = eigen.eigenvectors.column(order[2]).into_owned();
    let y = eigen.eigenvectors.column(order[1]).into_owned();
    let mut z = eigen.eigenvectors.column(order[0]).into_owned();
    if x.cross(&y).dot(&z) < 0.0 {
        z = -z;
    }
    Matrix3::from_columns(&[x, y, z]).transpose()
}

pub fn parse_orient_json(raw: &str) -> Option<(Matrix3<f64>, Vec3)> {
    let value: serde_json::Value = serde_json::from_str(raw).ok()?;
    let rotation = value.get("rotation")?.as_array()?;
    if rotation.len() != 3 {
        return None;
    }
    let mut matrix = Matrix3::<f64>::identity();
    for (i, row) in rotation.iter().enumerate() {
        let cols = row.as_array()?;
        if cols.len() != 3 {
            return None;
        }
        for (j, cell) in cols.iter().enumerate() {
            matrix[(i, j)] = cell.as_f64()?;
        }
    }
    let translation = if let Some(t) = value.get("translation").and_then(|v| v.as_array()) {
        if t.len() != 3 {
            Vec3::zeros()
        } else {
            Vec3::new(t[0].as_f64()?, t[1].as_f64()?, t[2].as_f64()?)
        }
    } else {
        Vec3::zeros()
    };
    Some((matrix, translation))
}
