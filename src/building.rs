//! Strata L0.3 multi-storey building compiler (`schema: "building/1"`).
//!
//! Combines:
//! - Multi-storey stacked polygonal rooms with typed holes (`courtyard | shaft | atrium`)
//! - Stacking invariant (only the top storey may have nonzero roof slope -> no wedge voids)
//! - CW-valid cellular complex per storey (rooms with holes are triangulated into regular
//!   3-ball triangular prisms so every 2-cell is a disk and every 3-cell is a 3-ball;
//!   verified via dual-field F_2 == F_p homology + unit-coefficient gate)
//! - Exact BigRat multi-storey 2LSB inter-storey slab partitioning with exact conservation & sliver report
//! - Unified steady-state thermal network across walls, doors, virtual links, roofs, ground, and 2LSB slabs
//! - Hardened regularized visibility-graph physical egress distances (honest f64 sum-of-roots + eps_bound)

use crate::egress::{segment_visible, shortest_egress};
use crate::homology::{homology_json, verify_complex, Column};
use crate::num::{cross128, on_seg128, proper_cross128, Pt};
use crate::slab::{compute_2lsb, signed_area2, validate_room_region, RoomRegion};
use crate::thermal::solve_network;
use serde_json::{json, Value as V};
use std::collections::{BTreeMap as Map, BTreeSet as Set, VecDeque};

type Res<T> = Result<T, String>;

fn name_ok(v: &V) -> Res<&str> {
    v.as_str()
        .filter(|s| {
            !s.is_empty()
                && s.len() <= 64
                && s.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_' || c == b'-' || c == b'$')
        })
        .ok_or_else(|| "INVALID_ID".into())
}

fn bounded(v: &V) -> Res<i64> {
    v.as_i64()
        .filter(|n| (-1_000_000..=1_000_000).contains(n))
        .ok_or_else(|| "BAD_INTEGER".into())
}

fn num_f64(v: &V) -> Res<f64> {
    v.as_f64()
        .filter(|x| x.is_finite() && x.abs() <= 1e6)
        .ok_or_else(|| "NUMBER_RANGE".into())
}

fn length_mm(a: Pt, b: Pt) -> f64 {
    ((a[0] - b[0]) as f64).hypot((a[1] - b[1]) as f64)
}

