//! Strata L0.5 scene buffers: compact, directly renderable geometry exported by the kernel itself
//! (`"scene": true` on `building/1`, `prism/1` and box documents). The viewer never re-derives
//! topology: floors, slab overlays and egress polylines come out of the same exact pipeline that
//! the homology and 2LSB checks verify.

use crate::arrangement::RPt;
use crate::num::{cross128, BigRat, Pt};
use crate::slab::{triangulate_simple_ccw, Tri};
use serde_json::{json, Value as V};
use std::cmp::Ordering;
use std::collections::{BTreeMap as Map, BTreeSet as Set};

type Res<T> = Result<T, String>;

/// Rational point -> f64 pair (mm).
pub fn f2(p: &RPt) -> [f64; 2] {
    [p.0.to_f64(), p.1.to_f64()]
}

/// Exact triangles of one CCW plan cell: triangles pass through, larger polygons are ear-clipped
/// exactly (`triangulate_simple_ccw` verifies area conservation).
pub fn tris_of_poly(poly: &[Pt]) -> Res<Vec<Tri>> {
    if poly.len() == 3 && cross128(poly[0], poly[1], poly[2]) > 0 {
        return Ok(vec![[poly[0], poly[1], poly[2]]]);
    }
    triangulate_simple_ccw(poly)
}

/// Clockwise-angle class of w measured from the back direction u, in (0, 360] degrees:
/// 0 = (0, 180), 1 = 180, 2 = (180, 360), 3 = 360 (w parallel to u).
fn cw_class(u: (&BigRat, &BigRat), w: (&BigRat, &BigRat)) -> u8 {
    let cr = &(u.0 * w.1) - &(u.1 * w.0);
    let dt = &(u.0 * w.0) + &(u.1 * w.1);
    match cr.signum() {
        -1 => 0,
        1 => 2,
        _ if dt.signum() < 0 => 1,
        _ => 3,
    }
}

/// Boundary loops of a union of CCW faces (Nanbeige P2 task; the swarm drafts failed, this is
/// re-derived from the hand-checked Python reference). A directed face edge is on the boundary iff
/// its reverse is absent. Loops are chained by the local-sector rule: arriving at b from a, leave by
/// the unused boundary edge with the smallest clockwise angle from (a - b), so two components
/// touching at a point stay separate while one region pinched at a vertex is one weakly simple loop.
/// Within one angle class, w1 precedes w2 iff cross(w1, w2) < 0, so no trigonometry is needed.
/// Outer loops come out CCW, hole loops CW; each loop starts at the first occurrence of its
/// smallest id, and loops are sorted.
pub fn boundary_loops(verts: &[RPt], faces: &[Vec<usize>]) -> Res<Vec<Vec<usize>>> {
    let mut edges: Set<(usize, usize)> = Set::new();
    for f in faces {
        for i in 0..f.len() {
            if !edges.insert((f[i], f[(i + 1) % f.len()])) {
                return Err("NON_MANIFOLD".into());
            }
        }
    }
    let bnd: Vec<(usize, usize)> = edges.iter().copied().filter(|&(a, b)| !edges.contains(&(b, a))).collect();
    let mut out_of: Map<usize, Vec<usize>> = Map::new();
    for &(a, b) in &bnd {
        out_of.entry(a).or_default().push(b);
    }
    let dir = |from: usize, to: usize| -> (BigRat, BigRat) {
        (&verts[to].0 - &verts[from].0, &verts[to].1 - &verts[from].1)
    };
    let mut used: Set<(usize, usize)> = Set::new();
    let mut loops: Vec<Vec<usize>> = Vec::new();
    for &start in &bnd {
        if used.contains(&start) {
            continue;
        }
        used.insert(start);
        let mut lp = vec![start.0];
        let (mut a, mut b) = start;
        let mut guard = bnd.len() + 1;
        while b != start.0 {
            guard = guard.checked_sub(1).ok_or("OPEN_CHAIN")?;
            let u = dir(b, a);
            let mut best: Option<(u8, (BigRat, BigRat), usize)> = None;
            for &c in out_of.get(&b).map(|v| v.as_slice()).unwrap_or(&[]) {
                if used.contains(&(b, c)) {
                    continue;
                }
                let w = dir(b, c);
                let cls = cw_class((&u.0, &u.1), (&w.0, &w.1));
                let better = match &best {
                    None => true,
                    Some((bc, bw, _)) => match cls.cmp(bc) {
                        Ordering::Less => true,
                        Ordering::Greater => false,
                        Ordering::Equal => (&(&w.0 * &bw.1) - &(&w.1 * &bw.0)).signum() < 0,
                    },
                };
                if better {
                    best = Some((cls, w, c));
                }
            }
            let (_, _, c) = best.ok_or("OPEN_CHAIN")?;
            lp.push(b);
            used.insert((b, c));
            a = b;
            b = c;
        }
        let k = (0..lp.len()).min_by_key(|&i| (lp[i], i)).unwrap();
        lp.rotate_left(k);
        loops.push(lp);
    }
    loops.sort();
    Ok(loops)
}

fn flat_tris(tris: &[Tri], z: Option<&dyn Fn(Pt) -> f64>) -> Vec<f64> {
    let mut out = Vec::with_capacity(tris.len() * 9);
    for t in tris {
        for p in t {
            out.extend([p[0] as f64, p[1] as f64]);
            if let Some(z) = z {
                out.push(z(p.to_owned()));
            }
        }
    }
    out
}

