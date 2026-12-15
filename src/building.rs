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

use crate::arrangement::{point_in_ring_rat, LevelOverlay};
use crate::egress::{
    build_travel_certificate, building_egress, building_egress_full, segment_visible, shortest_egress, EgressOptions,
    EgressRoomInput, PortalInput, Sampler, StairInput,
};
use crate::ibc::{decimal_rational, CodeSpec, ExitKind, ExitTag, IbcDoor, IbcInput, IbcRoom, IbcStair, Limits, RoomTags};
use crate::ifcx::{build_ifcx, IfcxInput, IfcxStoreyInput};
use crate::scene::{boundary_loops, f2, tris_of_poly};
use crate::separation::{analyze_separations, parse_code_separations, parse_storey_ratings, RatingSpec, SeparationInterface};
use crate::homology::{graph_homology, homology_json, verify_complex, Column};
use crate::num::{cross128, gcd128, isqrt128, on_seg128, proper_cross128, BigInt, BigRat, Pt};
use crate::slab::{compute_2lsb, pairwise_overlaps, signed_area2, validate_room_region, RoomRegion, Slab2LsbResult};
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
    /// per-element input problems that were skipped instead of aborting the compile (L0.9)
    diagnostics: Vec<V>,
    homology: V,
    cells_counts: [usize; 4],
    room_ids: Vec<String>,
    // Per-room wall/door/virtual areas for unified building thermal network
    wall_links: Vec<(String, String, f64, f64, bool)>, // (a, b, opaque_m2, door_m2, is_virtual)
    circ_edges: Vec<(String, String)>,
    egress_json: Vec<V>,
    // L0.4: plan complex retained for global inter-storey gluing and building egress
    cell_polys: Vec<(usize, Vec<Pt>)>,
    edges_2d: Vec<(Pt, Pt)>,
    verts_2d: Vec<Pt>,
    room_area2: Vec<i128>,
    portals: Vec<(String, Pt, Pt, usize, usize, bool)>, // (id, a, b, local room, local room or 0=OUT, virtual)
    egress_sources: Vec<Option<Vec<Pt>>>,
    // L0.6 IBC tags (all optional; untagged documents compile byte-identically to L0.5)
    room_tags: Vec<RoomTags>,
    door_tags: Map<String, (Option<ExitTag>, Option<i64>)>,
    // L0.7 fire separations (all optional; omitted when absent)
    slab_rating: Option<RatingSpec>,
    wall_ratings: Map<(String, String), RatingSpec>,
    wall_pair_area_rat: Map<(usize, usize), BigRat>,
}

/// L0.6 room tags: exit_enclosure, occupancy, tenancy, occupiable, load_factor (m^2 per occupant)
/// or load_factor_ft2 (exact 1 ft2 = 0.09290304 m2). Decimal factors are read as typed decimals.
fn room_tags(r: &V, rid: &str) -> Res<RoomTags> {
    let flag = |k: &str| -> Res<Option<bool>> {
        match &r[k] {
            V::Null => Ok(None),
            V::Bool(b) => Ok(Some(*b)),
            _ => Err(format!("BAD_ROOM_TAG {rid} {k} (expected true/false)")),
        }
    };
    let label = |k: &str| -> Res<Option<String>> {
        match &r[k] {
            V::Null => Ok(None),
            V::String(x) if !x.is_empty() && x.len() <= 64 => Ok(Some(x.clone())),
            _ => Err(format!("BAD_ROOM_TAG {rid} {k} (expected a non-empty string of at most 64 characters)")),
        }
    };
    let lf = match (&r["load_factor"], &r["load_factor_ft2"]) {
        (V::Null, V::Null) => None,
        (x, V::Null) => Some(
            x.as_f64().and_then(decimal_rational).ok_or_else(|| format!("BAD_LOAD_FACTOR {rid} load_factor={x} (m2 per occupant, > 0)"))?,
        ),
        (V::Null, x) => {
            let (n, d) = x.as_f64().and_then(decimal_rational).ok_or_else(|| format!("BAD_LOAD_FACTOR {rid} load_factor_ft2={x} (> 0)"))?;
            let (n, d) = (n * 9_290_304, d * 100_000_000);
            let g = crate::num::gcd128(n, d);
            Some((n / g, d / g))
        }
        _ => return Err(format!("BAD_LOAD_FACTOR {rid} (give load_factor OR load_factor_ft2)")),
    };
    Ok(RoomTags {
        exit_enclosure: flag("exit_enclosure")?.unwrap_or(false),
        corridor: flag("corridor")?.unwrap_or(false),
        occupancy: label("occupancy")?,
        tenancy: label("tenancy")?,
        occupiable: flag("occupiable")?,
        load_factor: lf,
        scissor_group: label("scissor_group")?,
        exit_passageway: flag("exit_passageway")?.unwrap_or(false),
        exit_discharge_area: flag("exit_discharge_area")?.unwrap_or(false),
    })
}

/// L0.6 door tags: `exit` {kind, discharge_to_public_way} (doors to OUT only) and clear_width_mm.
fn door_tags(door: &V, did: &str, to_out: bool) -> Res<(Option<ExitTag>, Option<i64>)> {
    let exit = match &door["exit"] {
        V::Null => None,
        e => {
            if !to_out {
                return Err(format!("EXIT_TAG_ON_INTERIOR_DOOR {did} (exit kinds type doors to OUT; tag the room behind an interior exit door exit_enclosure)"));
            }
            let kind = e["kind"]
                .as_str()
                .and_then(ExitKind::parse)
                .ok_or_else(|| format!("BAD_EXIT_KIND {did} (public_way | court | yard | roof)"))?;
            let asserted = match &e["discharge_to_public_way"] {
                V::Null => None,
                V::Bool(b) => Some(*b),
                _ => return Err(format!("BAD_EXIT_KIND {did} discharge_to_public_way must be true/false")),
            };
            if kind == ExitKind::PublicWay && asserted == Some(false) {
                return Err(format!("BAD_EXIT_KIND {did} a public_way door always discharges"));
            }
            Some(ExitTag { kind, discharge: kind == ExitKind::PublicWay || asserted == Some(true) })
        }
    };
    let width = match &door["clear_width_mm"] {
        V::Null => None,
        w => Some(w.as_i64().filter(|x| (1..=100_000).contains(x)).ok_or_else(|| format!("BAD_CLEAR_WIDTH {did} clear_width_mm={w}"))?),
    };
    Ok((exit, width))
}