/// Triangulate a validated polygon-with-holes (`outer` CCW, `holes` CCW) into strictly valid
/// CCW triangles whose vertices are the exact input vertices (no Steiner points), preserving
/// every boundary edge and verifying exact area conservation.
/// Uses exact visibility bridges (keyhole splicing) + exact integer ear-clipping.
pub fn triangulate_polygon_with_holes(outer: &[Pt], holes: &[Vec<Pt>]) -> Res<Vec<[Pt; 3]>> {
    let mut expected_area2 = signed_area2(outer);
    for h in holes {
        expected_area2 -= signed_area2(h);
    }
    if expected_area2 <= 0 {
        return Err("NONPOSITIVE_HOLE_AREA".into());
    }

    // Order holes by descending max-x vertex (ties by max-y) so each bridge connects rightward
    // to already-bridged outer boundary without crossing unbridged holes.
    let mut hole_order: Vec<(usize, usize, Pt)> = holes
        .iter()
        .enumerate()
        .map(|(hi, h)| {
            let (vi, &p) = h
                .iter()
                .enumerate()
                .max_by_key(|&(_, pt)| (pt[0], pt[1]))
                .unwrap();
            (hi, vi, p)
        })
        .collect();
    hole_order.sort_by(|a, b| (b.2[0], b.2[1]).cmp(&(a.2[0], a.2[1])));

    // Start with outer loop (CCW) and splice each hole (reversed to CW so interior stays left).
    let mut poly: Vec<Pt> = outer.to_vec();
    let mut bridges: Vec<(Pt, Pt)> = Vec::new();
    let mut remaining_holes: Set<usize> = (0..holes.len()).collect();

    for (hi, h_vi, m_pt) in hole_order {
        remaining_holes.remove(&hi);
        // Find a vertex `poly[best_i]` such that open segment m_pt -> poly[best_i]:
        // 1) is visible in the original free region `outer \ union(holes)`
        // 2) does not cross or touch any existing bridge in its interior
        // 3) does not pass through any other vertex of `poly` or any hole strictly between endpoints
        // Prefer closest squared distance to keep bridges short and well-conditioned.
        let mut best: Option<(i128, usize)> = None;
        for (pi, &v_pt) in poly.iter().enumerate() {
            if v_pt == m_pt {
                continue;
            }
            if !segment_visible(outer, holes, m_pt, v_pt) {
                continue;
            }
            // Must not pass strictly through any other vertex of outer or holes
            let mut hits_mid_vert = false;
            for &ov in outer.iter().chain(holes.iter().flat_map(|h| h.iter())) {
                if ov != m_pt && ov != v_pt && on_seg128(m_pt, v_pt, ov) {
                    hits_mid_vert = true;
                    break;
                }
            }
            if hits_mid_vert {
                continue;
            }
            // Must not cross any prior bridge
            let mut crosses_bridge = false;
            for &(b1, b2) in &bridges {
                if proper_cross128(m_pt, v_pt, b1, b2)
                    || (b1 != m_pt && b1 != v_pt && on_seg128(m_pt, v_pt, b1))
                    || (b2 != m_pt && b2 != v_pt && on_seg128(m_pt, v_pt, b2))
                    || (m_pt != b1 && m_pt != b2 && on_seg128(b1, b2, m_pt))
                    || (v_pt != b1 && v_pt != b2 && on_seg128(b1, b2, v_pt))
                {
                    crosses_bridge = true;
                    break;
                }
            }
            if crosses_bridge {
                continue;
            }
            // Verify the bridge enters the interior of `poly` at `pi` (local cone check when v_pt is duplicated)
            let pn = poly.len();
            let prev = poly[(pi + pn - 1) % pn];
            let next = poly[(pi + 1) % pn];
            if !in_ccw_cone(prev, v_pt, next, m_pt) {
                continue;
            }
            let d2 = (v_pt[0] as i128 - m_pt[0] as i128).pow(2)
                + (v_pt[1] as i128 - m_pt[1] as i128).pow(2);
            if best.map_or(true, |(bd, _)| d2 < bd) {
                best = Some((d2, pi));
            }
        }
        let (_, splice_i) = best.ok_or_else(|| format!("HOLE_BRIDGE_FAILED hole={hi}"))?;
        let v_pt = poly[splice_i];
        bridges.push((m_pt, v_pt));

        // Build CW hole traversal starting and ending at m_pt
        let h = &holes[hi];
        let hn = h.len();
        let mut hole_cw = Vec::with_capacity(hn + 1);
        for k in 0..=hn {
            hole_cw.push(h[(h_vi + hn - (k % hn)) % hn]);
        }

        // Splice into poly at splice_i: ..., poly[splice_i], hole_cw..., poly[splice_i], ...
        let mut next_poly = Vec::with_capacity(poly.len() + hole_cw.len() + 1);
        next_poly.extend_from_slice(&poly[..=splice_i]);
        next_poly.extend(hole_cw);
        next_poly.push(v_pt);
        next_poly.extend_from_slice(&poly[(splice_i + 1)..]);
        poly = next_poly;
    }

    // Ear-clip the weakly-simple bridged polygon (handling repeated bridge endpoints by index!)
    let mut tris = Vec::new();
    let mut guard = poly.len() * poly.len() + 16;
    while poly.len() > 3 {
        if guard == 0 {
            return Err("HOLE_EARCLIP_STALLED".into());
        }
        guard -= 1;
        let n = poly.len();
        // First collapse any zero-area backtracks (a == c) exposed after clipping
        let mut collapsed = false;
        for i in 0..n {
            if poly[(i + n - 1) % n] == poly[(i + 1) % n] {
                poly.remove(i);
                collapsed = true;
                break;
            }
        }
        if collapsed {
            continue;
        }
        let mut ear_i = None;
        for i in 0..n {
            let a = poly[(i + n - 1) % n];
            let b = poly[i];
            let c = poly[(i + 1) % n];
            if cross128(a, b, c) <= 0 {
                continue;
            }
            // No other vertex strictly inside or on triangle (a, b, c) (allowing coincident endpoints a, b, c)
            let mut ok = true;
            for (j, &p) in poly.iter().enumerate() {
                if p == a || p == b || p == c {
                    continue;
                }
                if cross128(a, b, p) >= 0 && cross128(b, c, p) >= 0 && cross128(c, a, p) >= 0 {
                    ok = false;
                    break;
                }
                let _ = j;
            }
            // Also check diagonal (c -> a) does not properly cross any edge of poly
            if ok {
                for j in 0..n {
                    let u = poly[j];
                    let v = poly[(j + 1) % n];
                    if proper_cross128(a, c, u, v) {
                        ok = false;
                        break;
                    }
                }
            }
            if ok {
                ear_i = Some(i);
                break;
            }
        }
        let idx = ear_i.ok_or_else(|| "HOLE_EARCLIP_NO_EAR".to_string())?;
        let a = poly[(idx + n - 1) % n];
        let b = poly[idx];
        let c = poly[(idx + 1) % n];
        tris.push([a, b, c]);
        poly.remove(idx);
    }
    if poly.len() == 3 && cross128(poly[0], poly[1], poly[2]) > 0 {
        tris.push([poly[0], poly[1], poly[2]]);
    }

    let sum2: i128 = tris.iter().map(|t| cross128(t[0], t[1], t[2])).sum();
    if sum2 != expected_area2 {
        return Err(format!("HOLE_TRI_AREA_MISMATCH got={sum2} expected={expected_area2}"));
    }
    Ok(tris)
}

/// True iff vector `v -> target` lies strictly inside the CCW interior cone from `v -> next` to `v -> prev`.
fn in_ccw_cone(prev: Pt, v: Pt, next: Pt, target: Pt) -> bool {
    if cross128(prev, v, next) >= 0 {
        // Convex or straight corner: target must be strictly left of both prev->v and v->next
        cross128(prev, v, target) > 0 && cross128(v, next, target) > 0
    } else {
        // Reflex corner: target is NOT in the exterior wedge
        !(cross128(v, next, target) <= 0 && cross128(prev, v, target) <= 0)
    }
}

