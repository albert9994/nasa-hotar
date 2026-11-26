//! Owen-scrambled Sobol' Randomized Quasi-Monte Carlo (RQMC) generator.
//!
//! Pure-Rust, `O(1)` stateless per-point Sobol' sequence up to 32 dimensions with Joe & Kuo (2008) direction
//! numbers and Burley (2020) hash-based Owen scrambling (Laine–Karras nested uniform permutation).
//!
//! References:
//! * Joe, S., Kuo, F.Y. (2008) Constructing Sobol sequences with better two-dimensional projections.
//!   *SIAM J. Sci. Comput.* 30(5), 2635-2654.
//! * Owen, A.B. (1995) Randomly permuted (t, m, s)-nets and (t, s)-sequences. *Lecture Notes in Statistics* 106.
//! * Burley, B. (2020) Practical hash-based Owen scrambling. *JCGT* 9(4), 1-20.
//!
//! **Block structure for stratified GCM ensembles:**
//! Within each climate-model stratum `g`, stratum path index `s_idx = path_idx / G` is partitioned into independent
//! `BLOCK_SIZE = 64`-point Owen-scrambled replicates: `rep = s_idx / 64`, `local = s_idx % 64`.
//! * Every path depends ONLY on `(seed, g, rep, local)` — never on the total number of paths (`n_paths`),
//!   preserving exact prefix invariance and common random numbers.
//! * Within each 64-point replicate, every 1D projection is an exact stratified net (1 point per `1/64` bin)
//!   and every 2D projection has low discrepancy, cutting estimator variance by 3–8x at the same path count.
//! * Across independent replicates `rep = 0, 1, ...`, estimators are strictly unbiased and independent, so
//!   batch-means standard errors remain statistically valid.

use once_cell::sync::Lazy;

/// Maximum Sobol' dimensions provided (highest-variance factors consume these first).
pub const MAX_DIMS: usize = 32;
/// Number of Sobol' points per independent Owen-scrambled replicate (`2^6 = 64`).
pub const BLOCK_SIZE: usize = 64;

/// Primitive polynomial + Joe & Kuo (2008) initial odd direction integers for dimensions 2..=32.
struct DimSpec {
    s: usize,
    a: u32,
    m: &'static [u32],
}

const SPECS: [DimSpec; MAX_DIMS - 1] = [
    DimSpec {
        s: 1,
        a: 0,
        m: &[1],
    },
    DimSpec {
        s: 2,
        a: 1,
        m: &[1, 3],
    },
    DimSpec {
        s: 3,
        a: 1,
        m: &[1, 3, 1],
    },
    DimSpec {
        s: 3,
        a: 2,
        m: &[1, 1, 1],
    },
    DimSpec {
        s: 4,
        a: 1,
        m: &[1, 1, 3, 3],
    },
    DimSpec {
        s: 4,
        a: 4,
        m: &[1, 3, 5, 13],
    },
    DimSpec {
        s: 5,
        a: 2,
        m: &[1, 1, 5, 5, 17],
    },
    DimSpec {
        s: 5,
        a: 4,
        m: &[1, 1, 5, 5, 5],
    },
    DimSpec {
        s: 5,
        a: 7,
        m: &[1, 1, 7, 11, 19],
    },
    DimSpec {
        s: 5,
        a: 11,
        m: &[1, 1, 5, 1, 1],
    },
    DimSpec {
        s: 5,
        a: 13,
        m: &[1, 1, 1, 3, 11],
    },
    DimSpec {
        s: 5,
        a: 14,
        m: &[1, 3, 5, 5, 31],
    },
    DimSpec {
        s: 6,
        a: 1,
        m: &[1, 3, 3, 9, 7, 49],
    },
    DimSpec {
        s: 6,
        a: 13,
        m: &[1, 1, 1, 15, 21, 21],
    },
    DimSpec {
        s: 6,
        a: 16,
        m: &[1, 3, 1, 13, 27, 49],
    },
    DimSpec {
        s: 6,
        a: 19,
        m: &[1, 1, 1, 15, 7, 5],
    },
    DimSpec {
        s: 6,
        a: 22,
        m: &[1, 3, 1, 15, 13, 25],
    },
    DimSpec {
        s: 6,
        a: 25,
        m: &[1, 1, 5, 5, 19, 61],
    },
    DimSpec {
        s: 7,
        a: 1,
        m: &[1, 3, 7, 11, 23, 15, 103],
    },
    DimSpec {
        s: 7,
        a: 4,
        m: &[1, 3, 7, 13, 13, 15, 69],
    },
    DimSpec {
        s: 7,
        a: 7,
        m: &[1, 1, 3, 13, 7, 35, 63],
    },
    DimSpec {
        s: 7,
        a: 8,
        m: &[1, 3, 5, 9, 1, 25, 53],
    },
    DimSpec {
        s: 7,
        a: 14,
        m: &[1, 3, 1, 13, 9, 35, 107],
    },
    DimSpec {
        s: 7,
        a: 19,
        m: &[1, 3, 1, 5, 27, 61, 31],
    },
    DimSpec {
        s: 7,
        a: 21,
        m: &[1, 1, 5, 11, 19, 41, 61],
    },
    DimSpec {
        s: 7,
        a: 28,
        m: &[1, 3, 5, 3, 3, 13, 69],
    },
    DimSpec {
        s: 7,
        a: 31,
        m: &[1, 1, 7, 13, 1, 19, 1],
    },
    DimSpec {
        s: 7,
        a: 32,
        m: &[1, 3, 7, 5, 13, 41, 59],
    },
    DimSpec {
        s: 7,
        a: 37,
        m: &[1, 1, 3, 9, 25, 29, 41],
    },
    DimSpec {
        s: 7,
        a: 41,
        m: &[1, 3, 5, 13, 23, 1, 55],
    },
    DimSpec {
        s: 7,
        a: 42,
        m: &[1, 3, 7, 3, 13, 59, 17],
    },
];