/// Lattice point of segment p-q nearest its midpoint (exactly ON the segment). L0.4 fix: L0.3 used
/// `(p + q) / 2` in integer division, which leaves the segment for odd diagonal doors (and truncates
/// toward zero for negative coordinates), so the exit anchor could sit off the wall.
pub fn lattice_mid(p: Pt, q: Pt) -> Pt {
    let (dx, dy) = ((q[0] - p[0]) as i128, (q[1] - p[1]) as i128);
    let g = gcd128(dx, dy).max(1);
    let k = g / 2;
    [p[0] + (dx / g * k) as i64, p[1] + (dy / g * k) as i64]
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
    let mut room_area2: Vec<i128> = Vec::new();
    let mut room_vols = Vec::new();
    let mut tags_of: Vec<RoomTags> = Vec::new();

    for r in rooms_arr {
        let rid = name_ok(&r["id"])?.to_string();
        if rid == "OUT" || room_ids.contains(&rid) {
            return Err(format!("DUPLICATE_OR_RESERVED_ROOM {rid}"));
        }
        tags_of.push(room_tags(r, &rid)?);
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
        room_area2.push(a2);
        room_vols.push(v6 as f64 / 6e12);
    }

    // L0.4 fix: exact pairwise room-overlap gate (nested rooms / rooms crossing courtyard edges)
    if let Some((i, j, a)) = pairwise_overlaps(&regions)?.into_iter().next() {
        return Err(format!("ROOM_OVERLAP {} {} area_mm2={}", room_ids[i], room_ids[j], a.to_f64()));
    }

    let n_rooms = room_ids.len();
    let mut ids_with_out = vec!["OUT".to_string()];
    ids_with_out.extend(room_ids.iter().cloned());

    // Refine outer edges by all incident vertices (T-junction noding), check same-side double use
    let mut uses: Map<(Pt, Pt), [usize; 2]> = Map::new();
    let mut refined_outers = Vec::with_capacity(n_rooms);
    let refine = |ring: &[Pt]| -> Vec<Pt> {
        let mut r = Vec::new();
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
        r
    };
    for i in 0..n_rooms {
        let r = refine(&room_outer_rings[i]);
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
    // L0.4 fix: hole rings are T-junction noded too, and every hole edge claims its side strictly
    // (L0.3 kept holes unrefined and silently skipped an already-claimed side).
    let mut refined_holes: Vec<Vec<Vec<Pt>>> = Vec::with_capacity(n_rooms);
    for i in 0..n_rooms {
        let mut rh = Vec::new();
        for h in &room_hole_rings[i] {
            let r = refine(h);
            let hn = r.len();
            for k in 0..hn {
                // CW traversal of the CCW hole keeps the room on the left
                let p = r[(hn - k) % hn];
                let q = r[(hn - k - 1) % hn];
                let slot = &mut uses.entry((p.min(q), p.max(q))).or_default()[(p > q) as usize];
                if *slot != 0 {
                    return Err(format!("DOUBLE_USE {} {}", room_ids[i], ids_with_out[*slot]));
                }
                *slot = i + 1;
            }
            rh.push(r);
        }
        refined_holes.push(rh);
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
            let tris = triangulate_polygon_with_holes(&refined_outers[i], &refined_holes[i])?;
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
    let mut wall_pair_area_rat: Map<(usize, usize), BigRat> = Map::new();
    for (wi, (&(p, q), &[a, b])) in uses.iter().enumerate() {
        wall_face_map.insert((p, q), wi);
        if a > 0 && b > 0 && a != b {
            room_adj[a].insert(b);
            room_adj[b].insert(a);
            let dx = q[0] as i128 - p[0] as i128;
            let dy = q[1] as i128 - p[1] as i128;
            let d2 = dx * dx + dy * dy;
            let r = isqrt128(d2);
            let len_rat = BigRat::from_i128(if r * r == d2 { r } else { r + 1 });
            let h_rat = BigRat::new(BigInt::from_i128((height_um(p) + height_um(q)) as i128), BigInt::from_i128(2000));
            let w_rat = &len_rat * &h_rat;
            let pair = (a.min(b), a.max(b));
            let cur = wall_pair_area_rat.entry(pair).or_insert_with(BigRat::zero);
            *cur = &*cur + &w_rat;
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
    let mut portals: Vec<(String, Pt, Pt, usize, usize, bool)> = Vec::new();
    let mut door_tag_map: Map<String, (Option<ExitTag>, Option<i64>)> = Map::new();
    let mut diagnostics: Vec<V> = Vec::new();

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
            let mut pushed: Vec<(usize, (Pt, Pt))> = Vec::new();
            let mut problem: Option<V> = None;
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
                    problem = Some(json!({
                        "code": "DOOR_SPANS_OTHER_ROOMS", "door": did, "storey": sid, "at": cursor,
                        "found_rooms": [ids_with_out[l], ids_with_out[r]], "declared_rooms": door["rooms"],
                        "message": "the door's opening runs along a wall between other rooms (often a jamb over a wall junction); move or shorten it",
                    }));
                    break;
                }
                let taken = occupied.entry(j).or_default();
                if taken.iter().any(|&(x, y)| cursor < y && end > x) {
                    problem = Some(json!({"code": "DOOR_OVERLAPS_DOOR", "door": did, "storey": sid, "at": cursor,
                        "message": "the opening overlaps another door's opening on the same wall"}));
                    break;
                }
                taken.push((cursor, end));
                pushed.push((j, (cursor, end)));
                pieces.push(json!([j, cursor, end]));
                matched_pair = Some((l.min(r), l.max(r)));
                cursor = end;
                if cursor == b {
                    break;
                }
            }
            if problem.is_none() && cursor != b {
                problem = Some(json!({"code": "DOOR_NOT_ON_A_WALL", "door": did, "storey": sid, "at": cursor,
                    "message": "part of the opening is not on any room boundary"}));
            }
            if let Some(pb) = problem {
                for (j, iv) in pushed {
                    if let Some(t) = occupied.get_mut(&j) {
                        t.retain(|x| *x != iv);
                    }
                }
                diagnostics.push(pb);
                continue;
            }
            let d_area = length_mm(p, q) * ht as f64 / 1e6;
            let mp = matched_pair.unwrap();
            let (exit_tag, clear_w) = door_tags(door, &did, mp.0 == 0)?;
            *pair_door_area.entry(mp).or_insert(0.0) += d_area;
            circ_idx_edges.push(mp);
            circ_edges.push((ids_with_out[mp.0].clone(), ids_with_out[mp.1].clone()));
            let mid = lattice_mid(p, q);
            portals.push((did.clone(), p, q, mp.0, mp.1, false));
            if mp.0 == 0 {
                room_exit_anchors.entry(mp.1).or_default().push(mid);
            } else {
                room_door_anchors.entry(mp.0).or_default().push(mid);
                room_door_anchors.entry(mp.1).or_default().push(mid);
            }
            let mut dj = json!({
                "id": did,
                "a": p,
                "b": q,
                "rooms": [ids_with_out[mp.0], ids_with_out[mp.1]],
                "fragments": pieces,
                "area": d_area,
                "height": ht,
            });
            if let Some(t) = &exit_tag {
                dj["exit"] = json!({"kind": t.kind.name(), "discharges_to_public_way": t.discharge});
            }
            if let Some(w) = clear_w {
                dj["clear_width_mm"] = json!(w);
            }
            doors_json.push(dj);
            if exit_tag.is_some() || clear_w.is_some() {
                door_tag_map.insert(did.clone(), (exit_tag, clear_w));
            }
        }
    }
    for &vp in &virtual_pairs {
        circ_idx_edges.push(vp);
        circ_edges.push((ids_with_out[vp.0].clone(), ids_with_out[vp.1].clone()));
        // Open-plan boundary: one portal per maximal collinear run of shared wall pieces
        let mut pieces: Vec<(Pt, Pt)> = uses
            .iter()
            .filter(|(_, &[a, b])| (a.min(b), a.max(b)) == vp)
            .map(|(&e, _)| e)
            .collect();
        pieces.sort();
        let mut runs: Vec<(Pt, Pt)> = Vec::new();
        for (p, q) in pieces {
            if let Some(last) = runs.last_mut() {
                if last.1 == p && cross128(last.0, last.1, q) == 0 {
                    last.1 = q;
                    continue;
                }
            }
            runs.push((p, q));
        }
        for (k, (p, q)) in runs.into_iter().enumerate() {
            portals.push((format!("V:{}|{}#{k}", ids_with_out[vp.0], ids_with_out[vp.1]), p, q, vp.0, vp.1, true));
        }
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
            let mut rj = json!({
                "id": room_ids[i],
                "storey": sid,
                "area": room_areas[i],
                "volume": room_vols[i],
                "roof_factor": slope_factor,
                "hops_storey": hops[i + 1],
                "hole_kinds": room_hole_kinds[i],
                "cw_cells": if room_hole_rings[i].is_empty() { 1 } else { cell_polys.iter().filter(|(ri, _)| *ri == i + 1).count() },
            });
            // L0.9: `name` is display only; `id` is the identity the gate keys on (e2e #2)
            if let Some(nm) = rooms_arr[i]["name"].as_str() {
                rj["name"] = json!(nm);
            }
            let t = &tags_of[i];
            if t.exit_enclosure {
                rj["exit_enclosure"] = json!(true);
            }
            if t.corridor {
                rj["corridor"] = json!(true);
            }
            if let Some(x) = &t.occupancy {
                rj["occupancy"] = json!(x);
            }
            if let Some(x) = &t.tenancy {
                rj["tenancy"] = json!(x);
            }
            if let Some(x) = t.occupiable {
                rj["occupiable"] = json!(x);
            }
            if let Some(x) = &t.scissor_group {
                rj["scissor_group"] = json!(x);
            }
            if t.exit_passageway {
                rj["exit_passageway"] = json!(true);
            }
            if t.exit_discharge_area {
                rj["exit_discharge_area"] = json!(true);
            }
            if let Some((n, d)) = t.load_factor {
                rj["load_factor_m2"] = json!(n as f64 / d as f64);
            }
            rj
        })
        .collect();

    let hom_v = homology_json(&hom, n_rooms, &circ_idx_edges, interior_comps);
    let mut egress_sources = Vec::with_capacity(n_rooms);
    for r in rooms_arr {
        egress_sources.push(match r["egress_sources"].as_array() {
            Some(arr) => Some(arr.iter().map(|p| Ok([bounded(&p[0])?, bounded(&p[1])?])).collect::<Res<Vec<_>>>()?),
            None => None,
        });
    }

    let (slab_rating, wall_ratings) = parse_storey_ratings(s, &sid, &room_ids)?;

    Ok(StoreyCompiled {
        id: sid,
        z_mm,
        height_mm: h_mm,
        slope,
        regions,
        rooms_json,
        walls_json,
        doors_json,
        diagnostics,
        homology: hom_v,
        cells_counts: [2 * nv, b1.len(), b2.len(), b3.len()],
        room_ids,
        wall_links,
        circ_edges,
        egress_json,
        cell_polys,
        edges_2d,
        verts_2d,
        room_area2,
        portals,
        egress_sources,
        room_tags: tags_of,
        door_tags: door_tag_map,
        slab_rating,
        wall_ratings,
        wall_pair_area_rat,
    })
}