struct StoreyCompiled {
    id: String,
    z_mm: i64,
    height_mm: i64,
    slope: [i64; 2],
    regions: Vec<RoomRegion>,
    rooms_json: Vec<V>,
    walls_json: Vec<V>,
    doors_json: Vec<V>,
    homology: V,
    cells_counts: [usize; 4],
    room_ids: Vec<String>,
    // Per-room wall/door/virtual areas for unified building thermal network
    wall_links: Vec<(String, String, f64, f64, bool)>, // (a, b, opaque_m2, door_m2, is_virtual)
    circ_edges: Vec<(String, String)>,
    egress_json: Vec<V>,
}

fn compile_storey(
    s: &V,
    points: &Map<&str, Pt>,
    is_top_storey: bool,
) -> Res<StoreyCompiled> {
    let sid = name_ok(&s["id"])?.to_string();
    let z_mm = bounded(&s["z_mm"])?;
    let h_mm = bounded(&s["height_mm"])?;
    if h_mm <= 0 {
        return Err(format!("NONPOSITIVE_STOREY_HEIGHT {sid}"));
    }
    let slope = if s["slope"].is_null() {
        [0, 0]
    } else {
        [bounded(&s["slope"][0])?, bounded(&s["slope"][1])?]
    };
    if !is_top_storey && (slope[0] != 0 || slope[1] != 0) {
        return Err(format!("SLOPED_NON_TOP_STOREY {sid}"));
    }
    let height_um = |p: Pt| h_mm * 1000 + slope[0] * p[0] + slope[1] * p[1];
    let pt = |v: &V| -> Res<Pt> {
        let k = name_ok(v)?;
        points.get(k).copied().ok_or_else(|| format!("UNKNOWN_VERTEX {k}"))
    };

    let rooms_arr = s["rooms"].as_array().ok_or("STOREY_ROOMS")?;
    if rooms_arr.is_empty() || rooms_arr.len() > 256 {
        return Err("STOREY_ROOM_LIMIT".into());
    }

    let mut room_ids = Vec::new();
    let mut regions = Vec::new();
    let mut all_verts: Set<Pt> = Set::new();
    let mut raw_edges: Vec<(Pt, Pt, String)> = Vec::new();
    let mut room_outer_rings: Vec<Vec<Pt>> = Vec::new();
    let mut room_hole_rings: Vec<Vec<Vec<Pt>>> = Vec::new();
    let mut room_hole_kinds: Vec<Vec<String>> = Vec::new();
    let mut room_areas = Vec::new();
    let mut room_vols = Vec::new();

    for r in rooms_arr {
        let rid = name_ok(&r["id"])?.to_string();
        if rid == "OUT" || room_ids.contains(&rid) {
            return Err(format!("DUPLICATE_OR_RESERVED_ROOM {rid}"));
        }
        let outer_raw: Vec<Pt> = r["loop"]
            .as_array()
            .ok_or("ROOM_LOOP")?
            .iter()
            .map(pt)
            .collect::<Res<Vec<_>>>()?;
        let mut holes_raw = Vec::new();
        let mut hkinds = Vec::new();
        if let Some(harr) = r["holes"].as_array() {
            for hobj in harr {
                let kind = if let Some(ks) = hobj["kind"].as_str() {
                    if !matches!(ks, "courtyard" | "shaft" | "atrium") {
                        return Err(format!("INVALID_HOLE_KIND {ks}"));
                    }
                    ks.to_string()
                } else {
                    "courtyard".to_string()
                };
                let hloop = hobj["loop"]
                    .as_array()
                    .or_else(|| hobj.as_array())
                    .ok_or("HOLE_LOOP")?;
                let pts: Vec<Pt> = hloop.iter().map(pt).collect::<Res<Vec<_>>>()?;
                holes_raw.push(pts);
                hkinds.push(kind);
            }
        }
        let reg = RoomRegion {
            id: rid.clone(),
            outer: outer_raw,
            holes: holes_raw,
        };
        let (outer_ccw, holes_ccw) = validate_room_region(&reg)?;

        // Check roof clearance and compute exact area & volume
        let mut a2 = 0i128;
        let mut v6 = 0i128;
        for i in 0..outer_ccw.len() {
            let p = outer_ccw[i];
            let q = outer_ccw[(i + 1) % outer_ccw.len()];
            if height_um(p) <= 0 {
                return Err(format!("ROOF_COLLISION {rid} {p:?}"));
            }
            let c = cross128([0, 0], p, q);
            a2 += c;
            v6 += c * (height_um(p) + height_um(q) + height_um([0, 0])) as i128;
        }
        for h in &holes_ccw {
            for i in 0..h.len() {
                let p = h[i];
                let q = h[(i + 1) % h.len()];
                if height_um(p) <= 0 {
                    return Err(format!("ROOF_COLLISION {rid} {p:?}"));
                }
                let c = cross128([0, 0], p, q);
                a2 -= c;
                v6 -= c * (height_um(p) + height_um(q) + height_um([0, 0])) as i128;
            }
        }
        if a2 <= 0 {
            return Err(format!("ZERO_AREA {rid}"));
        }

        // Cross-room crossing check on outer boundaries
        for i in 0..outer_ccw.len() {
            let p = outer_ccw[i];
            let q = outer_ccw[(i + 1) % outer_ccw.len()];
            for &(u, w, ref owner) in &raw_edges {
                if proper_cross128(p, q, u, w) {
                    return Err(format!("CROSSING {rid} {owner} {p:?} {q:?}"));
                }
            }
            raw_edges.push((p, q, rid.clone()));
            all_verts.insert(p);
        }
        for h in &holes_ccw {
            for &p in h {
                all_verts.insert(p);
            }
        }

        room_ids.push(rid);
        regions.push(RoomRegion {
            id: reg.id,
            outer: outer_ccw.clone(),
            holes: holes_ccw.clone(),
        });
        room_outer_rings.push(outer_ccw);
        room_hole_rings.push(holes_ccw);
        room_hole_kinds.push(hkinds);
        room_areas.push(a2 as f64 / 2e6);
        room_vols.push(v6 as f64 / 6e12);
    }

    let n_rooms = room_ids.len();
    let mut ids_with_out = vec!["OUT".to_string()];
    ids_with_out.extend(room_ids.iter().cloned());

    // Refine outer edges by all incident vertices (T-junction noding), check same-side double use
    let mut uses: Map<(Pt, Pt), [usize; 2]> = Map::new();
    let mut refined_outers = Vec::with_capacity(n_rooms);
    for i in 0..n_rooms {
        let mut r = Vec::new();
        let ring = &room_outer_rings[i];
        for k in 0..ring.len() {
            let p = ring[k];
            let q = ring[(k + 1) % ring.len()];
            let mut cuts: Vec<Pt> = all_verts
                .range(p.min(q)..=p.max(q))
                .copied()
                .filter(|&x| on_seg128(p, q, x))
                .collect();
            if p > q {
                cuts.reverse();
            }
            cuts.pop();
            r.extend(cuts);
        }
        if r.iter().collect::<Set<_>>().len() != r.len() {
            return Err(format!("SELF_CONTACT {}", room_ids[i]));
        }
        for k in 0..r.len() {
            let p = r[k];
            let q = r[(k + 1) % r.len()];
            let slot = &mut uses.entry((p.min(q), p.max(q))).or_default()[(p > q) as usize];
            if *slot != 0 {
                return Err(format!("DOUBLE_USE {} {}", room_ids[i], ids_with_out[*slot]));
            }
            *slot = i + 1;
        }
        refined_outers.push(r);
    }

    // Build CW-valid 3D cell complex (B1, B2, B3) with strictly unit +-1 coefficients!
    // Rooms WITHOUT holes -> 1 simple polygonal prism (disk floor + disk ceiling + wall quads).
    // Rooms WITH holes -> triangulated via `triangulate_polygon_with_holes` into regular
    //   triangular prisms (every 2-cell is a topological disk, every 3-cell is a 3-ball!).
    let mut cell_polys: Vec<(usize, Vec<Pt>)> = Vec::new(); // (room_1based, ccw_disk_loop)
    let mut all_2d_edges: Set<(Pt, Pt)> = Set::new();
    for (&e, _) in &uses {
        all_2d_edges.insert(e);
    }
    for i in 0..n_rooms {
        if room_hole_rings[i].is_empty() {
            cell_polys.push((i + 1, refined_outers[i].clone()));
        } else {
            let tris = triangulate_polygon_with_holes(&refined_outers[i], &room_hole_rings[i])?;
            for tri in tris {
                for k in 0..3 {
                    let p = tri[k];
                    let q = tri[(k + 1) % 3];
                    all_2d_edges.insert((p.min(q), p.max(q)));
                }
                cell_polys.push((i + 1, tri.to_vec()));
            }
        }
    }
    // Also add hole boundary edges to `uses` so hole walls appear as interfaces to OUT
    for i in 0..n_rooms {
        for h in &room_hole_rings[i] {
            // Hole is CCW; room interior lies to the RIGHT of CCW hole edges (so CW traversal keeps room left)
            let hn = h.len();
            for k in 0..hn {
                let p = h[(hn - k) % hn];
                let q = h[(hn - k - 1) % hn];
                let key = (p.min(q), p.max(q));
                all_2d_edges.insert(key);
                let slot = &mut uses.entry(key).or_default()[(p > q) as usize];
                if *slot == 0 {
                    *slot = i + 1;
                }
            }
        }
    }

    let verts_2d: Vec<Pt> = all_verts.into_iter().collect();
    let edges_2d: Vec<(Pt, Pt)> = all_2d_edges.into_iter().collect();
    let nv = verts_2d.len();
    let ne = edges_2d.len();
    let v_idx = |p: Pt| verts_2d.binary_search(&p).unwrap();
    let e_idx = |p: Pt, q: Pt| edges_2d.binary_search(&(p.min(q), p.max(q))).unwrap();

    let mut b1: Vec<Column> = Vec::with_capacity(2 * ne + nv);
    for offset in [0, nv] {
        for &(p, q) in &edges_2d {
            b1.push(vec![(v_idx(p) + offset, -1), (v_idx(q) + offset, 1)]);
        }
    }
    for i in 0..nv {
        b1.push(vec![(i, -1), (i + nv, 1)]);
    }

    let mut b2: Vec<Column> = Vec::with_capacity(ne + 2 * cell_polys.len());
    for (j, &(p, q)) in edges_2d.iter().enumerate() {
        b2.push(vec![
            (j, 1),
            (2 * ne + v_idx(q), 1),
            (ne + j, -1),
            (2 * ne + v_idx(p), -1),
        ]);
    }
    let mut b3: Vec<Column> = Vec::with_capacity(cell_polys.len());
    for (_room_i, disk) in &cell_polys {
        let mut bottom = Vec::with_capacity(disk.len());
        let mut top = Vec::with_capacity(disk.len());
        let mut cell3 = Vec::with_capacity(disk.len() + 2);
        for k in 0..disk.len() {
            let p = disk[k];
            let q = disk[(k + 1) % disk.len()];
            let j = e_idx(p, q);
            let sgn = if p < q { 1 } else { -1 };
            bottom.push((j, sgn));
            top.push((ne + j, sgn));
            cell3.push((j, sgn));
        }
        let bot_idx = b2.len();
        let top_idx = bot_idx + 1;
        b2.push(bottom);
        b2.push(top);
        cell3.push((bot_idx, -1));
        cell3.push((top_idx, 1));
        b3.push(cell3);
    }

    // Verify exact Z d^2=0 AND dual-field F_2 == F_p homology with unit-coefficient gate!
    let hom = verify_complex(2 * nv, &b1, &b2, &b3, true)?;

    // Count independent face-connected solid components across rooms
    let mut room_adj = vec![Set::new(); n_rooms + 1];
    let mut wall_face_map: Map<(Pt, Pt), usize> = Map::new();
    let mut walls_json = Vec::new();
    let mut wall_pair_opaque: Map<(usize, usize), f64> = Map::new();
    for (wi, (&(p, q), &[a, b])) in uses.iter().enumerate() {
        wall_face_map.insert((p, q), wi);
        if a > 0 && b > 0 && a != b {
            room_adj[a].insert(b);
            room_adj[b].insert(a);
        }
        let area_m2 = length_mm(p, q) * (height_um(p) + height_um(q)) as f64 / 2e9;
        let pair = (a.min(b), a.max(b));
        *wall_pair_opaque.entry(pair).or_insert(0.0) += area_m2;
        walls_json.push(json!({
            "id": wi,
            "a": p,
            "b": q,
            "rooms": [ids_with_out[a], ids_with_out[b]],
            "area": area_m2,
        }));
    }
    let mut solid_seen = vec![false; n_rooms + 1];
    let mut interior_comps = 0usize;
    for i in 1..=n_rooms {
        if solid_seen[i] {
            continue;
        }
        interior_comps += 1;
        solid_seen[i] = true;
        let mut q = VecDeque::from([i]);
        while let Some(u) = q.pop_front() {
            for &w in &room_adj[u] {
                if !solid_seen[w] {
                    solid_seen[w] = true;
                    q.push_back(w);
                }
            }
        }
    }

    // Parse virtual pairs
    let mut virtual_pairs: Set<(usize, usize)> = Set::new();
    if let Some(varr) = s["virtual"].as_array() {
        for vp in varr {
            let a = ids_with_out
                .iter()
                .position(|x| Some(x.as_str()) == vp[0].as_str())
                .ok_or("UNKNOWN_VIRTUAL_ROOM")?;
            let b = ids_with_out
                .iter()
                .position(|x| Some(x.as_str()) == vp[1].as_str())
                .ok_or("UNKNOWN_VIRTUAL_ROOM")?;
            let pair = (a.min(b), a.max(b));
            if pair.0 == 0 || pair.0 == pair.1 {
                return Err("INVALID_VIRTUAL".into());
            }
            virtual_pairs.insert(pair);
        }
    }

    // Doors on this storey
    let mut doors_json = Vec::new();
    let mut occupied: Map<usize, Vec<(Pt, Pt)>> = Map::new();
    let mut door_labels: Set<String> = Set::new();
    let mut circ_idx_edges: Vec<(usize, usize)> = Vec::new();
    let mut circ_edges: Vec<(String, String)> = Vec::new();
    let mut pair_door_area: Map<(usize, usize), f64> = Map::new();
    let mut room_door_anchors: Map<usize, Vec<Pt>> = Map::new();
    let mut room_exit_anchors: Map<usize, Vec<Pt>> = Map::new();

    if let Some(darr) = s["doors"].as_array() {
        for door in darr {
            let did = name_ok(&door["id"])?.to_string();
            if !door_labels.insert(did.clone()) || ids_with_out.contains(&did) {
                return Err(format!("DUPLICATE_ID {did}"));
            }
            let p = pt(&door["a"])?;
            let q = pt(&door["b"])?;
            let ht = bounded(&door["height"])?;
            if p == q || ht <= 0 || 1000 * ht > height_um(p).min(height_um(q)) {
                return Err(format!("BAD_APERTURE {did}"));
            }
            let (a, b) = (p.min(q), p.max(q));
            let mut cursor = a;
            let mut pieces = Vec::new();
            let mut matched_pair = None;
            for (&(u, v), &[l, r]) in &uses {
                if !on_seg128(u, v, cursor)
                    || v <= cursor
                    || cross128(a, b, u) != 0
                    || cross128(a, b, v) != 0
                {
                    continue;
                }
                let end = v.min(b);
                let j = wall_face_map[&(u, v)];
                if door["rooms"] != json!([ids_with_out[l], ids_with_out[r]])
                    && door["rooms"] != json!([ids_with_out[r], ids_with_out[l]])
                {
                    return Err(format!("HOST_CHANGED {did} at {cursor:?} {} {}", ids_with_out[l], ids_with_out[r]));
                }
                let taken = occupied.entry(j).or_default();
                if taken.iter().any(|&(x, y)| cursor < y && end > x) {
                    return Err(format!("PORT_OVERLAP {did}"));
                }
                taken.push((cursor, end));
                pieces.push(json!([j, cursor, end]));
                matched_pair = Some((l.min(r), l.max(r)));
                cursor = end;
                if cursor == b {
                    break;
                }
            }
            if cursor != b {
                return Err(format!("DETACHED {did} at {cursor:?}"));
            }
            let d_area = length_mm(p, q) * ht as f64 / 1e6;
            let mp = matched_pair.unwrap();
            *pair_door_area.entry(mp).or_insert(0.0) += d_area;
            circ_idx_edges.push(mp);
            circ_edges.push((ids_with_out[mp.0].clone(), ids_with_out[mp.1].clone()));
            let mid = [(p[0] + q[0]) / 2, (p[1] + q[1]) / 2];
            if mp.0 == 0 {
                room_exit_anchors.entry(mp.1).or_default().push(mid);
            } else {
                room_door_anchors.entry(mp.0).or_default().push(mid);
                room_door_anchors.entry(mp.1).or_default().push(mid);
            }
            doors_json.push(json!({
                "id": did,
                "a": p,
                "b": q,
                "rooms": [ids_with_out[mp.0], ids_with_out[mp.1]],
                "fragments": pieces,
                "area": d_area,
            }));
        }
    }
    for &vp in &virtual_pairs {
        circ_idx_edges.push(vp);
        circ_edges.push((ids_with_out[vp.0].clone(), ids_with_out[vp.1].clone()));
    }

    // BFS hops on this storey
    let mut adj = vec![Vec::new(); n_rooms + 1];
    for &(a, b) in &circ_idx_edges {
        adj[a].push(b);
        adj[b].push(a);
    }
    let mut hops = vec![None; n_rooms + 1];
    hops[0] = Some(0usize);
    let mut bq = VecDeque::from([0]);
    while let Some(u) = bq.pop_front() {
        for &w in &adj[u] {
            if hops[w].is_none() {
                hops[w] = Some(hops[u].unwrap() + 1);
                bq.push_back(w);
            }
        }
    }

    // Build wall thermal links (deducting door area from opaque wall area)
    let mut wall_links = Vec::new();
    for (&(a, b), &tot_area) in &wall_pair_opaque {
        let d_area = *pair_door_area.get(&(a, b)).unwrap_or(&0.0);
        let opaque = (tot_area - d_area).max(0.0);
        let is_virt = virtual_pairs.contains(&(a, b));
        wall_links.push((ids_with_out[a].clone(), ids_with_out[b].clone(), opaque, d_area, is_virt));
    }

    // Optional physical visibility-graph egress per room (if room specifies `egress_sources` and/or `exits`)
    let mut egress_json = Vec::new();
    for (idx, r) in rooms_arr.iter().enumerate() {
        let has_req = r["egress_sources"].is_array() || r["exits"].is_array();
        if !has_req {
            continue;
        }
        let sources: Vec<Pt> = if let Some(arr) = r["egress_sources"].as_array() {
            arr.iter()
                .map(|p| Ok([bounded(&p[0])?, bounded(&p[1])?]))
                .collect::<Res<Vec<_>>>()?
        } else {
            regions[idx].outer.clone()
        };
        let mut exits: Vec<Pt> = if let Some(arr) = r["exits"].as_array() {
            arr.iter()
                .map(|p| Ok([bounded(&p[0])?, bounded(&p[1])?]))
                .collect::<Res<Vec<_>>>()?
        } else {
            Vec::new()
        };
        if exits.is_empty() {
            if let Some(ea) = room_exit_anchors.get(&(idx + 1)) {
                exits.extend(ea.iter().copied());
            }
        }
        let er = shortest_egress(&regions[idx], &sources, &exits)?;
        let max_m = er.distances_m.iter().flatten().copied().reduce(f64::max);
        egress_json.push(json!({
            "room": room_ids[idx],
            "distances_m": er.distances_m,
            "max_travel_m": max_m,
            "eps_bound_m": er.eps_bound_m,
            "clearance_mm": er.clearance_mm,
            "visibility_nodes": er.nodes_count,
            "visibility_edges": er.visible_edges,
        }));
    }

    let slope_factor = (1.0 + (slope[0] as f64 / 1000.0).powi(2) + (slope[1] as f64 / 1000.0).powi(2)).sqrt();
    let rooms_json: Vec<V> = (0..n_rooms)
        .map(|i| {
            json!({
                "id": room_ids[i],
                "storey": sid,
                "area": room_areas[i],
                "volume": room_vols[i],
                "roof_factor": slope_factor,
                "hops_storey": hops[i + 1],
                "hole_kinds": room_hole_kinds[i],
                "cw_cells": if room_hole_rings[i].is_empty() { 1 } else { cell_polys.iter().filter(|(ri, _)| *ri == i + 1).count() },
            })
        })
        .collect();

    let hom_v = homology_json(&hom, n_rooms, &circ_idx_edges, interior_comps);

    Ok(StoreyCompiled {
        id: sid,
        z_mm,
        height_mm: h_mm,
        slope,
        regions,
        rooms_json,
        walls_json,
        doors_json,
        homology: hom_v,
        cells_counts: [2 * nv, b1.len(), b2.len(), b3.len()],
        room_ids,
        wall_links,
        circ_edges,
        egress_json,
    })
}

