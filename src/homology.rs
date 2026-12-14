//! Algebraic homology verifier for 3D cellular complexes (Strata L0.3).
//!
//! Incorporates all Opus 5.5 audit fixes:
//! - Unit-coefficient gate (|coeff| == 1 on regular cell complexes).
//! - Exact Z chain checks (B1*B2 == 0 and B2*B3 == 0).
//! - Dual-field sparse rank over BOTH F_2 and F_p (p = 1_000_000_007), dropping
//!   zero-mod-p entries BEFORE pivot selection so fake pivots are impossible.
//! - Torsion / non-embedding gate: any complex embedded in R^3 is torsion-free
//!   (Alexander duality), so rank_F2 != rank_Fp signals a compiler bug.
//! - Explicit space separation: closed complex homology vs circulation graph homology.

use serde_json::{json, Value as V};
use std::collections::{BTreeMap as Map, VecDeque};

pub type Column = Vec<(usize, i32)>;
type Res<T> = Result<T, String>;

const P: i64 = 1_000_000_007;

fn mod_p(x: i64) -> i64 {
    let r = x % P;
    if r < 0 { r + P } else { r }
}

fn mod_inv(mut a: i64) -> i64 {
    assert!(a > 0 && a < P, "zero pivot in mod_inv");
    let mut e = P - 2;
    let mut res = 1i64;
    while e > 0 {
        if e & 1 == 1 {
            res = (res as i128 * a as i128 % P as i128) as i64;
        }
        a = (a as i128 * a as i128 % P as i128) as i64;
        e >>= 1;
    }
    res
}

fn aggregate(mat: &[Column], max_row: usize, require_unit: bool) -> Res<Vec<Vec<(usize, i64)>>> {
    let mut out = Vec::with_capacity(mat.len());
    for col in mat {
        let mut d: Map<usize, i64> = Map::new();
        for &(r, w) in col {
            if r >= max_row {
                return Err("INDEX_OUT_OF_RANGE".into());
            }
            *d.entry(r).or_insert(0) += w as i64;
        }
        let mut clean = Vec::new();
        for (r, w) in d {
            if w != 0 {
                if require_unit && w.abs() != 1 {
                    return Err(format!("NON_UNIT_COEFF row={r} coeff={w}"));
                }
                clean.push((r, w));
            }
        }
        out.push(clean);
    }
    Ok(out)
}

fn check_exact_zero(left: &[Vec<(usize, i64)>], right: &[Vec<(usize, i64)>], code: &str) -> Res<()> {
    for col in right {
        let mut acc: Map<usize, i128> = Map::new();
        for &(e, s) in col {
            for &(v, t) in &left[e] {
                *acc.entry(v).or_insert(0) += (s as i128) * (t as i128);
            }
        }
        if acc.values().any(|&x| x != 0) {
            return Err(code.into());
        }
    }
    Ok(())
}

fn rank_mod_p(mat: &[Vec<(usize, i64)>]) -> usize {
    let mut basis: Map<usize, Map<usize, i64>> = Map::new();
    for col in mat {
        let mut cur: Map<usize, i64> = Map::new();
        for &(r, v) in col {
            let m = mod_p(v);
            if m != 0 {
                cur.insert(r, m);
            }
        }
        while let Some((&pivot, &factor)) = cur.iter().next() {
            if let Some(ref_col) = basis.get(&pivot) {
                for (&r, &val) in ref_col {
                    let existing = *cur.get(&r).unwrap_or(&0);
                    let updated = mod_p(existing - ((factor as i128 * val as i128) % P as i128) as i64);
                    if updated == 0 {
                        cur.remove(&r);
                    } else {
                        cur.insert(r, updated);
                    }
                }
            } else {
                break;
            }
        }
        if let Some((&pivot, &factor)) = cur.iter().next() {
            debug_assert!(factor != 0);
            let inv = mod_inv(factor);
            let mut norm = Map::new();
            for (r, val) in cur {
                norm.insert(r, ((val as i128 * inv as i128) % P as i128) as i64);
            }
            norm.insert(pivot, 1);
            basis.insert(pivot, norm);
        }
    }
    basis.len()
}

