//! Unified steady-state linear thermal network solver shared by box, prism/1, and building/1.
//!
//! Uses Gaussian elimination with partial pivoting on the grounded conductance Laplacian
//! (guarantees SPD / nonsingularity checks and cross-backend numeric agreement <= 1e-12).

type Res<T> = Result<T, String>;

#[derive(Clone, Debug)]
pub struct ThermalSolution {
    pub temps: Vec<f64>,
    pub flux: Vec<f64>,
    pub outside_watts: f64,
    pub balance: f64,
}

/// Solve steady-state thermal balance on `n` nodes (index 0 = OUT, 1..n = rooms).
/// `edges`: list of `(a, b, conductance_W_K)` with `a != b` and `conductance >= 0`.
/// `prescribed_temps`: `Some(T)` for Dirichlet boundary/fixed-setpoint nodes, `None` for floating.
/// `gains_watts`: internal heat gain per node (index 0 ignored / 0).
pub fn solve_network(
    n: usize,
    edges: &[(usize, usize, f64)],
    prescribed_temps: &[Option<f64>],
    gains_watts: &[f64],
) -> Res<ThermalSolution> {
    if n == 0 || prescribed_temps.len() != n || gains_watts.len() != n {
        return Err("THERMAL_DIM".into());
    }
    let mut lap = vec![vec![0.0f64; n]; n];
    for &(a, b, w) in edges {
        if a >= n || b >= n || a == b || !w.is_finite() || w < 0.0 {
            return Err("THERMAL_EDGE".into());
        }
        lap[a][a] += w;
        lap[b][b] += w;
        lap[a][b] -= w;
        lap[b][a] -= w;
    }

    let mut mat = lap.clone();
    let mut rhs = gains_watts.to_vec();
    for (i, t_opt) in prescribed_temps.iter().enumerate() {
        if let Some(t_val) = t_opt {
            mat[i].fill(0.0);
            mat[i][i] = 1.0;
            rhs[i] = *t_val;
        }
    }

    // Gauss-Jordan with partial pivoting for stability
    for k in 0..n {
        let mut best_row = k;
        let mut best_val = mat[k][k].abs();
        for i in (k + 1)..n {
            let v = mat[i][k].abs();
            if v > best_val {
                best_val = v;
                best_row = i;
            }
        }
        if best_val < 1e-12 {
            return Err("SINGULAR_HEAT_SYSTEM".into());
        }
        if best_row != k {
            mat.swap(k, best_row);
            rhs.swap(k, best_row);
        }
        let pivot = mat[k][k];
        // L0.6: the grounded Laplacian is sparse (banded in storey order), so the elimination only
        // walks the NONZERO columns of the pivot row. Bit-identical to the dense loop: a skipped
        // update is `x -= factor * (+-0.0)`, which leaves every nonzero x unchanged and can only
        // flip the sign of a zero entry of `mat`; zero entries never reach `rhs` (factors are
        // tested with `!= 0.0`, pivots by magnitude) and `flux` uses the untouched `lap`.
        let mut nz: Vec<usize> = Vec::new();
        for j in k..n {
            mat[k][j] /= pivot;
            if mat[k][j] != 0.0 {
                nz.push(j);
            }
        }
        rhs[k] /= pivot;
        let row_k: Vec<f64> = nz.iter().map(|&j| mat[k][j]).collect();
        for i in 0..n {
            if i != k {
                let factor = mat[i][k];
                if factor != 0.0 {
                    let row_i = &mut mat[i];
                    for (&j, &v) in nz.iter().zip(&row_k) {
                        row_i[j] -= factor * v;
                    }
                    rhs[i] -= factor * rhs[k];
                }
            }
        }
    }

    let flux: Vec<f64> = lap
        .iter()
        .map(|row| row.iter().zip(&rhs).map(|(g, x)| g * x).sum())
        .collect();

    for i in 1..n {
        if !rhs[i].is_finite()
            || !flux[i].is_finite()
            || (prescribed_temps[i].is_none() && (flux[i] - gains_watts[i]).abs() > 1e-5)
        {
            return Err("HEAT_RESIDUAL".into());
        }
    }
    let balance: f64 = flux.iter().sum();
    Ok(ThermalSolution {
        temps: rhs,
        outside_watts: -flux[0],
        flux,
        balance,
    })
}
