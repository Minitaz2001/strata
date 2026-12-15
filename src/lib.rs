use serde_json::{json, Value as V};
use std::collections::{BTreeMap as Map, BTreeSet as Set, VecDeque};
type Res<T> = Result<T, String>;
type P = [i64; 3];
type Pair = (usize, usize);
fn ordered(a: usize, b: usize) -> Pair {
    (a.min(b), a.max(b))
}
fn array(v: &V) -> Res<&Vec<V>> {
    v.as_array().ok_or_else(|| "EXPECTED_ARRAY".into())
}
fn name(v: &V) -> Res<&str> {
    v.as_str()
        .filter(|s| {
            !s.is_empty()
                && s.len() <= 64
                && s.bytes()
                    .all(|c| c.is_ascii_alphanumeric() || c == b'_' || c == b'-' || c == b'$')
        })
        .ok_or_else(|| "INVALID_ID".into())
}
fn number(v: &V) -> Res<f64> {
    v.as_f64()
        .filter(|x| x.abs() <= 1e6)
        .ok_or_else(|| "NUMBER_RANGE".into())
}

// Canonical product of vertices and intervals. The mask selects interval axes.
// Each sparse column uses the alternating product orientation.
#[derive(Clone, Copy, Debug, Ord, PartialOrd, Eq, PartialEq)]
struct Cell(P, u8);
impl Cell {
    fn boundary(self, planes: &[Vec<i64>; 3]) -> Vec<(Cell, i32)> {
        let mut col = vec![];
        let mut s = 1;
        for i in 0..3 {
            if self.1 & (1 << i) != 0 {
                let mut f = Cell(self.0, self.1 ^ (1 << i));
                col.push((f, -s));
                f.0[i] = planes[i][planes[i].binary_search(&f.0[i]).unwrap() + 1];
                col.push((f, s));
                s = -s;
            }
        }
        col
    }
}
struct Port {
    id: String,
    pair: Pair,
    axis: usize,
    q: i64,
    start: i64,
    end: i64,
    bottom: i64,
    top: i64,
    covered: i128,
}
pub mod arrangement;
pub mod building;
pub mod egress;
pub mod homology;
pub mod ibc;
pub mod ifcx;
pub mod lineage;
pub mod num;
mod prism;
pub mod scene;
pub mod separation;
pub mod slab;
pub mod thermal;

pub fn diff(rev_a: &V, rev_b: &V) -> Res<V> {
    lineage::diff(rev_a, rev_b)
}