fn rank_f2(mat: &[Vec<(usize, i64)>]) -> usize {
    let mut basis: Map<usize, Vec<usize>> = Map::new(); // sorted row indices per pivot
    for col in mat {
        let mut cur: Vec<usize> = col.iter().filter(|&&(_, v)| (v & 1) != 0).map(|&(r, _)| r).collect();
        cur.sort_unstable();
        while let Some(&pivot) = cur.first() {
            if let Some(ref_col) = basis.get(&pivot) {
                // symmetric difference of two sorted vecs
                let mut next = Vec::with_capacity(cur.len() + ref_col.len());
                let (mut i, mut j) = (0, 0);
                while i < cur.len() && j < ref_col.len() {
                    if cur[i] < ref_col[j] {
                        next.push(cur[i]);
                        i += 1;
                    } else if ref_col[j] < cur[i] {
                        next.push(ref_col[j]);
                        j += 1;
                    } else {
                        i += 1;
                        j += 1;
                    }
                }
                next.extend_from_slice(&cur[i..]);
                next.extend_from_slice(&ref_col[j..]);
                cur = next;
            } else {
                break;
            }
        }
        if let Some(&pivot) = cur.first() {
            basis.insert(pivot, cur);
        }
    }
    basis.len()
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HomologyResult {
    pub betti: [usize; 4],
    pub ranks_fp: [usize; 3],
    pub ranks_f2: [usize; 3],
    pub euler: i64,
    pub torsion_free: bool,
}

pub fn verify_complex(
    nv: usize,
    b1: &[Column],
    b2: &[Column],
    b3: &[Column],
    require_unit: bool,
) -> Res<HomologyResult> {
    let a1 = aggregate(b1, nv, require_unit)?;
    let a2 = aggregate(b2, a1.len(), require_unit)?;
    let a3 = aggregate(b3, a2.len(), require_unit)?;
    check_exact_zero(&a1, &a2, "B1_B2_NONZERO")?;
    check_exact_zero(&a2, &a3, "B2_B3_NONZERO")?;

    let r1p = rank_mod_p(&a1);
    let r2p = rank_mod_p(&a2);
    let r3p = rank_mod_p(&a3);

    let r1_2 = rank_f2(&a1);
    let r2_2 = rank_f2(&a2);
    let r3_2 = rank_f2(&a3);

    let torsion_free = (r1p, r2p, r3p) == (r1_2, r2_2, r3_2);
    if !torsion_free {
        return Err(format!(
            "TORSION_OR_NONEMBEDDED fp=[{r1p},{r2p},{r3p}] f2=[{r1_2},{r2_2},{r3_2}]"
        ));
    }

    let n0 = nv;
    let n1 = a1.len();
    let n2 = a2.len();
    let n3 = a3.len();
    let betti = [
        n0 - r1p,
        n1 - r1p - r2p,
        n2 - r2p - r3p,
        n3 - r3p,
    ];
    let euler = n0 as i64 - n1 as i64 + n2 as i64 - n3 as i64;
    Ok(HomologyResult {
        betti,
        ranks_fp: [r1p, r2p, r3p],
        ranks_f2: [r1_2, r2_2, r3_2],
        euler,
        torsion_free,
    })
}

/// Graph homology (beta_0 = components, beta_1 = independent cycles = E - V + C)
/// for an undirected simple graph on `n_nodes` vertices with unique edges.
pub fn graph_homology(n_nodes: usize, edges: &[(usize, usize)]) -> (usize, usize) {
    let mut adj = vec![Vec::new(); n_nodes];
    let mut uniq = std::collections::BTreeSet::new();
    for &(u, v) in edges {
        if u < n_nodes && v < n_nodes && u != v {
            let e = (u.min(v), u.max(v));
            if uniq.insert(e) {
                adj[e.0].push(e.1);
                adj[e.1].push(e.0);
            }
        }
    }
    let mut seen = vec![false; n_nodes];
    let mut comps = 0usize;
    for i in 0..n_nodes {
        if seen[i] {
            continue;
        }
        comps += 1;
        seen[i] = true;
        let mut q = VecDeque::from([i]);
        while let Some(u) = q.pop_front() {
            for &w in &adj[u] {
                if !seen[w] {
                    seen[w] = true;
                    q.push_back(w);
                }
            }
        }
    }
    let beta1 = uniq.len() + comps - n_nodes;
    (comps, beta1)
}

pub fn homology_json(
    closed: &HomologyResult,
    n_rooms_excluding_out: usize,
    circ_edges_with_out: &[(usize, usize)],
    interior_face_components: usize,
) -> V {
    let (c_all_b0, c_all_b1) = graph_homology(n_rooms_excluding_out + 1, circ_edges_with_out);
    let inner_edges: Vec<(usize, usize)> = circ_edges_with_out
        .iter()
        .filter(|&&(a, b)| a > 0 && b > 0)
        .map(|&(a, b)| (a - 1, b - 1))
        .collect();
    let (c_in_b0, c_in_b1) = graph_homology(n_rooms_excluding_out, &inner_edges);
    json!({
        "closed_complex": {
            "betti": closed.betti,
            "euler": closed.euler,
            "torsion_free_f2_eq_fp": closed.torsion_free,
        },
        "interior_solid_components": interior_face_components,
        "circulation_graph": {
            "with_out": {"beta0": c_all_b0, "beta1": c_all_b1},
            "rooms_only": {"beta0": c_in_b0, "beta1": c_in_b1},
        }
    })
}