fn f64_bbox(poly: &[Pt]) -> [f64; 4] {
    let mut b = [f64::MAX, f64::MAX, f64::MIN, f64::MIN];
    for p in poly {
        b[0] = b[0].min(p[0] as f64);
        b[1] = b[1].min(p[1] as f64);
        b[2] = b[2].max(p[0] as f64);
        b[3] = b[3].max(p[1] as f64);
    }
    b
}

/// L0.4 global multi-storey cellular complex: storeys k and k+1 are glued across their shared slab
/// plane by an exact trapezoidal overlay of both plans (rational vertices), so every lower ceiling and
/// upper floor is subdivided along the exact 2LSB overlay and shared slab pieces become single 2-cells
/// with one 3-cell on each side. Verified over Z (d^2 = 0), unit +-1 coefficients, F_2 == F_p.
fn global_complex(compiled: &[StoreyCompiled], slabs: &[Slab2LsbResult], circulation: V) -> Res<(V, Vec<LevelOverlay>)> {
    let ns = compiled.len();
    // ---- level overlays (level k = bottom plane of storey k; level ns = top roof plane)
    let mut overlays: Vec<LevelOverlay> = Vec::with_capacity(ns + 1);
    for lvl in 0..=ns {
        let below = if lvl > 0 { Some(&compiled[lvl - 1]) } else { None };
        let above = if lvl < ns { Some(&compiled[lvl]) } else { None };
        let mut segs: Vec<(Pt, Pt)> = Vec::new();
        for sc in below.iter().chain(above.iter()) {
            segs.extend(sc.edges_2d.iter().copied());
        }
        let boxes = |sc: &StoreyCompiled| -> Vec<[f64; 4]> { sc.cell_polys.iter().map(|(_, p)| f64_bbox(p)).collect() };
        let bb_below = below.map(boxes).unwrap_or_default();
        let bb_above = above.map(boxes).unwrap_or_default();
        let find = |sc: &StoreyCompiled, bbs: &[[f64; 4]], x: &BigRat, y: &BigRat| -> Res<Option<usize>> {
            let (xf, yf) = (x.to_f64(), y.to_f64());
            let mut hit = None;
            for (ci, (_, poly)) in sc.cell_polys.iter().enumerate() {
                let b = bbs[ci];
                if xf < b[0] - 1.0 || xf > b[2] + 1.0 || yf < b[1] - 1.0 || yf > b[3] + 1.0 {
                    continue;
                }
                match point_in_ring_rat(x, y, poly) {
                    None => return Err("OVERLAY_SAMPLE_ON_CELL_BOUNDARY".into()),
                    Some(true) => {
                        if hit.is_some() {
                            return Err("OVERLAPPING_PLAN_CELLS".into());
                        }
                        hit = Some(ci);
                    }
                    Some(false) => {}
                }
            }
            Ok(hit)
        };
        let ov = LevelOverlay::build(&segs, |x, y| {
            let lo = match below {
                Some(sc) => find(sc, &bb_below, x, y)?,
                None => None,
            };
            let up = match above {
                Some(sc) => find(sc, &bb_above, x, y)?,
                None => None,
            };
            Ok((lo, up))
        })?;
        overlays.push(ov);
    }

    // ---- exact area cross-checks: per-room tiling at every level + pairwise 2LSB at slab levels
    let two = BigRat::from_i128(2);
    for lvl in 0..=ns {
        let mut per_room: Map<(usize, usize), BigRat> = Map::new(); // (storey, room 1-based) -> area2
        let mut pair: Map<(String, String), BigRat> = Map::new();
        for f in &overlays[lvl].faces {
            let lo = f.lower.map(|ci| (lvl - 1, compiled[lvl - 1].cell_polys[ci].0));
            let up = f.upper.map(|ci| (lvl, compiled[lvl].cell_polys[ci].0));
            for key in lo.iter().chain(up.iter()) {
                let e = per_room.entry(*key).or_insert_with(BigRat::zero);
                *e = &*e + &f.area2;
            }
            let name = |k: Option<(usize, usize)>| -> String {
                k.map(|(s, r)| compiled[s].room_ids[r - 1].clone()).unwrap_or_else(|| "OUT".into())
            };
            let e = pair.entry((name(lo), name(up))).or_insert_with(BigRat::zero);
            *e = &*e + &f.area2;
        }
        for k in [lvl.wrapping_sub(1), lvl] {
            if k >= ns {
                continue;
            }
            for (ri, &a2) in compiled[k].room_area2.iter().enumerate() {
                let got = per_room.get(&(k, ri + 1)).cloned().unwrap_or_else(BigRat::zero);
                if got != BigRat::from_i128(a2) {
                    return Err(format!("OVERLAY_ROOM_AREA_MISMATCH level={lvl} room={}", compiled[k].room_ids[ri]));
                }
            }
        }
        if lvl > 0 && lvl < ns {
            let want: Map<(String, String), BigRat> = slabs[lvl - 1]
                .interfaces
                .iter()
                .map(|it| ((it.lower.clone(), it.upper.clone()), &it.area_mm2 * &two))
                .collect();
            if want != pair {
                return Err(format!("OVERLAY_2LSB_MISMATCH level={lvl}"));
            }
        }
    }

    // ---- global numbering
    let mut v_off = vec![0usize; ns + 2];
    for lvl in 0..=ns {
        v_off[lvl + 1] = v_off[lvl] + overlays[lvl].verts.len();
    }
    let nv = v_off[ns + 1];
    let mut b1: Vec<Column> = Vec::new();
    let mut level_edge: Vec<Map<(usize, usize), usize>> = Vec::with_capacity(ns + 1);
    for lvl in 0..=ns {
        let mut m = Map::new();
        for &(u, v) in overlays[lvl].edges.keys() {
            m.insert((u, v), b1.len());
            b1.push(vec![(v_off[lvl] + u, -1), (v_off[lvl] + v, 1)]);
        }
        level_edge.push(m);
    }
    let mut vert_edge: Vec<Map<Pt, usize>> = Vec::with_capacity(ns);
    for k in 0..ns {
        let mut m = Map::new();
        for &p in &compiled[k].verts_2d {
            let lo = v_off[k] + overlays[k].vid_int(p)?;
            let hi = v_off[k + 1] + overlays[k + 1].vid_int(p)?;
            m.insert(p, b1.len());
            b1.push(vec![(lo, -1), (hi, 1)]);
        }
        vert_edge.push(m);
    }
    let edge_signed = |lvl: usize, a: usize, b: usize| -> Res<(usize, i32)> {
        let key = (a.min(b), a.max(b));
        let j = *level_edge[lvl].get(&key).ok_or("GLOBAL_CHAIN_EDGE_MISSING")?;
        Ok((j, if a < b { 1 } else { -1 }))
    };

    let mut b2: Vec<Column> = Vec::new();
    // level faces (CCW = +z normal)
    let mut face_floor_of: Vec<Vec<Vec<usize>>> = Vec::with_capacity(ns); // [storey][cell] -> faces at its floor
    let mut face_ceil_of: Vec<Vec<Vec<usize>>> = Vec::with_capacity(ns);
    for k in 0..ns {
        face_floor_of.push(vec![Vec::new(); compiled[k].cell_polys.len()]);
        face_ceil_of.push(vec![Vec::new(); compiled[k].cell_polys.len()]);
    }
    let mut n_shared_slab_faces = 0usize;
    for lvl in 0..=ns {
        for f in &overlays[lvl].faces {
            let mut col = Vec::with_capacity(f.verts.len());
            for m in 0..f.verts.len() {
                col.push(edge_signed(lvl, f.verts[m], f.verts[(m + 1) % f.verts.len()])?);
            }
            let fi = b2.len();
            b2.push(col);
            if let Some(ci) = f.lower {
                face_ceil_of[lvl - 1][ci].push(fi);
            }
            if let Some(ci) = f.upper {
                face_floor_of[lvl][ci].push(fi);
            }
            if f.lower.is_some() && f.upper.is_some() {
                n_shared_slab_faces += 1;
            }
        }
    }
    // vertical wall faces, bottom/top chains subdivided by the level overlays
    let mut wall_of: Vec<Map<(Pt, Pt), usize>> = Vec::with_capacity(ns);
    for k in 0..ns {
        let mut m = Map::new();
        for &(p, q) in &compiled[k].edges_2d {
            let bot = overlays[k].chain(p, q)?;
            let top = overlays[k + 1].chain(p, q)?;
            let mut col: Column = Vec::new();
            for w in bot.windows(2) {
                col.push(edge_signed(k, w[0], w[1])?);
            }
            col.push((vert_edge[k][&q], 1));
            for w in top.windows(2) {
                let (j, sg) = edge_signed(k + 1, w[0], w[1])?;
                col.push((j, -sg));
            }
            col.push((vert_edge[k][&p], -1));
            m.insert((p, q), b2.len());
            b2.push(col);
        }
        wall_of.push(m);
    }
    // 3-cells
    let mut b3: Vec<Column> = Vec::new();
    let mut cell_room: Vec<(usize, usize)> = Vec::new();
    for k in 0..ns {
        for (ci, (ri, poly)) in compiled[k].cell_polys.iter().enumerate() {
            let mut col: Column = Vec::new();
            for m in 0..poly.len() {
                let (p, q) = (poly[m], poly[(m + 1) % poly.len()]);
                let w = *wall_of[k].get(&(p.min(q), p.max(q))).ok_or("GLOBAL_WALL_MISSING")?;
                col.push((w, if p < q { 1 } else { -1 }));
            }
            col.extend(face_floor_of[k][ci].iter().map(|&f| (f, -1)));
            col.extend(face_ceil_of[k][ci].iter().map(|&f| (f, 1)));
            b3.push(col);
            cell_room.push((k, *ri));
        }
    }

    let hom = verify_complex(nv, &b1, &b2, &b3, true)?;

    // Face-connected solid components over rooms (2-cells with two distinct 3-cell cofaces)
    let mut cofaces: Map<usize, Vec<usize>> = Map::new();
    for (c, col) in b3.iter().enumerate() {
        for &(f, _) in col {
            cofaces.entry(f).or_default().push(c);
        }
    }
    let rooms: Vec<(usize, usize)> = cell_room.iter().copied().collect::<Set<_>>().into_iter().collect();
    let ridx = |r: (usize, usize)| rooms.binary_search(&r).unwrap();
    let mut parent: Vec<usize> = (0..rooms.len()).collect();
    fn root(parent: &mut [usize], mut x: usize) -> usize {
        while parent[x] != x {
            parent[x] = parent[parent[x]];
            x = parent[x];
        }
        x
    }
    for cs in cofaces.values() {
        if cs.len() == 2 {
            let (a, b) = (root(&mut parent, ridx(cell_room[cs[0]])), root(&mut parent, ridx(cell_room[cs[1]])));
            parent[a] = b;
        } else if cs.len() > 2 {
            return Err("NON_MANIFOLD_FACE".into());
        }
    }
    let comps = (0..rooms.len()).filter(|&i| root(&mut parent, i) == i).count();

    Ok((json!({
        "closed_complex": {
            "betti": hom.betti,
            "euler": hom.euler,
            "torsion_free_f2_eq_fp": hom.torsion_free,
            "ranks_fp": hom.ranks_fp,
            "ranks_f2": hom.ranks_f2,
            "unit_coefficients": true,
            "d2_zero_exact": true,
        },
        "cells": [nv, b1.len(), b2.len(), b3.len()],
        "levels": ns + 1,
        "shared_slab_faces": n_shared_slab_faces,
        "overlay_matches_2lsb_exact": true,
        "interior_solid_components": comps,
        "building_circulation_graph": circulation,
    }), overlays))
}