pub fn compile(doc: &V, matrices: bool) -> Res<V> {
    if doc["schema"] == "prism/1" {
        if !doc["imprint_um"].is_null() {
            return prism::imprint(doc, matrices);
        }
        let mut out = prism::compile(doc, matrices)?;
        if doc["scene"] == json!(true) {
            out["scene"] = scene::prism_scene(doc)?;
        }
        return Ok(out);
    }
    if doc["schema"] == "building/1" {
        return building::compile(doc);
    }
    if doc["schema"] == "diff/1" {
        return lineage::diff(&doc["rev_a"], &doc["rev_b"]);
    }
    let coord = |v: &V| -> Res<i64> {
        let n = if let Some(k) = v.as_str() {
            &doc["params"][k]
        } else {
            v
        };
        n.as_i64()
            .filter(|x| (-1000000..=1000000).contains(x))
            .ok_or_else(|| format!("INVALID_MM {v}"))
    };
    let mut axes: [Set<i64>; 3] = Default::default();
    let mut ids = vec!["OUT"];
    let mut boxes = vec![];
    let mut temps = vec![Some(number(&doc["outside"])?)];
    let mut power = vec![0.];
    let mut seen = Set::new();
    seen.insert("OUT");
    for r in array(&doc["rooms"])? {
        let id = name(&r["id"])?;
        if !seen.insert(id) {
            return Err(format!("DUPLICATE_ID {id}"));
        }
        let owner = ids.len();
        ids.push(id);
        temps.push(if r["temp"].is_null() {
            None
        } else {
            Some(number(&r["temp"])?)
        });
        power.push(if r["watts"].is_null() {
            0.
        } else {
            number(&r["watts"])?
        });
        if array(&r["boxes"])?.is_empty() {
            return Err(format!("EMPTY_ROOM {id}"));
        }
        for b in array(&r["boxes"])? {
            if array(b)?.len() != 6 {
                return Err(format!("BOX_ARITY {id}"));
            }
            let (mut lo, mut hi) = ([0; 3], [0; 3]);
            for k in 0..3 {
                lo[k] = coord(&b[k])?;
                hi[k] = coord(&b[k + 3])?;
                if lo[k] >= hi[k] {
                    return Err(format!("INVERTED_BOX {id} axis={k} {}..{}", lo[k], hi[k]));
                }
                axes[k].extend([lo[k], hi[k]]);
            }
            boxes.push((owner, lo, hi));
        }
    }
    let n = ids.len();
    if !(2..=257).contains(&n) || boxes.len() > 4096 {
        return Err("MODEL_SIZE".into());
    }
    let room = |v: &V| {
        ids.iter()
            .position(|id| Some(*id) == v.as_str())
            .ok_or_else(|| format!("UNKNOWN_ROOM {v}"))
    };
    let pair = |v: &V| -> Res<Pair> {
        let p = ordered(room(&v[0])?, room(&v[1])?);
        if p.0 == p.1 || array(v)?.len() != 2 {
            return Err("INVALID_PAIR".into());
        }
        Ok(p)
    };
    let mut virtuals = Set::new();
    for v in array(&doc["virtual"])? {
        let p = pair(v)?;
        if p.0 == 0 || !virtuals.insert(p) {
            return Err(format!("INVALID_VIRTUAL {v}"));
        }
    }
    let mut ports = vec![];
    for d in array(&doc["doors"])? {
        let id = name(&d["id"])?;
        if !seen.insert(id) {
            return Err(format!("DUPLICATE_ID {id}"));
        }
        let axis = match d["axis"].as_str() {
            Some("x") => 0,
            Some("y") => 1,
            _ => return Err(format!("DOOR_AXIS {id}")),
        };
        let (q, start, end, bottom, top) = (
            coord(&d["at"])?,
            coord(&d["from"])?,
            coord(&d["to"])?,
            coord(&d["bottom"])?,
            coord(&d["top"])?,
        );
        if start >= end || bottom >= top {
            return Err(format!("EMPTY_DOOR {id}"));
        }
        axes[axis].insert(q);
        axes[1 - axis].extend([start, end]);
        axes[2].extend([bottom, top]);
        ports.push(Port {
            id: id.into(),
            axis,
            q,
            start,
            end,
            bottom,
            top,
            pair: pair(&d["rooms"])?,
            covered: 0,
        })
    }
    let planes = axes.map(|a| a.into_iter().collect::<Vec<_>>());
    let count = planes
        .iter()
        .map(|p| p.len() - 1)
        .fold(1usize, usize::saturating_mul);
    if count > 60000 || count.saturating_mul(ports.len()) > 3000000 {
        return Err(format!("GRID_LIMIT {count}"));
    }
    let mut solid = Map::new();
    for (r, lo, hi) in boxes {
        let range = |i: usize| {
            planes[i].binary_search(&lo[i]).unwrap()..planes[i].binary_search(&hi[i]).unwrap()
        };
        for x in range(0) {
            for y in range(1) {
                for z in range(2) {
                    let p = [planes[0][x], planes[1][y], planes[2][z]];
                    if let Some(s) = solid.insert(Cell(p, 7), r) {
                        return Err(format!("OVERLAP {} {} at {p:?}", ids[s], ids[r]));
                    }
                }
            }
        }
    }
    // A void is OUT only when a face-connected path reaches the bounding grid.
    let dims = planes.each_ref().map(|v| v.len() - 1);
    let mut air = Set::new();
    let mut seeds = vec![];
    for x in 0..dims[0] {
        for y in 0..dims[1] {
            for z in 0..dims[2] {
                let ijk = [x, y, z];
                if !solid.contains_key(&Cell([planes[0][x], planes[1][y], planes[2][z]], 7)) {
                    if (0..3).any(|i| ijk[i] == 0 || ijk[i] + 1 == dims[i]) {
                        seeds.push(ijk)
                    } else {
                        air.insert(ijk);
                    }
                }
            }
        }
    }
    while let Some(p) = seeds.pop() {
        for i in 0..3 {
            for step in [-1isize, 1] {
                let mut next = p;
                next[i] = p[i].wrapping_add_signed(step);
                if air.remove(&next) {
                    seeds.push(next)
                }
            }
        }
    }
    if let Some(p) = air.first() {
        return Err(format!(
            "UNASSIGNED_CAVITY {:?}",
            [planes[0][p[0]], planes[1][p[1]], planes[2][p[2]]]
        ));
    }

    let mut basis: [Set<Cell>; 4] = Default::default();
    basis[3].extend(solid.keys().copied());
    let mut cols = Map::new();
    let mut faces: Map<Cell, [usize; 2]> = Map::new();
    for k in (1..=3).rev() {
        for c in basis[k].iter().copied().collect::<Vec<_>>() {
            let col = c.boundary(&planes);
            for &(f, _) in &col {
                basis[k - 1].insert(f);
            }
            if k == 3 {
                for (j, &(f, _)) in col.iter().enumerate() {
                    faces.entry(f).or_default()[j % 2] = solid[&c];
                }
            }
            cols.insert(c, col);
        }
    }
    for k in 2..=3 {
        for c in &basis[k] {
            let mut sum = Map::new();
            for (f, s) in &cols[c] {
                for (e, t) in &cols[f] {
                    *sum.entry(e).or_insert(0) += s * t;
                }
            }
            if sum.values().any(|x| *x != 0) {
                return Err(format!("CHAIN_FAILURE {c:?}"));
            }
        }
    }
    let len = |c: Cell, i: usize| {
        let a = &planes[i];
        a[a.binary_search(&c.0[i]).unwrap() + 1] - c.0[i]
    };
    let mut volumes = vec![0i128; n];
    let mut areas = vec![0i128; n];
    let mut unvisited = solid.clone();
    let mut connected = Set::new();
    while let Some((&start, &r)) = unvisited.first_key_value() {
        if !connected.insert(r) {
            return Err(format!("DISCONNECTED {} {:?}", ids[r], start.0));
        }
        let mut queue = vec![start];
        unvisited.remove(&start);
        while let Some(c) = queue.pop() {
            let a = len(c, 0) as i128 * len(c, 1) as i128;
            volumes[r] += a * len(c, 2) as i128;
            if faces[&cols[&c][4].0][1] != r {
                areas[r] += a
            }
            for (j, &(f, _)) in cols[&c].iter().enumerate() {
                if faces[&f][1 - j % 2] != r {
                    continue;
                }
                let i = j / 2;
                let mut neighbor = f.0;
                if j % 2 == 0 {
                    neighbor[i] = planes[i][planes[i].binary_search(&neighbor[i]).unwrap() - 1]
                }
                if unvisited.remove(&Cell(neighbor, 7)).is_some() {
                    queue.push(Cell(neighbor, 7))
                }
            }
        }
    }
    let mut surfaces: Map<Pair, [i128; 2]> = Map::new();
    let mut patches = vec![];
    for (&f, &[a, b]) in &faces {
        if a == b {
            continue;
        }
        let p = ordered(a, b);
        let ax = (7 ^ f.1).trailing_zeros() as usize;
        let mut hi = f.0;
        let mut area = 1i128;
        for k in 0..3 {
            if k != ax {
                let h = len(f, k);
                hi[k] += h;
                area *= h as i128;
            }
        }
        let mut portal = None;
        for d in &mut ports {
            if d.axis != ax
                || d.q != f.0[ax]
                || f.0[1 - ax] < d.start
                || hi[1 - ax] > d.end
                || f.0[2] < d.bottom
                || hi[2] > d.top
            {
                continue;
            }
            if p != d.pair || virtuals.contains(&p) {
                return Err(format!(
                    "WRONG_HOST {} at {:?} actual {} {}",
                    d.id, f.0, ids[a], ids[b]
                ));
            }
            if portal.is_some() {
                return Err(format!("DOOR_OVERLAP {} at {:?}", d.id, f.0));
            }
            d.covered += area;
            portal = Some(d.id.as_str());
        }
        surfaces.entry(p).or_default()[portal.is_some() as usize] += area;
        if matrices {
            patches.push(json!([f.0, hi, ids[a], ids[b], portal]));
        }
    }
    for d in &ports {
        let expected = (d.end - d.start) as i128 * (d.top - d.bottom) as i128;
        if d.covered != expected {
            return Err(format!(
                "UNSUPPORTED_DOOR {} covered_mm2={} expected={expected}",
                d.id, d.covered
            ));
        }
    }
    for p in &virtuals {
        if !surfaces.contains_key(p) {
            return Err(format!("MISSING_INTERFACE {} {}", ids[p.0], ids[p.1]));
        }
    }
    let mut routes = vec![vec![]; n];
    let mut circ_edges: Vec<(usize, usize)> = vec![];
    let mut thermal_edges: Vec<(usize, usize, f64)> = vec![];
    let mut links = vec![];
    for (&(a, b), &[opaque, door]) in &surfaces {
        let open = virtuals.contains(&(a, b));
        let key = if open {
            "virtual"
        } else if a == 0 {
            "outside"
        } else {
            "inside"
        };
        let u = number(&doc["u"][key])?;
        let ud = number(&doc["u"]["door"])?;
        if u <= 0. || ud <= 0. {
            return Err("NONPOSITIVE_CONDUCTANCE".into());
        }
        let w = (opaque as f64 * u + door as f64 * ud) / 1e6;
        thermal_edges.push((a, b, w));
        if open || door > 0 {
            routes[a].push(b);
            routes[b].push(a);
            circ_edges.push((a, b));
        }
        links.push(json!({"rooms":[ids[a],ids[b]],"area":(opaque+door) as f64/1e6,"door":door as f64/1e6,"kind":key,"W_K":w}));
    }
    let mut dist = vec![None; n];
    dist[0] = Some(0);
    let mut q = VecDeque::from([0]);
    while let Some(i) = q.pop_front() {
        for &j in &routes[i] {
            if dist[j].is_none() {
                dist[j] = Some(dist[i].unwrap() + 1);
                q.push_back(j)
            }
        }
    }
    let sol = thermal::solve_network(n, &thermal_edges, &temps, &power)?;
    let mut rooms = vec![];
    for i in 1..n {
        rooms.push(json!({"id":ids[i],"area":areas[i] as f64/1e6,"volume":volumes[i] as f64/1e9,"hops":dist[i],"temp":sol.temps[i],"load":sol.flux[i]-power[i]}))
    }
    // Count independent face-connected interior solid components (distinct from closed-complex beta_0!)
    let mut solid_adj = vec![Set::new(); n];
    for &(a, b) in surfaces.keys() {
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
    // Build indexed boundary matrices for dual-field homology check when complex size is modest
    let mut out = json!({"rooms":rooms,"interfaces":links,"cells":basis.each_ref().map(|s|s.len()),"outsideWatts":sol.outside_watts,"balance":sol.balance,"chain":true});
    if doc["scene"] == json!(true) {
        out["scene"] = scene::box_scene(doc)?;
    }
    if basis[2].len() <= 20000 {
        let mut bmats: Vec<Vec<homology::Column>> = Vec::with_capacity(3);
        for k in 1..=3 {
            let idx: Map<_, _> = basis[k - 1]
                .iter()
                .enumerate()
                .map(|(i, c)| (c, i))
                .collect();
            bmats.push(
                basis[k]
                    .iter()
                    .map(|c| cols[c].iter().map(|(e, s)| (idx[e], *s)).collect::<Vec<_>>())
                    .collect(),
            );
        }
        let hom = homology::verify_complex(basis[0].len(), &bmats[0], &bmats[1], &bmats[2], true)?;
        out["homology"] = homology::homology_json(&hom, n - 1, &circ_edges, interior_comps);
        if matrices {
            out["patches"] = V::Array(patches);
            out["basis"] = json!(basis
                .each_ref()
                .map(|s| s.iter().map(|c| (c.0, c.1)).collect::<Vec<_>>()));
            out["owners"] = json!(solid.values().map(|i| ids[*i]).collect::<Vec<_>>());
            out["B1"] = json!(bmats[0]);
            out["B2"] = json!(bmats[1]);
            out["B3"] = json!(bmats[2]);
        }
    } else if matrices {
        out["patches"] = V::Array(patches);
        out["basis"] = json!(basis
            .each_ref()
            .map(|s| s.iter().map(|c| (c.0, c.1)).collect::<Vec<_>>()));
        out["owners"] = json!(solid.values().map(|i| ids[*i]).collect::<Vec<_>>());
        for k in 1..=3 {
            let idx: Map<_, _> = basis[k - 1]
                .iter()
                .enumerate()
                .map(|(i, c)| (c, i))
                .collect();
            out[format!("B{k}")] = json!(basis[k]
                .iter()
                .map(|c| cols[c]
                    .iter()
                    .map(|(e, s)| (idx[e], *s))
                    .collect::<Vec<_>>())
                .collect::<Vec<_>>());
        }
    }
    Ok(out)
}
pub fn run(input: &str, full: bool) -> String {
    let result = serde_json::from_str(input)
        .map_err(|e| e.to_string())
        .and_then(|doc| compile(&doc, full));
    result
        .unwrap_or_else(|error| json!({"error":error}))
        .to_string()
}
#[cfg(target_arch = "wasm32")]
mod wasm {
    use std::cell::RefCell;
    thread_local! {static INPUT:RefCell<Vec<u8>>=RefCell::new(vec![0;1048576]);static OUTPUT:RefCell<String>=RefCell::default();}
    #[no_mangle]
    pub extern "C" fn input() -> *mut u8 {
        INPUT.with(|b| b.borrow_mut().as_mut_ptr())
    }
    #[no_mangle]
    pub extern "C" fn input_buf(len: usize) -> *mut u8 {
        INPUT.with(|b| {
            let mut v = b.borrow_mut();
            if v.len() < len {
                v.resize(len, 0);
            }
            v.as_mut_ptr()
        })
    }
    #[no_mangle]
    pub extern "C" fn alloc(len: usize) -> *mut u8 {
        if len == 0 {
            return std::ptr::NonNull::<u8>::dangling().as_ptr();
        }
        let layout = std::alloc::Layout::from_size_align(len, 1).unwrap();
        unsafe { std::alloc::alloc(layout) }
    }
    #[no_mangle]
    pub extern "C" fn dealloc(ptr: *mut u8, len: usize) {
        if len == 0 || ptr.is_null() {
            return;
        }
        let layout = std::alloc::Layout::from_size_align(len, 1).unwrap();
        unsafe { std::alloc::dealloc(ptr, layout) }
    }
    #[no_mangle]
    pub extern "C" fn evaluate(n: usize, full: bool) -> usize {
        let s = INPUT.with(|b| {
            let v = b.borrow();
            let used = n.min(v.len());
            super::run(std::str::from_utf8(&v[..used]).unwrap_or(""), full)
        });
        let len = s.len();
        OUTPUT.with(|b| *b.borrow_mut() = s);
        len
    }
    #[no_mangle]
    pub extern "C" fn output() -> *const u8 {
        OUTPUT.with(|b| b.borrow().as_ptr())
    }
}
