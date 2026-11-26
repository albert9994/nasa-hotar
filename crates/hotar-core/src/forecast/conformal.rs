//! Small ridge solvers and the closed-form leave-one-out conformal residuals of the hybrid.

/// Solves `(A) x = b` and returns `(x, A^{-1})` for a small SPD matrix via Gauss-Jordan elimination.
pub fn solve_and_invert<const D: usize>(
    a: [[f64; D]; D],
    b: [f64; D],
) -> Option<([f64; D], [[f64; D]; D])> {
    let mut aug = [[0.0_f64; D]; D];
    let mut inv = [[0.0_f64; D]; D];
    for i in 0..D {
        aug[i] = a[i];
        inv[i][i] = 1.0;
    }
    for col in 0..D {
        let mut piv = col;
        let mut best = aug[col][col].abs();
        for (row, r_vals) in aug.iter().enumerate().skip(col + 1) {
            if r_vals[col].abs() > best {
                best = r_vals[col].abs();
                piv = row;
            }
        }
        if best < 1e-12 {
            return None;
        }
        aug.swap(col, piv);
        inv.swap(col, piv);
        let diag = aug[col][col];
        for j in 0..D {
            aug[col][j] /= diag;
            inv[col][j] /= diag;
        }
        for row in 0..D {
            if row == col {
                continue;
            }
            let f = aug[row][col];
            if f.abs() < 1e-15 {
                continue;
            }
            for j in 0..D {
                aug[row][j] -= f * aug[col][j];
                inv[row][j] -= f * inv[col][j];
            }
        }
    }
    let mut x = [0.0_f64; D];
    for i in 0..D {
        let mut s = 0.0;
        for j in 0..D {
            s += inv[i][j] * b[j];
        }
        x[i] = s;
    }
    Some((x, inv))
}

/// Fits Ridge regression `(X^T X + alpha I) w = X^T y + alpha prior`, returning `(w, (X^T X + alpha I)^{-1})`.
pub fn fit_ridge<const D: usize>(
    xs: &[[f64; D]],
    ys: &[f64],
    alpha: f64,
    prior: [f64; D],
) -> Option<([f64; D], [[f64; D]; D])> {
    let mut xtx = [[0.0_f64; D]; D];
    let mut xty = [0.0_f64; D];
    for i in 0..D {
        xtx[i][i] = alpha;
        xty[i] = alpha * prior[i];
    }
    for (x, &y) in xs.iter().zip(ys) {
        for i in 0..D {
            xty[i] += x[i] * y;
            for j in 0..D {
                xtx[i][j] += x[i] * x[j];
            }
        }
    }
    solve_and_invert(xtx, xty)
}

#[inline]
pub fn dot<const D: usize>(a: &[f64; D], b: &[f64; D]) -> f64 {
    let mut s = 0.0;
    for i in 0..D {
        s += a[i] * b[i];
    }
    s
}

#[inline]
pub fn quad<const D: usize>(x: &[f64; D], m: &[[f64; D]; D]) -> f64 {
    let mut s = 0.0;
    for i in 0..D {
        let mut row = 0.0;
        for j in 0..D {
            row += m[i][j] * x[j];
        }
        s += x[i] * row;
    }
    s
}

/// Leverage cap of the closed-form LOO residual (a near-singular fit must not blow the interval up).
pub const MAX_LEVERAGE: f64 = 0.65;

/// Exact closed-form leave-one-out residuals (Allen PRESS / jackknife+ style), back in relative-yield units
/// (`sy` times the z-scale residual over `1 - h_ii`) and centred on their mean.
pub fn loo_residuals<const D: usize>(
    x: &[[f64; D]],
    y_z: &[f64],
    w: &[f64; D],
    a_inv: &[[f64; D]; D],
    sy: f64,
) -> Vec<f64> {
    let mut loo_res: Vec<f64> = Vec::with_capacity(x.len());
    for (xi, &yz) in x.iter().zip(y_z) {
        let pred_z = dot(w, xi);
        let h_ii = quad(xi, a_inv).clamp(0.0, MAX_LEVERAGE);
        loo_res.push(sy * (yz - pred_z) / (1.0 - h_ii));
    }
    let r_mean = loo_res.iter().sum::<f64>() / loo_res.len().max(1) as f64;
    for r in &mut loo_res {
        *r -= r_mean;
    }
    loo_res
}