/// L0.6 top-level `code`: {"standard": "IBC2021", "sprinklered": bool, "limits": {travel_m | travel_ft,
/// common_path_m | common_path_ft, min_exits_per_storey, min_exit_door_clear_width_mm}}. Limits are
/// user inputs; unknown limit keys are an error (a typo must not silently disable a check).
fn code_spec(c: &V) -> Res<Option<CodeSpec>> {
    if c.is_null() {
        return Ok(None);
    }
    if !c.is_object() {
        return Err("BAD_CODE_BLOCK code must be an object".into());
    }
    for k in c.as_object().unwrap().keys() {
        if !matches!(k.as_str(), "standard" | "sprinklered" | "limits" | "separations" | "tables") {
            return Err(format!("UNKNOWN_CODE_FIELD {k} (standard, sprinklered, limits, separations, tables)"));
        }
    }
    let standard = c["standard"].as_str().unwrap_or("IBC2021").to_string();
    if standard != "IBC2021" {
        return Err(format!("UNSUPPORTED_CODE_STANDARD {standard} (only IBC2021)"));
    }
    let sprinklered = match &c["sprinklered"] {
        V::Null => None,
        V::Bool(b) => Some(*b),
        x => return Err(format!("BAD_CODE_BLOCK sprinklered={x} (true/false)")),
    };
    let mut lim = Limits::default();
    let raw = if c["limits"].is_null() { json!({}) } else { c["limits"].clone() };
    let Some(m) = raw.as_object() else {
        return Err("BAD_CODE_BLOCK limits must be an object".into());
    };
    let pos = |k: &str, v: &V| -> Res<f64> {
        v.as_f64().filter(|x| x.is_finite() && *x > 0.0 && *x <= 1e5).ok_or_else(|| format!("BAD_LIMIT {k}={v}"))
    };
    for (k, v) in m {
        match k.as_str() {
            "travel_m" => lim.travel_m = Some(pos(k, v)?),
            "travel_ft" => lim.travel_m = Some(pos(k, v)? * 0.3048),
            "common_path_m" => lim.common_path_m = Some(pos(k, v)?),
            "common_path_ft" => lim.common_path_m = Some(pos(k, v)? * 0.3048),
            "dead_end_m" => lim.dead_end_m = Some(pos(k, v)?),
            "dead_end_ft" => lim.dead_end_m = Some(pos(k, v)? * 0.3048),
            "min_exits_per_storey" => {
                let n = |x: &V| -> Res<usize> { Ok(x.as_u64().filter(|x| (1..=16).contains(x)).ok_or_else(|| format!("BAD_LIMIT {k}={v}"))? as usize) };
                match v {
                    V::Object(m) => {
                        for (sk, sv) in m {
                            if sk == "default" {
                                lim.min_exits_per_storey = Some(n(sv)?);
                            } else {
                                lim.min_exits_by_storey.insert(sk.clone(), n(sv)?);
                            }
                        }
                    }
                    _ => lim.min_exits_per_storey = Some(n(v)?),
                }
            }
            "min_exit_door_clear_width_mm" => {
                lim.min_exit_door_clear_width_mm = Some(v.as_i64().filter(|x| (1..=100_000).contains(x)).ok_or_else(|| format!("BAD_LIMIT {k}={v}"))?)
            }
            _ => {
                return Err(format!(
                    "UNKNOWN_LIMIT {k} (travel_m, travel_ft, common_path_m, common_path_ft, dead_end_m, dead_end_ft, min_exits_per_storey, min_exit_door_clear_width_mm)"
                ))
            }
        }
    }
    // L0.9: per-room limits from data/ibc2021.json unless `"tables": false`
    let tables = !matches!(c["tables"], V::Bool(false));
    Ok(Some(CodeSpec { standard, sprinklered, limits: lim, raw_limits: raw, tables }))
}