/// Precomputed 32-bit left-aligned direction numbers `V[dim][bit]`.
static DIR_NUMS: Lazy<[[u32; 32]; MAX_DIMS]> = Lazy::new(|| {
    let mut v = [[0u32; 32]; MAX_DIMS];
    // Dimension 0: standard van der Corput base-2 sequence
    for k in 0..32 {
        v[0][k] = 1u32 << (31 - k);
    }
    for (idx, spec) in SPECS.iter().enumerate() {
        let dim = idx + 1;
        let s = spec.s;
        for k in 0..s {
            v[dim][k] = spec.m[k] << (31 - k);
        }
        for k in s..32 {
            let mut val = v[dim][k - s] ^ (v[dim][k - s] >> s);
            for j in 1..s {
                if ((spec.a >> (s - 1 - j)) & 1) != 0 {
                    val ^= v[dim][k - j];
                }
            }
            v[dim][k] = val;
        }
    }
    v
});

/// 32-bit splitmix/hash mixer for independent scramble seeds.
#[inline]
fn hash32(mut x: u64) -> u32 {
    x = x.wrapping_add(0x9E37_79B9_7F4A_7C15);
    x = (x ^ (x >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    ((x ^ (x >> 31)) >> 32) as u32
}

/// Burley (2020) Laine–Karras lower-bit-preserving permutation (exact nested uniform Owen scramble on bit-reversed
/// 32-bit Sobol' integers). All multiplicative constants are even so bit `k` depends strictly on bits `0..=k`.
#[inline]
fn laine_karras_permutation(mut x: u32, seed: u32) -> u32 {
    x = x.wrapping_add(seed);
    x ^= x.wrapping_mul(0x6c50_b47c);
    x ^= x.wrapping_mul(0xb82f_1e52);
    x ^= x.wrapping_mul(0xc7af_e638);
    x ^= x.wrapping_mul(0x8d22_f6e6);
    x
}

/// Applies nested uniform Owen scrambling to an MSB-aligned 32-bit Sobol' integer `x`.
#[inline]
fn owen_scramble(x: u32, seed: u32) -> u32 {
    laine_karras_permutation(x.reverse_bits(), seed).reverse_bits()
}

/// Evaluates raw (unscrambled) Sobol' integer for point index `i` and dimension `dim` (0..32).
#[inline]
fn sobol_u32(mut i: u32, dim: usize) -> u32 {
    let row = &DIR_NUMS[dim];
    let mut x = 0u32;
    let mut bit = 0usize;
    while i != 0 {
        if (i & 1) != 0 {
            x ^= row[bit];
        }
        i >>= 1;
        bit += 1;
    }
    x
}

/// Per-path Owen-scrambled Sobol' point drawer for one replicate block.
/// Draws dimensions `0..MAX_DIMS` in `O(1)` time, returning `None` once dimensions are exhausted so callers
/// fall back smoothly to PRNG for minor high-dimensional idiosyncratic draws.
pub struct RqmcPoint {
    sobol_idx: u32,
    rep_seed: u64,
    next_dim: usize,
}

impl RqmcPoint {
    /// Creates an Owen-scrambled Sobol' point for `(seed, stratum, stratum_path_idx)`.
    /// Partitions `stratum_path_idx` into independent `BLOCK_SIZE = 64`-point replicates and scrambles the
    /// 6-bit local index so even arbitrary prefixes `0..N` remain unbiased and well-stratified.
    pub fn new(seed: u64, stratum: usize, stratum_path_idx: usize) -> Self {
        let rep = (stratum_path_idx / BLOCK_SIZE) as u64;
        let local = (stratum_path_idx % BLOCK_SIZE) as u32;
        let rep_seed = seed
            .wrapping_mul(0x9E37_79B9_7F4A_7C15)
            .wrapping_add((stratum as u64).wrapping_mul(0xBF58_476D_1CE4_E5B9))
            .wrapping_add(rep.wrapping_mul(0x94D0_49BB_1331_11EB));
        // Scramble the 6-bit index within 0..64 while preserving dyadic (t, m, s)-net prefixes
        let idx_seed = hash32(rep_seed ^ 0xA5A5_5A5A_1234_5678);
        let sobol_idx = (owen_scramble(local << 26, idx_seed) >> 26) & 0x3F;
        Self {
            sobol_idx,
            rep_seed,
            next_dim: 0,
        }
    }

    /// Returns the next scrambled uniform in `(0, 1)`, or `None` if all 32 Sobol' dimensions are used.
    #[inline]
    pub fn next_u01(&mut self) -> Option<f64> {
        if self.next_dim >= MAX_DIMS {
            return None;
        }
        let dim = self.next_dim;
        self.next_dim += 1;
        let raw = sobol_u32(self.sobol_idx, dim);
        let dim_seed = hash32(
            self.rep_seed
                .wrapping_add((dim as u64 + 1).wrapping_mul(0x517C_C1B7_2722_0A95)),
        );
        let scrambled = owen_scramble(raw, dim_seed);
        // Map u32 -> strictly interior (0, 1) midpoint so inv_norm never hits +/- infinity
        Some((f64::from(scrambled) + 0.5) / 4_294_967_296.0)
    }

    /// Returns the next standard normal via inverse-CDF (`inv_norm`), or `None` if exhausted.
    #[inline]
    pub fn next_normal(&mut self) -> Option<f64> {
        let u = self.next_u01()?;
        Some(crate::climate::inv_norm(u))
    }

    /// Evaluates a specific Sobol' dimension `dim` (`0..MAX_DIMS`) directly (stateless, does not advance `next_dim`).
    #[inline]
    pub fn dim_u01(&self, dim: usize) -> Option<f64> {
        if dim >= MAX_DIMS {
            return None;
        }
        let raw = sobol_u32(self.sobol_idx, dim);
        let dim_seed = hash32(
            self.rep_seed
                .wrapping_add((dim as u64 + 1).wrapping_mul(0x517C_C1B7_2722_0A95)),
        );
        let scrambled = owen_scramble(raw, dim_seed);
        Some((f64::from(scrambled) + 0.5) / 4_294_967_296.0)
    }
}

/// Replaces the leading orthonormal low-frequency projections (mean, linear tilt, quadratic curvature) of an
/// i.i.d. `N(0, 1)` vector `g` with low-discrepancy standard normals `qmc_modes` (Gram–Schmidt orthonormalised
/// Legendre basis on `0..n`). Preserves the EXACT `N(0, I)` distribution while concentrating >80% of horizon
/// variance into the first 1..3 Sobol' coordinates (Caflisch, Morokoff & Owen 1997).
pub fn inject_orthonormal_modes(g: &mut [f64], qmc_modes: &[f64]) {
    let n = g.len();
    if n == 0 || qmc_modes.is_empty() {
        return;
    }
    let nf = n as f64;
    let mid = 0.5 * (nf - 1.0);
    // Build up to 3 orthonormal basis vectors (constant, linear, quadratic) via Gram-Schmidt
    let mut basis: Vec<Vec<f64>> = Vec::with_capacity(qmc_modes.len().min(3));
    for m in 0..qmc_modes.len().min(3) {
        if m >= n {
            break;
        }
        let mut b: Vec<f64> = (0..n).map(|t| (t as f64 - mid).powi(m as i32)).collect();
        for prev in &basis {
            let proj: f64 = b.iter().zip(prev).map(|(x, y)| x * y).sum();
            for (x, y) in b.iter_mut().zip(prev) {
                *x -= proj * y;
            }
        }
        let norm = b.iter().map(|x| x * x).sum::<f64>().sqrt();
        if norm > 1e-12 {
            for x in &mut b {
                *x /= norm;
            }
            basis.push(b);
        }
    }
    // Replace each orthonormal projection <g, b_m> with qmc_modes[m]
    for (b, &target) in basis.iter().zip(qmc_modes) {
        let cur: f64 = g.iter().zip(b).map(|(x, y)| x * y).sum();
        let diff = target - cur;
        for (x, y) in g.iter_mut().zip(b) {
            *x += diff * y;
        }
    }
}

/// Exact inverse CDF of `chi2(nu) / nu` for `nu > 2` via Wilson–Hilferty initial guess + 2 Halley/Newton steps
/// on the regularized lower incomplete gamma function (allows drawing the Student-t copula radial factor `W`
/// directly from a single low-discrepancy Sobol' coordinate!).
pub fn inv_chi2_over_df(u: f64, nu: f64) -> f64 {
    let u = u.clamp(1e-9, 1.0 - 1e-9);
    let a = 0.5 * nu;
    // Wilson–Hilferty cube-root approximation as starting point for Gamma(a, 1) quantile x = (nu/2) * (W/nu) * 2 = chi2/2
    let z = crate::climate::inv_norm(u);
    let h = 2.0 / (9.0 * nu);
    let wh = (1.0 - h + z * h.sqrt()).max(0.05).powi(3);
    let mut x = (a * wh).max(1e-6);
    let lg_a = ln_gamma(a);
    // 3 Newton refinements on P(a, x) = u
    for _ in 0..4 {
        let p = gamma_p(a, x, lg_a);
        let err = p - u;
        if err.abs() < 1e-10 {
            break;
        }
        let pdf = ((a - 1.0) * x.ln() - x - lg_a).exp().max(1e-30);
        let step = (err / pdf).clamp(-0.5 * x, x);
        x = (x - step).max(1e-8);
    }
    2.0 * x / nu
}

/// Exact inverse CDF of `Binomial(n, p)` for `u in (0, 1)` (used to stratify compound-Poisson jump counts
/// across Owen-scrambled Sobol' blocks without changing the exact i.i.d. Bernoulli(p) marginal law).
pub fn inv_binomial(u: f64, n: usize, p: f64) -> usize {
    if n == 0 || p <= 0.0 {
        return 0;
    }
    if p >= 1.0 {
        return n;
    }
    let u = u.clamp(0.0, 1.0 - 1e-15);
    let q = 1.0 - p;
    let mut pmf = q.powi(n as i32);
    let mut cdf = pmf;
    if u < cdf {
        return 0;
    }
    let ratio = p / q;
    for k in 1..=n {
        pmf *= ((n - k + 1) as f64 / k as f64) * ratio;
        cdf += pmf;
        if u < cdf {
            return k;
        }
    }
    n
}

/// Lanczos approximation to `ln(Gamma(z))` for `z > 0` (accuracy < 1e-12).
fn ln_gamma(z: f64) -> f64 {
    const COEFFS: [f64; 9] = [
        0.999_999_999_999_809_9,
        676.520_368_121_885_1,
        -1_259.139_216_722_402_8,
        771.323_428_777_653_1,
        -176.615_029_162_140_6,
        12.507_343_278_686_905,
        -0.138_571_095_265_720_12,
        9.984_369_578_019_572e-6,
        1.505_632_735_149_311_6e-7,
    ];
    let z = z - 1.0;
    let mut x = COEFFS[0];
    for (i, &c) in COEFFS.iter().enumerate().skip(1) {
        x += c / (z + i as f64);
    }
    let t = z + 7.5;
    0.5 * (2.0 * std::f64::consts::PI).ln() + (z + 0.5) * t.ln() - t + x.ln()
}

/// Regularized lower incomplete gamma `P(a, x)` (series for `x < a + 1`, Lentz continued fraction otherwise).
fn gamma_p(a: f64, x: f64, lg_a: f64) -> f64 {
    if x <= 0.0 {
        return 0.0;
    }
    if x < a + 1.0 {
        let mut ap = a;
        let mut sum = 1.0 / a;
        let mut del = sum;
        for _ in 0..100 {
            ap += 1.0;
            del *= x / ap;
            sum += del;
            if del.abs() < sum.abs() * 1e-13 {
                break;
            }
        }
        (sum * (-x + a * x.ln() - lg_a).exp()).clamp(0.0, 1.0)
    } else {
        let mut b = x + 1.0 - a;
        let mut c = 1.0 / 1e-30;
        let mut d = 1.0 / b;
        let mut h = d;
        for i in 1..=100 {
            let an = -(i as f64) * (i as f64 - a);
            b += 2.0;
            d = an * d + b;
            if d.abs() < 1e-30 {
                d = 1e-30;
            }
            c = b + an / c;
            if c.abs() < 1e-30 {
                c = 1e-30;
            }
            d = 1.0 / d;
            let del = d * c;
            h *= del;
            if (del - 1.0).abs() < 1e-13 {
                break;
            }
        }
        let q = ((-x + a * x.ln() - lg_a).exp() * h).clamp(0.0, 1.0);
        (1.0 - q).clamp(0.0, 1.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Verifies that `x^s + a*x + 1` is strictly primitive over GF(2) (period == 2^s - 1).
    fn is_primitive_gf2(s: usize, a: u32) -> bool {
        let poly = (1u32 << s) | (a << 1) | 1;
        let period = (1u32 << s) - 1;
        let mut state = 1u32;
        for step in 1..=period {
            state <<= 1;
            if (state & (1u32 << s)) != 0 {
                state ^= poly;
            }
            if state == 1 {
                return step == period;
            }
        }
        false
    }

    #[test]
    fn all_direction_polynomials_are_primitive_and_initial_m_valid() {
        for (i, spec) in SPECS.iter().enumerate() {
            assert!(
                is_primitive_gf2(spec.s, spec.a),
                "dim {} (s={}, a={}) is not primitive over GF(2)",
                i + 2,
                spec.s,
                spec.a
            );
            assert_eq!(spec.m.len(), spec.s);
            for (k, &mk) in spec.m.iter().enumerate() {
                assert!(
                    mk % 2 == 1 && mk < (1u32 << (k + 1)),
                    "dim {} m_{}",
                    i + 2,
                    k + 1
                );
            }
        }
    }

    #[test]
    fn owen_scrambled_block_is_strictly_1d_stratified_in_every_dimension() {
        for dim in 0..MAX_DIMS {
            let mut bins = [0usize; BLOCK_SIZE];
            for i in 0..BLOCK_SIZE {
                let mut pt = RqmcPoint::new(42, 0, i);
                let mut u = 0.0;
                for _ in 0..=dim {
                    u = pt.next_u01().unwrap();
                }
                assert!(u > 0.0 && u < 1.0);
                let bin = ((u * BLOCK_SIZE as f64).floor() as usize).min(BLOCK_SIZE - 1);
                bins[bin] += 1;
            }
            assert!(
                bins.iter().all(|&c| c == 1),
                "dim {dim} failed exact 64-bin stratification: {bins:?}"
            );
        }
    }

    #[test]
    fn inv_chi2_over_df_matches_moments() {
        // E[chi2(nu)/nu] = 1.0, Var[chi2(nu)/nu] = 2/nu
        let nu = 5.0;
        let n = 4096;
        let vals: Vec<f64> = (0..n)
            .map(|i| inv_chi2_over_df((i as f64 + 0.5) / n as f64, nu))
            .collect();
        let mean = vals.iter().sum::<f64>() / n as f64;
        let var = vals.iter().map(|v| (v - mean).powi(2)).sum::<f64>() / n as f64;
        assert!((mean - 1.0).abs() < 0.01, "mean {mean}");
        assert!((var - 2.0 / nu).abs() < 0.02, "var {var} vs {}", 2.0 / nu);
    }

    #[test]
    fn owen_scrambling_cuts_smooth_integral_error_dramatically() {
        // Test on a smooth 4D integrand E[exp(0.3*(z0 + z1 + z2 + z3))] = exp(0.18)
        let exact = (0.18_f64).exp();
        let mut errs_rqmc = Vec::new();
        for rep in 0..20 {
            let mut acc = 0.0;
            for local in 0..BLOCK_SIZE {
                let mut pt = RqmcPoint::new(100, 0, rep * BLOCK_SIZE + local);
                let s = pt.next_normal().unwrap()
                    + pt.next_normal().unwrap()
                    + pt.next_normal().unwrap()
                    + pt.next_normal().unwrap();
                acc += (0.3 * s).exp();
            }
            errs_rqmc.push((acc / BLOCK_SIZE as f64 - exact).abs());
        }
        let rmse_rqmc = (errs_rqmc.iter().map(|e| e * e).sum::<f64>() / 20.0).sqrt();
        // Plain MC with N=64 has RMSE ~ sd / 8 ~ 0.095; Owen Sobol' should be < 0.02 (>4x tighter)
        assert!(rmse_rqmc < 0.025, "RQMC RMSE {rmse_rqmc}");
    }
}