/// Scene buffer for `prism/1`: one extruded polygon per room under the common affine roof.
pub fn prism_scene(doc: &V) -> Res<V> {
    let pts: Map<String, Pt> = doc["vertices"]
        .as_object()
        .ok_or("VERTICES")?
        .iter()
        .map(|(k, v)| Ok((k.clone(), [v[0].as_i64().ok_or("BAD_INTEGER")?, v[1].as_i64().ok_or("BAD_INTEGER")?])))
        .collect::<Res<_>>()?;
    let pt = |v: &V| -> Res<Pt> { v.as_str().and_then(|k| pts.get(k)).copied().ok_or_else(|| format!("UNKNOWN_VERTEX {v}")) };
    let h = doc["height"].as_i64().ok_or("HEIGHT")? as f64;
    let sl = [doc["slope"][0].as_i64().unwrap_or(0), doc["slope"][1].as_i64().unwrap_or(0)];
    let top = |p: Pt| h + (sl[0] * p[0] + sl[1] * p[1]) as f64 / 1000.0;
    let mut rooms = Vec::new();
    let mut walls: Map<(Pt, Pt), Vec<String>> = Map::new();
    let mut bb = [f64::MAX, f64::MAX, 0.0, f64::MIN, f64::MIN, f64::MIN];
    for r in doc["rooms"].as_array().ok_or("ROOMS")? {
        let id = r["id"].as_str().ok_or("ROOM_ID")?.to_string();
        let ring: Vec<Pt> = r["loop"].as_array().ok_or("ROOM_LOOP")?.iter().map(pt).collect::<Res<_>>()?;
        let tris = triangulate_simple_ccw(&ring)?;
        for p in &ring {
            bb[0] = bb[0].min(p[0] as f64);
            bb[1] = bb[1].min(p[1] as f64);
            bb[3] = bb[3].max(p[0] as f64);
            bb[4] = bb[4].max(p[1] as f64);
            bb[5] = bb[5].max(top(*p));
        }
        for i in 0..ring.len() {
            let (p, q) = (ring[i], ring[(i + 1) % ring.len()]);
            walls.entry((p.min(q), p.max(q))).or_default().push(id.clone());
        }
        rooms.push(json!({
            "id": id,
            "floor_tris": flat_tris(&tris, None),
            "ceiling_tris": flat_tris(&tris, Some(&top)),
            "outline": {"outer": ring, "holes": []},
        }));
    }
    let walls: Vec<V> = walls
        .into_iter()
        .map(|((a, b), rs)| {
            let kind = if rs.len() == 1 { "exterior" } else { "interior" };
            json!({"a": a, "b": b, "z0": 0.0, "z1": [top(a), top(b)], "rooms": rs, "kind": kind})
        })
        .collect();
    let doors: Vec<V> = doc["doors"]
        .as_array()
        .map(|ds| {
            ds.iter()
                .filter_map(|d| {
                    Some(json!({"id": d["id"], "a": pt(&d["a"]).ok()?, "b": pt(&d["b"]).ok()?, "z0": 0.0,
                                "z1": d["height"].as_f64()?, "rooms": d["rooms"]}))
                })
                .collect()
        })
        .unwrap_or_default();
    Ok(json!({
        "schema": "strata.scene/1", "kind": "prism", "units": "mm", "bbox": bb,
        "storeys": [{"id": "L1", "z_mm": 0, "height_mm": h, "slope": sl, "rooms": rooms, "walls": walls, "doors": doors}],
        "slabs": [], "stairs": [], "egress": {},
    }))
}

/// Scene buffer for the orthogonal box backend: axis-aligned boxes per room plus door rectangles.
pub fn box_scene(doc: &V) -> Res<V> {
    let coord = |v: &V| -> Res<f64> {
        let n = if let Some(k) = v.as_str() { &doc["params"][k] } else { v };
        n.as_f64().ok_or_else(|| format!("INVALID_MM {v}"))
    };
    let mut bb = [f64::MAX, f64::MAX, f64::MAX, f64::MIN, f64::MIN, f64::MIN];
    let mut rooms = Vec::new();
    for r in doc["rooms"].as_array().ok_or("ROOMS")? {
        let mut boxes = Vec::new();
        for b in r["boxes"].as_array().ok_or("BOXES")? {
            let c: Vec<f64> = (0..6).map(|k| coord(&b[k])).collect::<Res<_>>()?;
            for k in 0..3 {
                bb[k] = bb[k].min(c[k]);
                bb[k + 3] = bb[k + 3].max(c[k + 3]);
            }
            boxes.push(c);
        }
        rooms.push(json!({"id": r["id"], "boxes": boxes}));
    }
    let mut doors = Vec::new();
    for d in doc["doors"].as_array().unwrap_or(&vec![]) {
        let (at, from, to) = (coord(&d["at"])?, coord(&d["from"])?, coord(&d["to"])?);
        let (a, b) = if d["axis"] == "x" { ([at, from], [at, to]) } else { ([from, at], [to, at]) };
        doors.push(json!({"id": d["id"], "a": a, "b": b, "z0": coord(&d["bottom"])?, "z1": coord(&d["top"])?, "rooms": d["rooms"]}));
    }
    Ok(json!({"schema": "strata.scene/1", "kind": "boxes", "units": "mm", "bbox": bb, "rooms": rooms, "doors": doors,
              "slabs": [], "stairs": [], "egress": {}}))
}