pub fn compile(doc: &V) -> Res<V> {
    let mut points = Map::new();
    for (k, v) in doc["vertices"].as_object().ok_or("VERTICES")? {
        name_ok(&json!(k))?;
        points.insert(k.as_str(), [bounded(&v[0])?, bounded(&v[1])?]);
    }
    let storeys_arr = doc["storeys"].as_array().ok_or("STOREYS")?;
    if storeys_arr.is_empty() {
        return Err("EMPTY_BUILDING".into());
    }

    // Compile each storey in ascending elevation order; enforce contiguous stacking z_{k+1} == z_k + h_k
    let mut compiled: Vec<StoreyCompiled> = Vec::with_capacity(storeys_arr.len());
    let mut global_room_ids: Vec<String> = vec!["OUT".into()];
    let mut global_room_temps: Vec<Option<f64>> = vec![None];
    let mut global_room_watts: Vec<f64> = vec![0.0];

    for (si, s) in storeys_arr.iter().enumerate() {
        let is_top = si + 1 == storeys_arr.len();
        let sc = compile_storey(s, &points, is_top)?;
        if si > 0 {
            let prev = &compiled[si - 1];
            if sc.z_mm != prev.z_mm + prev.height_mm {
                return Err(format!(
                    "NON_CONTIGUOUS_STACKING prev={} z={} h={} next={} z={}",
                    prev.id, prev.z_mm, prev.height_mm, sc.id, sc.z_mm
                ));
            }
        }
        // Check globally unique room IDs across storeys
        for (ri, rid) in sc.room_ids.iter().enumerate() {
            if global_room_ids.contains(rid) {
                return Err(format!("DUPLICATE_GLOBAL_ROOM {rid}"));
            }
            global_room_ids.push(rid.clone());
            let r_val = &s["rooms"][ri];
            global_room_temps.push(if r_val["temp"].is_null() {
                None
            } else {
                Some(num_f64(&r_val["temp"])?)
            });
            global_room_watts.push(if r_val["watts"].is_null() {
                0.0
            } else {
                num_f64(&r_val["watts"])?
            });
        }
        compiled.push(sc);
    }

    // Compute exact BigRat 2LSB inter-storey slabs between every adjacent pair (k, k+1)
    let mut slabs_json = Vec::new();
    let mut all_slab_links: Vec<(String, String, f64)> = Vec::new();
    for si in 0..(compiled.len() - 1) {
        let res = compute_2lsb(&compiled[si].regions, &compiled[si + 1].regions)?;
        let ifaces: Vec<V> = res
            .interfaces
            .iter()
            .map(|it| {
                all_slab_links.push((it.lower.clone(), it.upper.clone(), it.area_m2));
                json!({
                    "lower": it.lower,
                    "upper": it.upper,
                    "area_mm2_rat": it.area_mm2.as_dec_pair(),
                    "area_m2": it.area_m2,
                })
            })
            .collect();
        slabs_json.push(json!({
            "between": [compiled[si].id, compiled[si + 1].id],
            "conserved_exact": res.conserved_exact,
            "sliver_count": res.sliver_count,
            "sliver_area_m2": res.sliver_area_m2,
            "interfaces": ifaces,
        }));
    }

    // Ground slab (storey 0 -> OUT) and top roof (last storey -> OUT with slope factor)
    for r in &compiled[0].rooms_json {
        let rid = r["id"].as_str().unwrap().to_string();
        let area = r["area"].as_f64().unwrap();
        all_slab_links.push(("OUT".into(), rid, area));
    }
    let last = compiled.last().unwrap();
    for r in &last.rooms_json {
        let rid = r["id"].as_str().unwrap().to_string();
        let area = r["area"].as_f64().unwrap() * r["roof_factor"].as_f64().unwrap();
        all_slab_links.push((rid, "OUT".into(), area));
    }

    // Building-wide circulation (all storey doors + vertical stair/connector links)
    let id_to_idx = |id: &str| -> Res<usize> {
        global_room_ids
            .iter()
            .position(|x| x == id)
            .ok_or_else(|| format!("UNKNOWN_BUILDING_ROOM {id}"))
    };
    let n_global = global_room_ids.len();
    let mut g_adj = vec![Vec::new(); n_global];
    let mut g_edges: Vec<(usize, usize)> = Vec::new();
    for sc in &compiled {
        for (a, b) in &sc.circ_edges {
            let ia = id_to_idx(a)?;
            let ib = id_to_idx(b)?;
            g_adj[ia].push(ib);
            g_adj[ib].push(ia);
            g_edges.push((ia, ib));
        }
    }
    if let Some(stairs) = doc["stairs"].as_array() {
        for st in stairs {
            let a = id_to_idx(name_ok(&st["rooms"][0])?)?;
            let b = id_to_idx(name_ok(&st["rooms"][1])?)?;
            if a == 0 || b == 0 || a == b {
                return Err("INVALID_STAIR".into());
            }
            g_adj[a].push(b);
            g_adj[b].push(a);
            g_edges.push((a, b));
        }
    }
    let mut g_hops = vec![None; n_global];
    g_hops[0] = Some(0usize);
    let mut q = VecDeque::from([0]);
    while let Some(u) = q.pop_front() {
        for &w in &g_adj[u] {
            if g_hops[w].is_none() {
                g_hops[w] = Some(g_hops[u].unwrap() + 1);
                q.push_back(w);
            }
        }
    }

    // Optional unified building-wide thermal solve
    let thermal_json = if !doc["outside"].is_null() && !doc["u"].is_null() {
        let outside = num_f64(&doc["outside"])?;
        global_room_temps[0] = Some(outside);
        let u_out = num_f64(&doc["u"]["outside"])?;
        let u_in = num_f64(&doc["u"]["inside"])?;
        let u_virt = if doc["u"]["virtual"].is_null() { u_in } else { num_f64(&doc["u"]["virtual"])? };
        let u_door = num_f64(&doc["u"]["door"])?;
        let u_slab = if doc["u"]["slab"].is_null() { u_in } else { num_f64(&doc["u"]["slab"])? };
        if u_out <= 0.0 || u_in <= 0.0 || u_virt <= 0.0 || u_door <= 0.0 || u_slab <= 0.0 {
            return Err("NONPOSITIVE_CONDUCTANCE".into());
        }
        let mut edges = Vec::new();
        for sc in &compiled {
            for (a, b, opaque, door, is_virt) in &sc.wall_links {
                let ia = id_to_idx(a)?;
                let ib = id_to_idx(b)?;
                let u_wall = if *is_virt {
                    u_virt
                } else if ia == 0 || ib == 0 {
                    u_out
                } else {
                    u_in
                };
                let w = opaque * u_wall + door * u_door;
                if w > 0.0 {
                    edges.push((ia, ib, w));
                }
            }
        }
        for (a, b, area_m2) in &all_slab_links {
            let ia = id_to_idx(a)?;
            let ib = id_to_idx(b)?;
            let u = if ia == 0 || ib == 0 { u_out } else { u_slab };
            let w = area_m2 * u;
            if w > 0.0 {
                edges.push((ia, ib, w));
            }
        }
        let sol = solve_network(n_global, &edges, &global_room_temps, &global_room_watts)?;
        let room_t: Vec<V> = (1..n_global)
            .map(|i| {
                json!({
                    "id": global_room_ids[i],
                    "temp": sol.temps[i],
                    "load": sol.flux[i] - global_room_watts[i],
                })
            })
            .collect();
        Some(json!({
            "outsideWatts": sol.outside_watts,
            "balance": sol.balance,
            "rooms": room_t,
            "note": "steady-state diagonal conductance network; virtual U is an assumed air-exchange proxy",
        }))
    } else {
        None
    };

    let (circ_all_b0, circ_all_b1) = crate::homology::graph_homology(n_global, &g_edges);
    let inner_g_edges: Vec<(usize, usize)> = g_edges
        .iter()
        .filter(|&&(a, b)| a > 0 && b > 0)
        .map(|&(a, b)| (a - 1, b - 1))
        .collect();
    let (circ_in_b0, circ_in_b1) = crate::homology::graph_homology(n_global - 1, &inner_g_edges);

    let storeys_out: Vec<V> = compiled
        .iter()
        .map(|sc| {
            json!({
                "id": sc.id,
                "z_mm": sc.z_mm,
                "height_mm": sc.height_mm,
                "slope": sc.slope,
                "cells": sc.cells_counts,
                "homology": sc.homology,
                "rooms": sc.rooms_json,
                "walls": sc.walls_json,
                "doors": sc.doors_json,
                "egress": sc.egress_json,
            })
        })
        .collect();

    let global_rooms_hops: Map<String, V> = (1..n_global)
        .map(|i| (global_room_ids[i].clone(), json!(g_hops[i])))
        .collect();

    let mut out = json!({
        "schema": "building/1",
        "storeys": storeys_out,
        "slabs_2lsb": slabs_json,
        "building_hops": global_rooms_hops,
        "building_circulation_homology": {
            "with_out": {"beta0": circ_all_b0, "beta1": circ_all_b1},
            "rooms_only": {"beta0": circ_in_b0, "beta1": circ_in_b1},
        },
        "chain": true,
    });
    if let Some(th) = thermal_json {
        out["thermal"] = th;
    }
    Ok(out)
}
