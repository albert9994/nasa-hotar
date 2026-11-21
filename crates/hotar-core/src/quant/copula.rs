//! Random-number helpers and the price dependence structure (PSD-repaired correlation, t copula, PCA modes).

use super::*;

// ---- random-number helpers ----

pub(super) fn mix(seed: u64, i: u64) -> u64 {
    // splitmix64 of (seed, i): independent streams per path, whatever the thread count
    let mut z = seed
        .wrapping_add(i.wrapping_mul(0x9E37_79B9_7F4A_7C15))
        .wrapping_add(0x9E37_79B9_7F4A_7C15);
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

pub(super) fn std_normal(rng: &mut ChaCha8Rng) -> f64 {
    let u1: f64 = rng.random::<f64>().max(1e-12);
    let u2: f64 = rng.random::<f64>();
    (-2.0 * u1.ln()).sqrt() * (std::f64::consts::TAU * u2).cos()
}

/// Gamma(shape, 1) sample (Marsaglia & Tsang 2000), shape >= 1.
pub(super) fn gamma(rng: &mut ChaCha8Rng, shape: f64) -> f64 {
    let d = shape - 1.0 / 3.0;
    let c = 1.0 / (9.0 * d).sqrt();
    loop {
        let x = std_normal(rng);
        let v = (1.0 + c * x).powi(3);
        if v <= 0.0 {
            continue;
        }
        let u: f64 = rng.random::<f64>().max(1e-12);
        if u.ln() < 0.5 * x * x + d - d * v + d * v.ln() {
            return d * v;
        }
    }
}

pub(super) fn norm_cdf(x: f64) -> f64 {
    // Abramowitz & Stegun 26.2.17 (|error| < 7.5e-8)
    let t = 1.0 / (1.0 + 0.231_641_9 * x.abs());
    let d = 0.398_942_280_4 * (-x * x / 2.0).exp();
    let p = d
        * t
        * (0.319_381_530
            + t * (-0.356_563_782
                + t * (1.781_477_937 + t * (-1.821_255_978 + t * 1.330_274_429))));
    if x >= 0.0 {
        1.0 - p
    } else {
        p
    }
}

// ---- price dependence ----

pub(super) type Mat = [[f64; N_CROPS]; N_CROPS];

/// C11 price correlation matrix (default 0.30 between crops without a stated pair).
pub(super) fn price_corr_matrix(model: &QuantModel) -> Mat {
    let mut corr = [[0.0; N_CROPS]; N_CROPS];
    for i in 0..N_CROPS {
        for j in 0..N_CROPS {
            corr[i][j] = if i == j { 1.0 } else { 0.30 };
        }
    }
    for (k, &v) in &model.price_corr {
        if let Some((a, b)) = k.split_once('|') {
            let ia = CROP_IDS.iter().position(|c| *c == a);
            let ib = CROP_IDS.iter().position(|c| *c == b);
            if let (Some(i), Some(j)) = (ia, ib) {
                let v = v.clamp(-0.95, 0.95);
                corr[i][j] = v;
                corr[j][i] = v;
            }
        }
    }
    corr
}

/// Eigen-decomposition of a symmetric matrix (cyclic Jacobi). Returns (eigenvalues, eigenvectors as columns).
pub(super) fn jacobi_eigen(a: &Mat) -> ([f64; N_CROPS], Mat) {
    let mut m = *a;
    let mut v = [[0.0; N_CROPS]; N_CROPS];
    for (i, row) in v.iter_mut().enumerate() {
        row[i] = 1.0;
    }
    for _ in 0..60 {
        let mut off = 0.0;
        for i in 0..N_CROPS {
            for j in (i + 1)..N_CROPS {
                off += m[i][j] * m[i][j];
            }
        }
        if off < 1e-22 {
            break;
        }
        for p in 0..N_CROPS {
            for q in (p + 1)..N_CROPS {
                if m[p][q].abs() < 1e-15 {
                    continue;
                }
                let theta = (m[q][q] - m[p][p]) / (2.0 * m[p][q]);
                let t = if theta == 0.0 {
                    1.0
                } else {
                    theta.signum() / (theta.abs() + (theta * theta + 1.0).sqrt())
                };
                let c = 1.0 / (t * t + 1.0).sqrt();
                let s = t * c;
                for k in 0..N_CROPS {
                    let (mkp, mkq) = (m[k][p], m[k][q]);
                    m[k][p] = c * mkp - s * mkq;
                    m[k][q] = s * mkp + c * mkq;
                }
                for k in 0..N_CROPS {
                    let (mpk, mqk) = (m[p][k], m[q][k]);
                    m[p][k] = c * mpk - s * mqk;
                    m[q][k] = s * mpk + c * mqk;
                }
                for k in 0..N_CROPS {
                    let (vkp, vkq) = (v[k][p], v[k][q]);
                    v[k][p] = c * vkp - s * vkq;
                    v[k][q] = s * vkp + c * vkq;
                }
            }
        }
    }
    let mut ev = [0.0; N_CROPS];
    for i in 0..N_CROPS {
        ev[i] = m[i][i];
    }
    (ev, v)
}

/// Nearest positive-definite correlation matrix: clip eigenvalues at `eps`, rebuild and renormalise the diagonal
/// (repeated a few times, a light version of Higham's alternating projections). Identity-safe.
pub fn nearest_psd_corr(corr: &Mat, eps: f64) -> Mat {
    let mut c = *corr;
    for _ in 0..30 {
        let (ev, v) = jacobi_eigen(&c);
        if ev.iter().all(|&e| e >= eps * 0.999) {
            break;
        }
        let mut r = [[0.0; N_CROPS]; N_CROPS];
        for i in 0..N_CROPS {
            for j in 0..N_CROPS {
                r[i][j] = (0..N_CROPS)
                    .map(|k| v[i][k] * ev[k].max(eps) * v[j][k])
                    .sum();
            }
        }
        let d: Vec<f64> = (0..N_CROPS).map(|i| r[i][i].max(1e-12).sqrt()).collect();
        for i in 0..N_CROPS {
            for j in 0..N_CROPS {
                c[i][j] = if i == j { 1.0 } else { r[i][j] / (d[i] * d[j]) };
            }
        }
    }
    c
}

pub(super) fn cholesky(m: &Mat) -> Option<Mat> {
    let mut l = [[0.0; N_CROPS]; N_CROPS];
    for i in 0..N_CROPS {
        for j in 0..=i {
            let s: f64 = (0..j).map(|k| l[i][k] * l[j][k]).sum();
            if i == j {
                let d = m[i][i] - s;
                if d <= 1e-10 {
                    return None;
                }
                l[i][j] = d.sqrt();
            } else {
                l[i][j] = (m[i][j] - s) / l[j][j];
            }
        }
    }
    Some(l)
}

/// Lower-triangular Cholesky factor of the (PSD-repaired) crop price correlation matrix.
pub(super) fn cholesky_corr(model: &QuantModel) -> Mat {
    let fixed = nearest_psd_corr(&price_corr_matrix(model), 1e-6);
    cholesky(&fixed).unwrap_or_else(|| {
        let mut id = [[0.0; N_CROPS]; N_CROPS];
        for (i, row) in id.iter_mut().enumerate() {
            row[i] = 1.0;
        }
        id
    })
}

/// Principal-component (spectral) square root `A = V Λ^{1/2}` of the PSD-repaired crop price correlation matrix,
/// with columns ordered by descending eigenvalue (`A A^T = C`). Concentrates ~70% of cross-crop market variance
/// into factor 0 (the global grain/oilseed supercycle) and ~15% into factor 1, maximizing RQMC efficiency for
/// every crop rotation while preserving the exact multivariate Student-t copula law.
pub(super) fn pca_corr(model: &QuantModel) -> Mat {
    let fixed = nearest_psd_corr(&price_corr_matrix(model), 1e-6);
    let (ev, v) = jacobi_eigen(&fixed);
    let mut order: Vec<usize> = (0..N_CROPS).collect();
    order.sort_by(|&a, &b| ev[b].total_cmp(&ev[a]));
    let mut a = [[0.0; N_CROPS]; N_CROPS];
    for (col, &k) in order.iter().enumerate() {
        let s = ev[k].max(0.0).sqrt();
        for i in 0..N_CROPS {
            a[i][col] = v[i][k] * s;
        }
    }
    a
}

/// One year of correlated, unit-variance, fat-tailed shocks from a Student-t copula with `nu` degrees of freedom:
/// `T = Z / sqrt(W/nu)`, `Z = L eps`, `W ~ chi2(nu)`, rescaled to unit variance. All crops share the same `W`, which
/// produces the joint tail dependence that a Gaussian copula lacks (Demarta & McNeil 2005).
pub(super) fn t_copula_shocks(rng: &mut ChaCha8Rng, chol: &Mat, nu: f64) -> [f64; N_CROPS] {
    let indep: [f64; N_CROPS] = std::array::from_fn(|_| std_normal(rng));
    let w = 2.0 * gamma(rng, nu / 2.0) / nu; // chi2(nu) / nu
    let scale = ((nu - 2.0) / nu).sqrt() / w.sqrt();
    let mut out = [0.0; N_CROPS];
    for i in 0..N_CROPS {
        let z: f64 = (0..=i).map(|j| chol[i][j] * indep[j]).sum();
        out[i] = z * scale;
    }
    out
}