/// L0.5 `egress` options: clearance_mm (0..=5000), portal_spacing_mm (0 = L0.4 midpoint-only),
/// sample_mm (dense worst-case pitch), sampler: "holes" (default) | "all" | "corners".
fn egress_options(e: &V, clearance_mm: i64) -> Res<EgressOptions> {
    let mut o = EgressOptions::new(clearance_mm);
    if !e["portal_spacing_mm"].is_null() {
        o.portal_spacing_mm = e["portal_spacing_mm"]
            .as_i64()
            .filter(|c| (0..=100_000).contains(c))
            .ok_or("BAD_PORTAL_SPACING_MM")?;
    }
    if !e["sample_mm"].is_null() {
        o.sample_mm = e["sample_mm"].as_i64().filter(|c| (50..=100_000).contains(c)).ok_or("BAD_SAMPLE_MM")?;
    }
    o.sampler = match e["sampler"].as_str() {
        None | Some("holes") => Sampler::Holes,
        Some("all") => Sampler::All,
        Some("corners") => Sampler::Corners,
        Some(x) => return Err(format!("BAD_SAMPLER {x}")),
    };
    Ok(o)
}

/// 3-D egress polylines `[x, y, z]` (mm, z = storey floor) for every room's worst path.
fn egress_polylines(eg: &V, compiled: &[StoreyCompiled]) -> V {
    let z_of: Map<&str, i64> = compiled.iter().map(|sc| (sc.id.as_str(), sc.z_mm)).collect();
    let rooms: Vec<V> = eg["rooms"]
        .as_array()
        .map(|rs| {
            rs.iter()
                .map(|r| {
                    let pts: Vec<V> = r["path"]
                        .as_array()
                        .map(|p| {
                            p.iter()
                                .map(|w| {
                                    let z = w[0].as_str().and_then(|s| z_of.get(s)).copied().unwrap_or(0);
                                    json!([w[1], w[2], z])
                                })
                                .collect()
                        })
                        .unwrap_or_default();
                    json!({"room": r["room"], "storey": r["storey"], "travel_m": r["travel_m"], "polyline": pts})
                })
                .collect()
        })
        .unwrap_or_default();
    json!({
        "clearance_mm": eg["clearance_mm"],
        "max_building_travel_m": eg["max_building_travel_m"],
        "eps_bound_m": eg["eps_bound_m"],
        "unreachable_rooms": eg["unreachable_rooms"],
        "pinched_portals": eg["pinched_portals"],
        "rooms": rooms,
    })
}

