use super::*;
type Pt = [i64; 2];
type Edge = (Pt, Pt);
fn cross(a: Pt, b: Pt, c: Pt) -> i64 {
    (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0])
}
fn on(a: Pt, b: Pt, p: Pt) -> bool {
    cross(a, b, p) == 0 && a.min(b) <= p && p <= a.max(b)
}
fn edges(p: &[Pt]) -> impl Iterator<Item = Edge> + '_ {
    p.iter().copied().zip(p.iter().copied().cycle().skip(1))
}
fn inside(p: Pt, ring: &[Pt]) -> bool {
    let mut odd = false;
    for (a, b) in edges(ring) {
        let a = a.map(|x| x * 2);
        let b = b.map(|x| x * 2);
        if on(a, b, p) {
            return false;
        }
        if (a[1] > p[1]) != (b[1] > p[1]) && (cross(a, b, p) > 0) == (b[1] > a[1]) {
            odd = !odd
        }
    }
    odd
}
fn length(a: Pt, b: Pt) -> f64 {
    ((a[0] - b[0]) as f64).hypot((a[1] - b[1]) as f64)
}
fn bounded(v: &V) -> Res<i64> {
    v.as_i64()
        .filter(|n| (-1000000..=1000000).contains(n))
        .ok_or_else(|| "BAD_INTEGER".into())
}
pub fn compile(d: &V, full: bool) -> Res<V> {
    let mut points = Map::new();
    for (k, v) in d["vertices"].as_object().ok_or("VERTICES")? {
        name(&json!(k))?;
        points.insert(k.as_str(), [bounded(&v[0])?, bounded(&v[1])?]);
    }
    let pt = |v: &V| {
        points
            .get(name(v)?)
            .copied()
            .ok_or_else(|| format!("UNKNOWN_VERTEX {v}"))
    };
    let h = bounded(&d["height"])?;
    let slope = [bounded(&d["slope"][0])?, bounded(&d["slope"][1])?];
    let height = |p: Pt| h * 1000 + slope[0] * p[0] + slope[1] * p[1]; // micrometres
    let mut ids = vec!["OUT"];
    let mut rings = vec![vec![]];
    let mut area = vec![0.];
    let mut vol = vec![0.];
    let mut all = Set::new();
    let mut raw = vec![];
    for room in array(&d["rooms"])? {
        let id = name(&room["id"])?;
        if ids.contains(&id) {
            return Err(format!("DUPLICATE_ID {id}"));
        }
        let mut ring = array(&room["loop"])?
            .iter()
            .map(pt)
            .collect::<Res<Vec<_>>>()?;
        if ring.len() < 3 || ring.iter().collect::<Set<_>>().len() != ring.len() {
            return Err(format!("INVALID_LOOP {id}"));
        }
        if raw.len() + ring.len() > 4000 || ids.len() > 256 {
            return Err("SIZE_LIMIT".into());
        }
        let mut a = 0i128;
        let mut v = 0i128;
        for (p, q) in edges(&ring) {
            if height(p) <= 0 {
                return Err(format!("ROOF_COLLISION {id} {p:?}"));
            }
            let c = cross([0, 0], p, q) as i128;
            a += c;
            v += c * (height(p) + height(q) + height([0, 0])) as i128;
        }
        if a == 0 {
            return Err(format!("ZERO_AREA {id}"));
        }
        if a < 0 {
            ring.reverse()
        }
        area.push(a.abs() as f64 / 2e6);
        vol.push(v.abs() as f64 / 6e12);
        for (p, q) in edges(&ring) {
            for &(u, w, owner) in &raw {
                if cross(p, q, u).signum() * cross(p, q, w).signum() < 0
                    && cross(u, w, p).signum() * cross(u, w, q).signum() < 0
                {
                    return Err(format!("CROSSING {id} {owner} {p:?} {q:?}"));
                }
            }
            raw.push((p, q, id));
            all.insert(p);
        }
        ids.push(id);
        rings.push(ring);
    }
    if ids.len() < 2 {
        return Err("EMPTY".into());
    }
    let n = ids.len();
    // Refine edges by every incident vertex, retaining winding and opposite uses.
    let mut uses: Map<Edge, [usize; 2]> = Map::new();
    for i in 1..n {
        let mut r = vec![];
        for (p, q) in edges(&rings[i]) {
            let mut cuts: Vec<_> = all
                .range(p.min(q)..=p.max(q))
                .copied()
                .filter(|x| on(p, q, *x))
                .collect();
            if p > q {
                cuts.reverse()
            }
            cuts.pop();
            r.extend(cuts);
        }
        if r.iter().collect::<Set<_>>().len() != r.len() {
            return Err(format!("SELF_CONTACT {}", ids[i]));
        }
        for (p, q) in edges(&r) {
            let slot = &mut uses.entry((p.min(q), p.max(q))).or_default()[(p > q) as usize];
            if *slot != 0 {
                return Err(format!("DOUBLE_USE {} {} {p:?}", ids[i], ids[*slot]));
            }
            *slot = i;
        }
        rings[i] = r;
    }
    for (&(p, q), u) in &uses {
        let mid = [p[0] + q[0], p[1] + q[1]];
        for j in 1..n {
            if !u.contains(&j) && inside(mid, &rings[j]) {
                return Err(format!("OVERLAP {} {p:?}", ids[j]));
            }
        }
    }
    let vertices: Vec<_> = all.into_iter().collect();
    let nv = vertices.len();
    let ne = uses.len();
    let index = |p: Pt| vertices.binary_search(&p).unwrap();
    let mut b1 = vec![];
    let mut b2 = vec![];
    let mut b3 = vec![vec![]; n - 1];
    for offset in [0, nv] {
        for &(p, q) in uses.keys() {
            b1.push(vec![(index(p) + offset, -1), (index(q) + offset, 1)])
        }
    }
    for i in 0..nv {
        b1.push(vec![(i, -1), (i + nv, 1)])
    }
    let mut face = Map::new();
    let mut walls = vec![];
    for (j, (&(p, q), &[a, b])) in uses.iter().enumerate() {
        face.insert((p, q), j);
        b2.push(vec![
            (j, 1),
            (2 * ne + index(q), 1),
            (ne + j, -1),
            (2 * ne + index(p), -1),
        ]);
        let size = length(p, q) * (height(p) + height(q)) as f64 / 2e9;
        walls.push(json!({"a":p,"b":q,"rooms":[ids[a],ids[b]],"area":size}));
    }
    for i in 1..n {
        let mut bottom = vec![];
        let mut top = vec![];
        for (p, q) in edges(&rings[i]) {
            let j = face[&(p.min(q), p.max(q))];
            let s = if p < q { 1 } else { -1 };
            bottom.push((j, s));
            top.push((ne + j, s));
            b3[i - 1].push((j, s));
        }
        b3[i - 1].extend([(b2.len(), -1), (b2.len() + 1, 1)]);
        b2.extend([bottom, top]);
    }
    let hom = crate::homology::verify_complex(2 * nv, &b1, &b2, &b3, true)?;
    // Count independent face-connected interior solid components
    let mut solid_adj = vec![Set::new(); n];
    for &[a, b] in uses.values() {
        if a > 0 && b > 0 && a != b {
            solid_adj[a].insert(b);
            solid_adj[b].insert(a);
        }
    }
    let mut solid_seen = vec![false; n];
    let mut interior_comps = 0usize;
    for i in 1..n {
        if solid_seen[i] {
            continue;
        }
        interior_comps += 1;
        solid_seen[i] = true;
        let mut sq = VecDeque::from([i]);
        while let Some(u) = sq.pop_front() {
            for &w in &solid_adj[u] {
                if !solid_seen[w] {
                    solid_seen[w] = true;
                    sq.push_back(w);
                }
            }
        }
    }
    let mut portals = vec![];
    let mut occupied: Map<usize, Vec<(Pt, Pt)>> = Map::new();
    let mut labels = Set::new();
    let mut adj = vec![vec![]; n];
    let mut circ_edges: Vec<(usize, usize)> = vec![];
    let mut door_area_pair: Map<(usize, usize), f64> = Map::new();
    for door in array(&d["doors"])? {
        let id = name(&door["id"])?;
        if !labels.insert(id) || ids.contains(&id) {
            return Err(format!("DUPLICATE_ID {id}"));
        }
        let p = pt(&door["a"])?;
        let q = pt(&door["b"])?;
        let ht = bounded(&door["height"])?;
        if p == q || ht <= 0 || 1000 * ht > height(p).min(height(q)) {
            return Err(format!("BAD_APERTURE {id}"));
        }
        let (a, b) = (p.min(q), p.max(q));
        let mut cursor = a;
        let mut pieces = vec![];
        let mut pair_lr = (0usize, 0usize);
        for (&(u, v), &[l, r]) in &uses {
            if !on(u, v, cursor) || v <= cursor || cross(a, b, u) != 0 || cross(a, b, v) != 0 {
                continue;
            }
            let end = v.min(b);
            let j = face[&(u, v)];
            if door["rooms"] != json!([ids[l], ids[r]]) && door["rooms"] != json!([ids[r], ids[l]])
            {
                return Err(format!(
                    "HOST_CHANGED {id} at {cursor:?} {} {}",
                    ids[l], ids[r]
                ));
            }
            let taken = occupied.entry(j).or_default();
            if taken.iter().any(|&(x, y)| cursor < y && end > x) {
                return Err(format!("PORT_OVERLAP {id}"));
            }
            taken.push((cursor, end));
            pieces.push(json!([j, cursor, end]));
            adj[l].push(r);
            adj[r].push(l);
            pair_lr = (l.min(r), l.max(r));
            cursor = end;
            if cursor == b {
                break;
            }
        }
        if cursor != b {
            return Err(format!("DETACHED {id} at {cursor:?}"));
        }
        let d_area = length(p, q) * ht as f64 / 1e6;
        *door_area_pair.entry(pair_lr).or_insert(0.0) += d_area;
        circ_edges.push(pair_lr);
        portals.push(json!({"id":id,"fragments":pieces,"area":d_area}))
    }
    let mut virtuals: Set<(usize, usize)> = Set::new();
    if let Some(varr) = d["virtual"].as_array() {
        for vp in varr {
            let a = ids.iter().position(|x| Some(*x) == vp[0].as_str()).ok_or("UNKNOWN_ROOM")?;
            let b = ids.iter().position(|x| Some(*x) == vp[1].as_str()).ok_or("UNKNOWN_ROOM")?;
            let pr = (a.min(b), a.max(b));
            if pr.0 == 0 || pr.0 == pr.1 || !virtuals.insert(pr) {
                return Err("INVALID_VIRTUAL".into());
            }
            adj[pr.0].push(pr.1);
            adj[pr.1].push(pr.0);
            circ_edges.push(pr);
        }
    }
    let mut hops = vec![None; n];
    hops[0] = Some(0);
    let mut queue = VecDeque::from([0]);
    while let Some(i) = queue.pop_front() {
        for &j in &adj[i] {
            if hops[j].is_none() {
                hops[j] = Some(hops[i].unwrap() + 1);
                queue.push_back(j)
            }
        }
    }
    let factor =
        (1. + (slope[0] as f64 / 1000.).powi(2) + (slope[1] as f64 / 1000.).powi(2)).sqrt();
    let mut rooms:Vec<_>=(1..n).map(|i|json!({"id":ids[i],"area":area[i],"volume":vol[i],"roof":area[i]*factor,"hops":hops[i],"ring":rings[i]})).collect();
    let mut o = json!({
        "rooms": rooms,
        "walls": walls,
        "doors": portals,
        "cells": [2*nv, b1.len(), b2.len(), b3.len()],
        "chain": true,
        "homology": crate::homology::homology_json(&hom, n - 1, &circ_edges, interior_comps),
    });
    // Optional unified steady-state thermal solve on prism/1 when outside & u are present
    if !d["outside"].is_null() && !d["u"].is_null() {
        let outside = number(&d["outside"])?;
        let u_out = number(&d["u"]["outside"])?;
        let u_in = number(&d["u"]["inside"])?;
        let u_virt = if d["u"]["virtual"].is_null() { u_in } else { number(&d["u"]["virtual"])? };
        let u_door = number(&d["u"]["door"])?;
        if u_out <= 0.0 || u_in <= 0.0 || u_virt <= 0.0 || u_door <= 0.0 {
            return Err("NONPOSITIVE_CONDUCTANCE".into());
        }
        let mut temps = vec![Some(outside)];
        let mut power = vec![0.0f64];
        for r in array(&d["rooms"])? {
            temps.push(if r["temp"].is_null() { None } else { Some(number(&r["temp"])?) });
            power.push(if r["watts"].is_null() { 0.0 } else { number(&r["watts"])? });
        }
        let mut pair_area: Map<(usize, usize), f64> = Map::new();
        for (&(p, q), &[a, b]) in &uses {
            let sz = length(p, q) * (height(p) + height(q)) as f64 / 2e9;
            *pair_area.entry((a.min(b), a.max(b))).or_insert(0.0) += sz;
        }
        // Floor + sloped roof exposed to OUT (matches box backend's exposed bottom & top faces)
        for i in 1..n {
            *pair_area.entry((0, i)).or_insert(0.0) += area[i] + area[i] * factor;
        }
        let mut t_edges = Vec::new();
        let mut t_links = Vec::new();
        for (&(a, b), &tot) in &pair_area {
            let da = *door_area_pair.get(&(a, b)).unwrap_or(&0.0);
            let opaque = (tot - da).max(0.0);
            let open = virtuals.contains(&(a, b));
            let key = if open { "virtual" } else if a == 0 { "outside" } else { "inside" };
            let u = if open { u_virt } else if a == 0 { u_out } else { u_in };
            let w = opaque * u + da * u_door;
            t_edges.push((a, b, w));
            t_links.push(json!({"rooms":[ids[a],ids[b]],"area":tot,"door":da,"kind":key,"W_K":w}));
        }
        let sol = crate::thermal::solve_network(n, &t_edges, &temps, &power)?;
        for i in 1..n {
            rooms[i - 1]["temp"] = json!(sol.temps[i]);
            rooms[i - 1]["load"] = json!(sol.flux[i] - power[i]);
        }
        o["rooms"] = V::Array(rooms);
        o["interfaces"] = V::Array(t_links);
        o["outsideWatts"] = json!(sol.outside_watts);
        o["balance"] = json!(sol.balance);
    }
    if full {
        o["vertices"] = json!([0, 1]
            .into_iter()
            .flat_map(|k| vertices
                .iter()
                .map(move |&p| [p[0] * 1000, p[1] * 1000, k * height(p)]))
            .collect::<Vec<_>>());
        o["B1"] = json!(b1);
        o["B2"] = json!(b2);
        o["B3"] = json!(b3)
    }
    Ok(o)
}
// Explicit, bounded junction repair. Original coordinates are never overwritten.
pub fn imprint(d: &V, full: bool) -> Res<V> {
    let tol = bounded(&d["imprint_um"])?;
    if !(1..=10000).contains(&tol) {
        return Err("IMPRINT_LIMIT".into());
    }
    let mut doc = d.clone();
    let mut pts = Map::new();
    for r in array(&d["rooms"])? {
        for v in array(&r["loop"])? {
            let k = name(v)?;
            let xy = &d["vertices"][k];
            pts.insert([bounded(&xy[0])?, bounded(&xy[1])?], k);
        }
    }
    if pts.len() > 4000 {
        return Err("SIZE_LIMIT".into());
    }
    let mut edits = vec![];
    let mut total = 0;
    for (i, r) in array(&d["rooms"])?.iter().enumerate() {
        let ring = array(&r["loop"])?;
        let mut new = vec![];
        for j in 0..ring.len() {
            new.push(ring[j].clone());
            let a = &d["vertices"][name(&ring[j])?];
            let b = &d["vertices"][name(&ring[(j + 1) % ring.len()])?];
            let a = [bounded(&a[0])?, bounded(&a[1])?];
            let b = [bounded(&b[0])?, bounded(&b[1])?];
            let x = b[0] - a[0];
            let y = b[1] - a[1];
            let l = x * x + y * y;
            let mut cuts = vec![];
            for (&p, &k) in &pts {
                let dot = x * (p[0] - a[0]) + y * (p[1] - a[1]);
                let signed = cross(a, b, p) as i128;
                if dot <= 0
                    || dot >= l
                    || signed == 0
                    || signed * signed * 1000000 > tol as i128 * tol as i128 * l as i128
                {
                    continue;
                }
                cuts.push((dot, k, p, signed));
            }
            cuts.sort();
            for (_, k, p, s) in cuts {
                edits.push(
                    json!({"room":r["id"],"edge":[a,b],"insert":p,"mm":s.abs() as f64/length(a,b)}),
                );
                new.push(json!(k));
            }
            total += 1;
            if total + edits.len() > 4000 {
                return Err("SIZE_LIMIT".into());
            }
        }
        doc["rooms"][i]["loop"] = V::Array(new);
    }
    let mut out = compile(&doc, full)?;
    out["edits"] = V::Array(edits);
    Ok(out)
}