/// L0.5 directly renderable scene buffer for `building/1` (`"scene": true`). All lengths in mm.
/// Floors are exact integer triangulations (rooms with holes use the CW-valid keyhole triangles,
/// so courtyards stay open); slab pieces are the exact trapezoidal 2LSB overlay grouped per
/// (lower, upper) room pair, with boundary loops (outer CCW, holes CW) and exact BigRat area.
fn building_scene(
    compiled: &[StoreyCompiled],
    overlays: &[LevelOverlay],
    stairs: &[StairInput],
    egress: &[(i64, V)],
) -> Res<V> {
    let ns = compiled.len();
    let mut bb = [f64::MAX, f64::MAX, f64::MAX, f64::MIN, f64::MIN, f64::MIN];
    let mut storeys = Vec::with_capacity(ns);
    for sc in compiled {
        let z = sc.z_mm as f64;
        let top = |p: Pt| z + sc.height_mm as f64 + (sc.slope[0] * p[0] + sc.slope[1] * p[1]) as f64 / 1000.0;
        let virt: Set<(String, String)> = sc
            .wall_links
            .iter()
            .filter(|w| w.4)
            .flat_map(|w| [(w.0.clone(), w.1.clone()), (w.1.clone(), w.0.clone())])
            .collect();
        let mut rooms = Vec::with_capacity(sc.room_ids.len());
        for (ri, rid) in sc.room_ids.iter().enumerate() {
            let mut floor: Vec<f64> = Vec::new();
            let mut ceil: Vec<f64> = Vec::new();
            for (_, poly) in sc.cell_polys.iter().filter(|(r, _)| *r == ri + 1) {
                for t in tris_of_poly(poly)? {
                    for p in t {
                        floor.extend([p[0] as f64, p[1] as f64]);
                        ceil.extend([p[0] as f64, p[1] as f64, top(p)]);
                        bb[0] = bb[0].min(p[0] as f64);
                        bb[1] = bb[1].min(p[1] as f64);
                        bb[3] = bb[3].max(p[0] as f64);
                        bb[4] = bb[4].max(p[1] as f64);
                        bb[5] = bb[5].max(top(p));
                    }
                }
            }
            let reg = &sc.regions[ri];
            let ring = |r: &[Pt]| -> V { json!(r.iter().map(|p| [p[0], p[1]]).collect::<Vec<_>>()) };
            rooms.push(json!({
                "id": rid,
                "floor_tris": floor,
                "ceiling_tris": ceil,
                "outline": {"outer": ring(&reg.outer), "holes": reg.holes.iter().map(|h| ring(h)).collect::<Vec<_>>()},
                "area_m2": sc.room_area2[ri] as f64 / 2e6,
            }));
        }
        bb[2] = bb[2].min(z);
        let walls: Vec<V> = sc
            .walls_json
            .iter()
            .map(|w| {
                let a = [w["a"][0].as_i64().unwrap_or(0), w["a"][1].as_i64().unwrap_or(0)];
                let b = [w["b"][0].as_i64().unwrap_or(0), w["b"][1].as_i64().unwrap_or(0)];
                let (l, r) = (w["rooms"][0].as_str().unwrap_or(""), w["rooms"][1].as_str().unwrap_or(""));
                let kind = if l == "OUT" || r == "OUT" {
                    "exterior"
                } else if virt.contains(&(l.to_string(), r.to_string())) {
                    "virtual"
                } else {
                    "interior"
                };
                json!({"a": a, "b": b, "z0": z, "z1": [top(a), top(b)], "rooms": w["rooms"], "kind": kind})
            })
            .collect();
        let doors: Vec<V> = sc
            .doors_json
            .iter()
            .map(|d| {
                json!({"id": d["id"], "a": d["a"], "b": d["b"], "z0": z,
                       "z1": z + d["height"].as_f64().unwrap_or(0.0), "rooms": d["rooms"]})
            })
            .collect();
        storeys.push(json!({
            "id": sc.id, "z_mm": sc.z_mm, "height_mm": sc.height_mm, "slope": sc.slope,
            "rooms": rooms, "walls": walls, "doors": doors,
        }));
    }

    // 2LSB slab pieces at each inter-storey plane, from the glued overlay itself
    let mut slabs = Vec::new();
    for lvl in 1..ns {
        let ov = &overlays[lvl];
        let mut groups: Map<(usize, usize), Vec<usize>> = Map::new();
        for (fi, f) in ov.faces.iter().enumerate() {
            let lo = f.lower.map(|ci| compiled[lvl - 1].cell_polys[ci].0).unwrap_or(0);
            let up = f.upper.map(|ci| compiled[lvl].cell_polys[ci].0).unwrap_or(0);
            groups.entry((lo, up)).or_default().push(fi);
        }
        let name = |k: usize, r: usize| -> String {
            if r == 0 { "OUT".into() } else { compiled[k].room_ids[r - 1].clone() }
        };
        let mut pieces = Vec::new();
        for ((lo, up), fis) in groups {
            let faces: Vec<Vec<usize>> = fis.iter().map(|&fi| ov.faces[fi].verts.clone()).collect();
            let mut area2 = BigRat::zero();
            let mut tris: Vec<f64> = Vec::new();
            for &fi in &fis {
                let f = &ov.faces[fi];
                area2 = &area2 + &f.area2;
                for k in 1..f.verts.len().saturating_sub(1) {
                    for v in [f.verts[0], f.verts[k], f.verts[k + 1]] {
                        tris.extend(f2(&ov.verts[v]));
                    }
                }
            }
            let loops = boundary_loops(&ov.verts, &faces)?;
            let loops_xy: Vec<Vec<[f64; 2]>> =
                loops.iter().map(|l| l.iter().map(|&v| f2(&ov.verts[v])).collect()).collect();
            let area = &area2 / &BigRat::from_i128(2);
            pieces.push(json!({
                "lower": name(lvl - 1, lo),
                "upper": name(lvl, up),
                "area_mm2_rat": area.as_dec_pair(),
                "area_m2": area.to_f64() / 1e6,
                "loops": loops_xy,
                "tris": tris,
                "faces": fis.len(),
            }));
        }
        slabs.push(json!({"between": [compiled[lvl - 1].id, compiled[lvl].id], "z_mm": compiled[lvl].z_mm, "pieces": pieces}));
    }

    let room_z = |ri: usize| -> i64 {
        let mut k = ri;
        for sc in compiled {
            if k < sc.room_ids.len() {
                return sc.z_mm;
            }
            k -= sc.room_ids.len();
        }
        0
    };
    let stairs_v: Vec<V> = stairs
        .iter()
        .map(|st| {
            json!({"id": st.id, "a": [st.entry_a[0], st.entry_a[1], room_z(st.room_a)],
                   "b": [st.entry_b[0], st.entry_b[1], room_z(st.room_b)],
                   "length_m": st.length_m, "nosing_source": st.nosing_source})
        })
        .collect();
    let mut eg = serde_json::Map::new();
    for (c, e) in egress {
        eg.insert(c.to_string(), egress_polylines(e, compiled));
    }
    Ok(json!({
        "schema": "strata.scene/1",
        "kind": "building",
        "units": "mm",
        "bbox": bb,
        "storeys": storeys,
        "slabs": slabs,
        "stairs": stairs_v,
        "egress": eg,
    }))
}

/// Default stair travel along the nosing line when `nosing_length_m` is omitted: a single straight
/// flight at the IBC limits (riser <= 178 mm / 7 in, tread >= 279 mm / 11 in), no landings, i.e. a
/// LOWER bound on real stair travel. Never the 3-D chord between the two entry points.
fn default_nosing_m(rise_mm: i64) -> f64 {
    let risers = (rise_mm + 177) / 178;
    let run = (risers - 1).max(0) * 279;
    ((run * run + rise_mm * rise_mm) as f64).sqrt() / 1000.0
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
    let mut global_seen: Set<String> = Set::from(["OUT".to_string()]);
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
            if !global_seen.insert(rid.clone()) {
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
    let mut slab_results: Vec<Slab2LsbResult> = Vec::new();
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
        slab_results.push(res);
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
    // L0.6: map lookups instead of O(N) position() scans (same indices, same errors)
    let id_index: Map<&str, usize> = global_room_ids.iter().enumerate().map(|(i, x)| (x.as_str(), i)).collect();
    let id_to_idx = |id: &str| -> Res<usize> { id_index.get(id).copied().ok_or_else(|| format!("UNKNOWN_BUILDING_ROOM {id}")) };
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
    // room (global index - 1) -> storey index
    let room_storey: Vec<usize> = compiled
        .iter()
        .enumerate()
        .flat_map(|(si, sc)| std::iter::repeat(si).take(sc.room_ids.len()))
        .collect();
    let mut stair_inputs: Vec<StairInput> = Vec::new();
    let mut stairs_without_entries: Vec<String> = Vec::new();
    let mut ibc_stairs: Vec<IbcStair> = Vec::new();
    if let Some(stairs) = doc["stairs"].as_array() {
        for (k, st) in stairs.iter().enumerate() {
            let a = id_to_idx(name_ok(&st["rooms"][0])?)?;
            let b = id_to_idx(name_ok(&st["rooms"][1])?)?;
            if a == 0 || b == 0 || a == b {
                return Err("INVALID_STAIR".into());
            }
            let sid = if st["id"].is_null() { format!("S{k}") } else { name_ok(&st["id"])?.to_string() };
            let stair_w = match &st["clear_width_mm"] {
                V::Null => None,
                w => Some(w.as_i64().filter(|x| (1..=100_000).contains(x)).ok_or_else(|| format!("BAD_CLEAR_WIDTH stair {sid} clear_width_mm={w}"))?),
            };
            ibc_stairs.push(IbcStair { room_a: a - 1, room_b: b - 1, clear_width_mm: stair_w });
            let (za, zb) = (compiled[room_storey[a - 1]].z_mm, compiled[room_storey[b - 1]].z_mm);
            if za == zb {
                return Err(format!("STAIR_SAME_STOREY {sid}"));
            }
            g_adj[a].push(b);
            g_adj[b].push(a);
            g_edges.push((a, b));
            match st["entries"].as_array() {
                Some(e) if e.len() == 2 => {
                    let ea = [bounded(&e[0][0])?, bounded(&e[0][1])?];
                    let eb = [bounded(&e[1][0])?, bounded(&e[1][1])?];
                    let (length_m, src) = if st["nosing_length_m"].is_null() {
                        (default_nosing_m((zb - za).abs()), "default_straight_flight_178mm_riser_279mm_tread_no_landings")
                    } else {
                        let l = num_f64(&st["nosing_length_m"])?;
                        if l <= 0.0 {
                            return Err(format!("BAD_NOSING_LENGTH {sid}"));
                        }
                        (l, "explicit")
                    };
                    stair_inputs.push(StairInput {
                        id: sid,
                        room_a: a - 1,
                        room_b: b - 1,
                        entry_a: ea,
                        entry_b: eb,
                        length_m,
                        nosing_source: src.into(),
                    });
                }
                None => stairs_without_entries.push(sid),
                _ => return Err(format!("STAIR_ENTRIES_ARITY {sid}")),
            }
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

    let (circ_all_b0, circ_all_b1) = graph_homology(n_global, &g_edges);
    let inner_g_edges: Vec<(usize, usize)> = g_edges
        .iter()
        .filter(|&&(a, b)| a > 0 && b > 0)
        .map(|&(a, b)| (a - 1, b - 1))
        .collect();
    let (circ_in_b0, circ_in_b1) = graph_homology(n_global - 1, &inner_g_edges);
    let circulation = json!({
        "with_out": {"beta0": circ_all_b0, "beta1": circ_all_b1},
        "rooms_only": {"beta0": circ_in_b0, "beta1": circ_in_b1},
    });
    let (global_homology, overlays) = global_complex(&compiled, &slab_results, circulation.clone())?;

    // L0.4 building-wide physical egress (doors + open-plan portals + stairs, optional clearance)
    let clearance_mm = if doc["egress"]["clearance_mm"].is_null() {
        0
    } else {
        doc["egress"]["clearance_mm"]
            .as_i64()
            .filter(|c| (0..=5000).contains(c))
            .ok_or("BAD_CLEARANCE_MM")?
    };
    let mut eg_rooms: Vec<EgressRoomInput> = Vec::new();
    let mut eg_portals: Vec<PortalInput> = Vec::new();
    let mut base = 0usize;
    let mut ibc_doors: Vec<IbcDoor> = Vec::new();
    let mut ibc_meta: Vec<IbcRoom> = Vec::new();
    let mut any_tag = false;
    for (si, sc) in compiled.iter().enumerate() {
        for (ri, t) in sc.room_tags.iter().enumerate() {
            any_tag |= t.any();
            ibc_meta.push(IbcRoom { storey: si, tags: t.clone(), area2: sc.room_area2[ri] });
        }
        any_tag |= !sc.door_tags.is_empty();
        for (id, a, b, ra, rb, virt) in &sc.portals {
            let (x, y) = if *ra == 0 { (*rb, *ra) } else { (*ra, *rb) };
            let (exit, w) = sc.door_tags.get(id).cloned().unwrap_or((None, None));
            ibc_doors.push(IbcDoor {
                id: id.clone(),
                a: *a,
                b: *b,
                room_a: base + x - 1,
                room_b: if y == 0 { None } else { Some(base + y - 1) },
                virtual_portal: *virt,
                exit,
                clear_width_mm: w,
            });
        }
        base += sc.room_ids.len();
    }
    let mut base = 0usize;
    for sc in &compiled {
        for (ri, reg) in sc.regions.iter().enumerate() {
            eg_rooms.push(EgressRoomInput {
                id: sc.room_ids[ri].clone(),
                storey: sc.id.clone(),
                region: reg.clone(),
                sources: sc.egress_sources[ri].clone(),
            });
        }
        for (id, a, b, ra, rb, virt) in &sc.portals {
            let (ra, rb) = if *ra == 0 { (*rb, *ra) } else { (*ra, *rb) };
            // L0.6: an exterior door explicitly typed court / yard / roof (no asserted route to a
            // public way) is not a building exit; untyped exterior doors keep the L0.5 meaning
            if rb == 0 && matches!(sc.door_tags.get(id), Some((Some(t), _)) if !t.discharge) {
                continue;
            }
            eg_portals.push(PortalInput {
                id: id.clone(),
                a: *a,
                b: *b,
                room_a: base + ra - 1,
                room_b: if rb == 0 { None } else { Some(base + rb - 1) },
                virtual_portal: *virt,
            });
        }
        base += sc.room_ids.len();
    }
    let opts = egress_options(&doc["egress"], clearance_mm)?;
    let emit_certs = doc["certificates"] == json!(true);
    let eg_run = building_egress_full(&eg_rooms, &eg_portals, &stair_inputs, &opts)?;
    let be_cert = if emit_certs {
        Some(build_travel_certificate(&eg_run, &eg_rooms, &stair_inputs, &eg_portals, clearance_mm)?)
    } else {
        None
    };
    let mut egress_out = eg_run.json;
    egress_out["stairs_without_entries"] = json!(stairs_without_entries);
    let sep_rules = parse_code_separations(&doc["code"]["separations"])?;
    let sep_active = !sep_rules.is_empty() || compiled.iter().any(|sc| sc.slab_rating.is_some() || !sc.wall_ratings.is_empty());
    let code = code_spec(&doc["code"])?;
    let (mut ibc_out, ibc_certs) = if code.is_some() || any_tag {
        let inp = IbcInput {
            storey_ids: compiled.iter().map(|sc| sc.id.clone()).collect(),
            storey_z: compiled.iter().map(|sc| sc.z_mm).collect(),
            rooms: &eg_rooms,
            meta: ibc_meta,
            doors: ibc_doors,
            stairs: ibc_stairs,
            opts,
            code: code.unwrap_or(CodeSpec { standard: "IBC2021".into(), sprinklered: None, limits: Limits::default(), raw_limits: json!({}), tables: false }),
        };
        let (ib, certs) = crate::ibc::analyze_with_certs(&inp, emit_certs)?;
        (Some(ib), certs)
    } else {
        (None, Vec::new())
    };
    let separations_out = if sep_active {
        let mut sep_ifaces: Vec<SeparationInterface> = Vec::new();
        let mut storey_offset = 0usize;
        for sc in &compiled {
            for (&(la, lb), area_mm2) in &sc.wall_pair_area_rat {
                let ra_id = &sc.room_ids[la - 1];
                let rb_id = &sc.room_ids[lb - 1];
                let pair_key = if ra_id <= rb_id { (ra_id.clone(), rb_id.clone()) } else { (rb_id.clone(), ra_id.clone()) };
                let rating = sc.wall_ratings.get(&pair_key).cloned().unwrap_or_default();
                sep_ifaces.push(SeparationInterface {
                    kind: "wall",
                    location: json!(sc.id),
                    room_a: storey_offset + la - 1,
                    room_b: storey_offset + lb - 1,
                    area_mm2: area_mm2.clone(),
                    rating,
                });
            }
            storey_offset += sc.room_ids.len();
        }
        for (si, res) in slab_results.iter().enumerate() {
            let slab_spec = compiled[si].slab_rating.clone().unwrap_or_default();
            for it in &res.interfaces {
                if it.lower == "OUT" || it.upper == "OUT" || it.area_mm2.is_zero() {
                    continue;
                }
                let ra = id_to_idx(&it.lower)? - 1;
                let rb = id_to_idx(&it.upper)? - 1;
                sep_ifaces.push(SeparationInterface {
                    kind: "slab_2lsb",
                    location: json!([compiled[si].id, compiled[si + 1].id]),
                    room_a: ra,
                    room_b: rb,
                    area_mm2: it.area_mm2.clone(),
                    rating: slab_spec.clone(),
                });
            }
        }
        let room_occs: Vec<Option<String>> = compiled
            .iter()
            .flat_map(|sc| sc.room_tags.iter().map(|t| t.occupancy.clone()))
            .collect();
        let room_names: Vec<String> = global_room_ids[1..].to_vec();
        let sep = analyze_separations(&room_names, &room_occs, &sep_ifaces, &sep_rules);
        if let Some(ref mut ib) = ibc_out {
            let sp = if sep["pass"] == json!(true) { "pass" } else { "fail" };
            for s in ib["storeys"].as_array_mut().into_iter().flatten() {
                s["predicates"]["separations"] = json!(sp);
            }
            if sp == "fail" {
                ib["pass"] = json!(false);
                if let Some(fc) = ib["failing_codes"].as_array_mut() {
                    if !fc.contains(&json!("SEPARATION_VIOLATION")) {
                        fc.push(json!("SEPARATION_VIOLATION"));
                    }
                }
            }
        }
        Some(sep)
    } else {
        None
    };
    let certificates_out = if let Some(be) = be_cert {
        let mut cj = json!({
            "schema": "strata.certificates/1",
            "building_egress": be,
        });
        if ibc_out.is_some() {
            cj["ibc_exit_access"] = json!(ibc_certs);
        }
        Some(cj)
    } else {
        None
    };
    let scene = if doc["scene"] == json!(true) {
        // both NFPA-style clearances for the viewer: 0 mm and 305 mm (12 in)
        let mut runs: Vec<(i64, V)> = Vec::new();
        for c in [0i64, 305] {
            let e = if c == clearance_mm {
                egress_out.clone()
            } else {
                building_egress(&eg_rooms, &eg_portals, &stair_inputs, &EgressOptions { clearance_mm: c, ..opts })?
            };
            runs.push((c, e));
        }
        Some(building_scene(&compiled, &overlays, &stair_inputs, &runs)?)
    } else {
        None
    };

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

    let ifcx_out = if doc["ifcx"] == json!(true) {
        let ifcx_storeys: Vec<IfcxStoreyInput> = compiled
            .iter()
            .map(|sc| IfcxStoreyInput {
                id: &sc.id,
                z_mm: sc.z_mm,
                height_mm: sc.height_mm,
                slope: sc.slope,
                betti: &sc.homology["closed_complex"]["betti"],
                rooms: &sc.rooms_json,
                walls: &sc.walls_json,
                doors: &sc.doors_json,
                cell_polys: &sc.cell_polys,
            })
            .collect();
        let ifcx_slabs: Vec<V> = slab_results
            .iter()
            .enumerate()
            .map(|(si, res)| {
                let ifaces: Vec<V> = res
                    .interfaces
                    .iter()
                    .map(|it| {
                        json!({
                            "lower": it.lower,
                            "upper": it.upper,
                            "area_mm2_rat": it.area_mm2.as_dec_pair(),
                            "area_m2": it.area_m2,
                        })
                    })
                    .collect();
                json!({
                    "between": [compiled[si].id, compiled[si + 1].id],
                    "interfaces": ifaces,
                })
            })
            .collect();
        let stairs_empty = Vec::new();
        let ifcx_stairs = egress_out["stairs"].as_array().unwrap_or(&stairs_empty);
        let b_id = doc["id"].as_str().unwrap_or("building");
        Some(build_ifcx(&IfcxInput {
            building_id: b_id,
            storeys: ifcx_storeys,
            slabs: &ifcx_slabs,
            stairs: ifcx_stairs,
            ibc: ibc_out.as_ref(),
            separations: separations_out.as_ref(),
            certificates: certificates_out.as_ref(),
        })?)
    } else {
        None
    };

    let mut out = json!({
        "schema": "building/1",
        "storeys": storeys_out,
        "slabs_2lsb": slabs_json,
        "building_hops": global_rooms_hops,
        "building_circulation_homology": circulation,
        "global_homology": global_homology,
        "building_egress": egress_out,
        "chain": true,
    });
    if let Some(th) = thermal_json {
        out["thermal"] = th;
    }
    if let Some(ib) = ibc_out {
        out["ibc"] = ib;
    }
    if let Some(sep) = separations_out {
        out["separations"] = sep;
    }
    if let Some(certs) = certificates_out {
        out["certificates"] = certs;
    }
    if let Some(sc) = scene {
        out["scene"] = sc;
    }
    if let Some(ix) = ifcx_out {
        out["ifcx"] = ix;
    }
    let diags: Vec<V> = compiled.iter().flat_map(|sc| sc.diagnostics.iter().cloned()).collect();
    if !diags.is_empty() {
        if let Some(ib) = out.get_mut("ibc") {
            ib["pass"] = json!(false);
            ib["incomplete_input"] = json!(true);
        }
        out["diagnostics"] = json!(diags);
    }
    Ok(out)
}
