//! Strata inside BIMCraft. A BIMCraft [`Model`] is compiled straight to Strata's `building/1` (no IFC on the way), the
//! kernel checks it in process, and [`gate`] says whether a change from one model to the next may merge.
//!
//! Strata reasons on a zero-thickness plan graph: rooms tile each storey and meet on shared edges, and a door is a segment
//! of the edge it sits in. BIMCraft already finds rooms on the walls' centre lines ([`RoomArea::Centre`]), so the graph is
//! BIMCraft's own: the centre lines are cut at every door's jambs, polygonized by [`geom::faces`], and each face takes the
//! room whose point lies in it. Coordinates are rounded to whole millimetres once, on shared vertices, and every vertex
//! lying on another loop's edge is put into that loop too, so neighbouring rooms share their T-junctions and door ends.
//!
//! What a room is for egress comes from its parameters, never from its name when a parameter says: `EgressRole` (or
//! `StrataRole`) = exit_enclosure | exit_passageway | exit_discharge_area | corridor, `Occupiable` = yes/no, `Tenancy`,
//! `OccupancyType` and `AreaPerOccupant` (m^2). A door's `ClearWidth` and `FireExit` are read the same way, and a stair's
//! width is carried to the flight between the exit enclosures it stands in. Names are only a fallback, reported as such.

use std::collections::{BTreeMap, BTreeSet};

use bimcraft_core::geom::{self, P2};
use bimcraft_core::ids::Guid;
use bimcraft_core::model::{Element, Model, RoomArea};
use serde_json::{Value, json};

mod widths;
pub use widths::{egress_widths, narrowest, width_regressions};

/// Which exterior doors are exits.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Exits {
    /// Only those the model marks (`FireExit`); the others are possible exits, which the kernel never counts as a pass.
    #[default]
    FireExit,
    /// Every exterior door, asserted by the user.
    Exterior,
}

/// How a model is compiled.
#[derive(Clone, Debug)]
pub struct Options {
    /// IBC 2021 limits from Strata's tables; none, no code block.
    pub code: bool,
    pub sprinklered: Option<bool>,
    pub exits: Exits,
    pub certificates: bool,
    pub clearance_mm: i64,
    /// Faces smaller than this are dropped (slivers between walls).
    pub min_room_m2: f64,
    /// The top storey's height, which no level above gives.
    pub top_height_mm: i64,
}

impl Default for Options {
    fn default() -> Self {
        Options {
            code: true,
            sprinklered: None,
            exits: Exits::FireExit,
            certificates: false,
            clearance_mm: 0,
            min_room_m2: 0.25,
            top_height_mm: 3000,
        }
    }
}

/// A compiled model: `building/1`, and the map from every Strata id to the element it came from.
#[derive(Clone, Debug)]
pub struct Compiled {
    pub building: Value,
    /// `{ids: {rooms, doors, storeys, stairs}: id -> IFC GlobalId or null, notes: [..]}`.
    pub map: Value,
}

const ROLE_KEYS: [&str; 6] = ["egressrole", "strata_role", "stratarole", "strataegressrole", "egress_role", "strata_egress_role"];
const OCCUPIABLE_KEYS: [&str; 3] = ["occupiable", "strataoccupiable", "strata_occupiable"];
const TENANCY_KEYS: [&str; 5] = ["tenancy", "tenant", "unit", "dwellingunit", "dwelling_unit"];
const ROLES: [&str; 4] = ["exit_enclosure", "exit_passageway", "exit_discharge_area", "corridor"];

/// The IFC GlobalId BIMCraft writes for an element: the same id through IFC and natively, so BCF and gates agree.
pub fn global_id(g: Guid) -> String {
    bimcraft_core::ifc::compress(g.as_u128())
}

/// A Strata id from an IFC GlobalId (`$` is not in Strata's ids; `-` never occurs in a GlobalId, so this is injective).
pub(crate) fn sid(g: Guid) -> String {
    global_id(g).replace('$', "-")
}

fn norm(k: &str) -> String {
    k.to_lowercase().replace([' ', '-'], "")
}

/// The first parameter among `keys` (case and spaces ignored) that has a value.
fn param<'a>(params: &'a BTreeMap<String, Value>, keys: &[&str]) -> Option<&'a Value> {
    params.iter().find(|(k, v)| keys.contains(&norm(k).as_str()) && !v.is_null() && v.as_str() != Some("")).map(|(_, v)| v)
}

fn truthy(v: &Value) -> Option<bool> {
    match v {
        Value::Bool(b) => Some(*b),
        Value::Number(n) => n.as_f64().map(|x| x != 0.0),
        Value::String(s) => match s.trim().to_lowercase().as_str() {
            "yes" | "true" | "1" | "y" => Some(true),
            "no" | "false" | "0" | "n" => Some(false),
            _ => None,
        },
        _ => None,
    }
}

fn text(v: &Value) -> Option<String> {
    match v {
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

type IPt = (i64, i64);

fn round(p: P2) -> IPt {
    (p.0.round() as i64, p.1.round() as i64)
}

fn vid(p: IPt) -> String {
    format!("v{}_{}", p.0, p.1).replace('-', "m")
}

/// `p` strictly inside the segment `a`-`b`, exactly (integer coordinates).
fn on_open_segment(p: IPt, a: IPt, b: IPt) -> bool {
    let cross = (b.0 - a.0) as i128 * (p.1 - a.1) as i128 - (b.1 - a.1) as i128 * (p.0 - a.0) as i128;
    if cross != 0 || p == a || p == b {
        return false;
    }
    let dot = (p.0 - a.0) as i128 * (b.0 - a.0) as i128 + (p.1 - a.1) as i128 * (b.1 - a.1) as i128;
    let len2 = (b.0 - a.0) as i128 * (b.0 - a.0) as i128 + (b.1 - a.1) as i128 * (b.1 - a.1) as i128;
    dot > 0 && dot < len2
}

/// A loop with every vertex of `all` that lies on one of its edges put into it, in order along the edge; consecutive
/// duplicates and doubled-back spikes removed.
fn with_junctions(ring: &[IPt], all: &BTreeSet<IPt>) -> Vec<IPt> {
    let mut out: Vec<IPt> = Vec::new();
    for i in 0..ring.len() {
        let (a, b) = (ring[i], ring[(i + 1) % ring.len()]);
        out.push(a);
        let (x0, x1) = (a.0.min(b.0), a.0.max(b.0));
        let (y0, y1) = (a.1.min(b.1), a.1.max(b.1));
        let mut on: Vec<IPt> =
            all.range((x0, i64::MIN)..=(x1, i64::MAX)).filter(|p| p.1 >= y0 && p.1 <= y1 && on_open_segment(**p, a, b)).copied().collect();
        let d = |p: &IPt| (p.0 - a.0).abs() + (p.1 - a.1).abs();
        on.sort_by_key(d);
        out.extend(on);
    }
    despike(out)
}

/// A loop without repeated neighbours and without doubled-back spikes (`a b a`: a wall end dangling into the face),
/// removed until none is left, around the wrap too.
fn despike(mut out: Vec<IPt>) -> Vec<IPt> {
    loop {
        out.dedup();
        while out.len() > 1 && out.first() == out.last() {
            out.pop();
        }
        let n = out.len();
        if n < 3 {
            return out;
        }
        match (0..n).find(|&i| out[(i + n - 1) % n] == out[(i + 1) % n]) {
            Some(i) => {
                // drop the spike's tip and one copy of its base
                let tip = i;
                let base = (i + 1) % n;
                let (a, b) = (tip.max(base), tip.min(base));
                out.remove(a);
                out.remove(b);
            }
            None => return out,
        }
    }
}

fn area2(ring: &[IPt]) -> i128 {
    let n = ring.len();
    (0..n).map(|i| ring[i].0 as i128 * ring[(i + 1) % n].1 as i128 - ring[(i + 1) % n].0 as i128 * ring[i].1 as i128).sum()
}

/// A point strictly inside a counter-clockwise ring: just left of the middle of its longest edge.
fn inside_point(ring: &[P2]) -> Option<P2> {
    let n = ring.len();
    let i = (0..n).max_by(|&i, &j| {
        let li = (ring[(i + 1) % n] - ring[i]).length();
        let lj = (ring[(j + 1) % n] - ring[j]).length();
        li.total_cmp(&lj)
    })?;
    let (a, b) = (ring[i], ring[(i + 1) % n]);
    let len = (b - a).length();
    if len <= 0.0 {
        return None;
    }
    let mid = P2((a.0 + b.0) / 2.0, (a.1 + b.1) / 2.0);
    let left = P2(-(b.1 - a.1) / len, (b.0 - a.0) / len);
    [2.0, 0.5, 10.0].into_iter().map(|e| P2(mid.0 + left.0 * e, mid.1 + left.1 * e)).find(|p| geom::contains(ring, *p))
}

/// A door's jambs on its host's centre line, its host's thickness, and its width, in millimetres.
fn door_jambs(m: &Model, e: &Element) -> Option<(P2, P2, f64, P2)> {
    let Element::Door(o) = e else { return None };
    let host = m.wall(o.host)?;
    let placed = m.opening_placement(o)?;
    let dims = m.opening_dims(e).ok()?;
    let u = P2(placed.axes[0][0], placed.axes[0][1]);
    let ul = u.length();
    if ul <= 0.0 {
        return None;
    }
    let u = P2(u.0 / ul, u.1 / ul);
    // the insertion point sits in the middle of the wall's thickness at its offset along the wall: the opening's middle
    let c = P2(placed.origin[0], placed.origin[1]);
    let h = dims.width / 2.0;
    let (a, b) = (P2(c.0 - u.0 * h, c.1 - u.1 * h), P2(c.0 + u.0 * h, c.1 + u.1 * h));
    let _ = host;
    Some((a, b, m.thickness(host), u))
}

fn split_at(segs: &[(P2, P2)], cuts: &[P2]) -> Vec<(P2, P2)> {
    let mut out = Vec::with_capacity(segs.len() + cuts.len());
    for &(a, b) in segs {
        let d = b - a;
        let len = d.length();
        if len <= 1e-9 {
            continue;
        }
        let mut ts: Vec<f64> = cuts
            .iter()
            .filter_map(|&p| {
                let t = ((p.0 - a.0) * d.0 + (p.1 - a.1) * d.1) / (len * len);
                let q = P2(a.0 + d.0 * t, a.1 + d.1 * t);
                ((q - p).length() < 1.0 && t * len > 1.0 && (1.0 - t) * len > 1.0).then_some(t)
            })
            .collect();
        ts.sort_by(f64::total_cmp);
        let mut prev = a;
        for t in ts {
            let q = P2(a.0 + d.0 * t, a.1 + d.1 * t);
            out.push((prev, q));
            prev = q;
        }
        out.push((prev, b));
    }
    out
}

/// A level's faces: their rings, rounded, with junctions, and their float rings for point location.
struct Face {
    ring: Vec<P2>,
    loop_: Vec<IPt>,
    holes: Vec<Vec<IPt>>,
    point: P2,
    room: Option<String>,
}

fn role_from_name(name: &str) -> Option<&'static str> {
    let l = name.to_lowercase();
    if l.contains("passage") {
        Some("exit_passageway")
    } else if l.contains("stair") {
        Some("exit_enclosure")
    } else if l.contains("corr") || l.contains("hall") {
        Some("corridor")
    } else {
        None
    }
}

fn non_occupiable_name(name: &str) -> bool {
    let l = name.to_lowercase();
    ["closet", "shaft", "mech", "elec", "riser", "storage"].iter().any(|w| l.contains(w))
}

/// The model as `building/1`.
pub fn compile(m: &Model, o: &Options) -> Result<Compiled, String> {
    let mut notes: Vec<String> = Vec::new();
    let mut levels: Vec<(Guid, String, f64)> = m.levels().into_iter().map(|(id, l)| (m.guid(id), l.name.clone(), l.elevation)).collect();
    levels.sort_by(|a, b| a.2.total_cmp(&b.2));
    if levels.is_empty() {
        return Err("NO_LEVELS the model has no levels".into());
    }
    if o.exits == Exits::Exterior {
        notes.push("EXITS_ASSERTED every exterior door is asserted to be an exit to a public way".into());
    }
    let mut verts: BTreeMap<String, [i64; 2]> = BTreeMap::new();
    let mut used: BTreeSet<String> = BTreeSet::new();
    let mut ids = json!({"rooms": {}, "doors": {}, "storeys": {}, "stairs": {}});
    let mut storeys: Vec<Value> = Vec::new();
    // per storey: (index into levels, enclosure faces as (room id, ring, inside point))
    let mut enclosures: Vec<Vec<(String, Vec<P2>, P2)>> = Vec::new();
    for (li, (lg, lname, _)) in levels.iter().enumerate() {
        let segs = m.room_lines(*lg, RoomArea::Centre);
        let doors: Vec<(Guid, &Element, P2, P2, f64, P2)> = m
            .elements
            .with_guids()
            .filter_map(|(_, g, e)| {
                let Element::Door(d) = e else { return None };
                let host = m.wall(d.host)?;
                if !m.same(host.level, *lg) {
                    return None;
                }
                door_jambs(m, e).map(|(a, b, t, u)| (g, e, a, b, t, u))
            })
            .collect();
        if segs.is_empty() {
            notes.push(format!("STOREY_SKIPPED {lname} (no room-bounding lines)"));
            enclosures.push(Vec::new());
            continue;
        }
        let cuts: Vec<P2> = doors.iter().flat_map(|d| [d.2, d.3]).collect();
        let rings = geom::faces(&split_at(&segs, &cuts), 1.0);
        let faces_index = geom::Faces::new(rings.clone());
        let bounded: Vec<Vec<P2>> = rings.into_iter().filter(|r| geom::area(r) >= o.min_room_m2 * 1e6).collect();
        // every rounded vertex of the storey, the door jambs among them
        let mut all: BTreeSet<IPt> = bounded.iter().flatten().map(|p| round(*p)).collect();
        all.extend(cuts.iter().map(|p| round(*p)));
        let mut faces: Vec<Face> = Vec::new();
        for ring in bounded {
            let Some(point) = inside_point(&ring) else { continue };
            let holes = faces_index
                .region_in(point, 1.0)
                .map(|g| g.holes.iter().map(|h| with_junctions(&h.iter().map(|p| round(*p)).collect::<Vec<_>>(), &all)).collect())
                .unwrap_or_default();
            let lp = with_junctions(&ring.iter().map(|p| round(*p)).collect::<Vec<_>>(), &all);
            if lp.len() < 3 || area2(&lp) <= 0 {
                continue;
            }
            let distinct: BTreeSet<&IPt> = lp.iter().collect();
            if distinct.len() != lp.len() {
                notes.push(format!(
                    "PINCHED_FACE on {lname} near ({}, {}): a face touches itself at a vertex (two rooms meeting at a point through a gap in the walls); split at the pinch",
                    point.0.round(),
                    point.1.round()
                ));
            }
            faces.push(Face { ring, loop_: lp, holes, point, room: None });
        }
        // rooms: each face takes the room whose point lies in it
        let mut rooms_out: Vec<Value> = Vec::new();
        let mut encl: Vec<(String, Vec<P2>, P2)> = Vec::new();
        let level_rooms: Vec<(Guid, &bimcraft_core::model::Room)> = m
            .elements
            .with_guids()
            .filter_map(|(_, g, e)| match e {
                Element::Room(r) if m.same(r.level, *lg) => Some((g, r)),
                _ => None,
            })
            .collect();
        let mut taken: BTreeSet<Guid> = BTreeSet::new();
        for f in faces.iter_mut() {
            let hit = level_rooms.iter().find(|(g, r)| !taken.contains(g) && geom::contains(&f.ring, r.point));
            let mut room = json!({});
            let id;
            match hit {
                Some((g, r)) => {
                    taken.insert(*g);
                    id = sid(*g);
                    ids["rooms"][&id] = json!(global_id(*g));
                    let name = [r.number.as_str(), r.name.as_str()].iter().filter(|s| !s.is_empty()).copied().collect::<Vec<_>>().join(" ");
                    if !name.is_empty() {
                        room["name"] = json!(name.chars().take(120).collect::<String>());
                    }
                    if let Some(v) = param(&r.params, &["occupancytype", "occupancy"]).and_then(text) {
                        room["occupancy"] = json!(v);
                    }
                    if let Some(v) = param(&r.params, &["areaperoccupant", "loadfactor", "load_factor"]).and_then(Value::as_f64).filter(|x| *x > 0.0) {
                        room["load_factor"] = json!(v);
                    }
                    let role = match param(&r.params, &ROLE_KEYS).and_then(text).map(|s| s.trim().to_lowercase()) {
                        Some(s) if ROLES.contains(&s.as_str()) => Some(s),
                        Some(s) if s.is_empty() || s == "none" => None,
                        Some(s) => {
                            notes.push(format!("BAD_ROLE {id} EgressRole={s:?} (one of {})", ROLES.join(", ")));
                            None
                        }
                        None => role_from_name(&name).map(|x| {
                            notes.push(format!("ROLE_FROM_NAME {id} {x} (name {name:?}); set the room's EgressRole parameter to assert it"));
                            x.to_string()
                        }),
                    };
                    if let Some(role) = &role {
                        room[role.as_str()] = json!(true);
                    }
                    if let Some(t) = param(&r.params, &TENANCY_KEYS).and_then(text)
                        && !matches!(role.as_deref(), Some("exit_enclosure" | "exit_passageway" | "corridor"))
                    {
                        room["tenancy"] = json!(t.chars().take(64).collect::<String>());
                    }
                    match param(&r.params, &OCCUPIABLE_KEYS).and_then(truthy) {
                        Some(b) => room["occupiable"] = json!(b),
                        None if non_occupiable_name(&name) => {
                            notes.push(format!("OCCUPIABLE_FROM_NAME {id} false (name {name:?}); set the room's Occupiable parameter to assert it"));
                            room["occupiable"] = json!(false);
                        }
                        None => {}
                    }
                    if role.as_deref() == Some("exit_enclosure") {
                        encl.push((id.clone(), f.ring.clone(), f.point));
                    }
                }
                None => {
                    let raw = format!("F_{}_{}_{}", sid(*lg), (f.point.0 / 100.0).round() as i64, (f.point.1 / 100.0).round() as i64);
                    id = raw.replace('-', "m");
                    ids["rooms"][&id] = Value::Null;
                    room["occupiable"] = json!(false);
                    notes.push(format!(
                        "FACE_WITHOUT_ROOM {id} ({:.2} m2) on {lname}: kept as a non-occupiable room",
                        area2(&f.loop_) as f64 / 2e6
                    ));
                }
            }
            let mut id = id;
            while !used.insert(id.clone()) {
                id.push('_');
            }
            for p in f.loop_.iter().chain(f.holes.iter().flatten()) {
                verts.insert(vid(*p), [p.0, p.1]);
            }
            room["id"] = json!(id);
            room["loop"] = json!(f.loop_.iter().map(|p| vid(*p)).collect::<Vec<_>>());
            let holes: Vec<Value> = f.holes.iter().filter(|h| h.len() >= 3).map(|h| json!({"kind": "shaft", "loop": h.iter().map(|p| vid(*p)).collect::<Vec<_>>()})).collect();
            if !holes.is_empty() {
                room["holes"] = json!(holes);
            }
            f.room = Some(id);
            rooms_out.push(room);
        }
        for (g, r) in &level_rooms {
            if !taken.contains(g) {
                notes.push(format!("ROOM_NOT_PLACED {} {:?} on {lname}: its point is in no face of the centre-line graph", global_id(*g), r.name));
            }
        }
        let face_at = |p: P2| faces.iter().find(|f| geom::contains(&f.ring, p)).and_then(|f| f.room.clone());
        // doors
        let mut doors_out: Vec<Value> = Vec::new();
        for (g, e, a, b, t, u) in &doors {
            let Element::Door(d) = e else { continue };
            let mid = P2((a.0 + b.0) / 2.0, (a.1 + b.1) / 2.0);
            let n = P2(-u.1, u.0);
            let side: Vec<String> = [1.0, -1.0]
                .iter()
                .map(|s| face_at(P2(mid.0 + n.0 * s * (t / 2.0 + 5.0), mid.1 + n.1 * s * (t / 2.0 + 5.0))).unwrap_or_else(|| "OUT".into()))
                .collect();
            if side[0] == side[1] {
                notes.push(format!("DOOR_SAME_ROOM {} {:?} ({}): skipped", global_id(*g), d.mark, side[0]));
                continue;
            }
            let (ra, rb) = (round(*a), round(*b));
            verts.insert(vid(ra), [ra.0, ra.1]);
            verts.insert(vid(rb), [rb.0, rb.1]);
            let mut did = sid(*g);
            while !used.insert(did.clone()) {
                did.push('_');
            }
            let rooms = if side[0] == "OUT" { vec![side[1].clone(), side[0].clone()] } else { side.clone() };
            let height = m.opening_dims(e).map(|x| x.height).unwrap_or(2100.0);
            let mut rec = json!({"id": did, "a": vid(ra), "b": vid(rb), "height": height.round() as i64, "rooms": rooms});
            if !d.mark.is_empty() {
                rec["name"] = json!(d.mark.chars().take(120).collect::<String>());
            }
            if let Some(cw) = param(&d.params, &["clearwidth", "clear_width"]).and_then(Value::as_f64).filter(|x| *x > 0.0) {
                rec["clear_width_mm"] = json!(cw.round() as i64);
            }
            if side.iter().any(|s| s == "OUT") {
                let fire = param(&d.params, &["fireexit"]).and_then(truthy).unwrap_or(false);
                if o.exits == Exits::Exterior || fire {
                    rec["exit"] = json!({"kind": "public_way"});
                }
            }
            ids["doors"][&did] = json!(global_id(*g));
            doors_out.push(rec);
        }
        // separators: open boundaries between the rooms on their two sides
        let mut virt: BTreeSet<(String, String)> = BTreeSet::new();
        for (a, b) in m.separators(*lg) {
            let d = b - a;
            let len = d.length();
            if len <= 1.0 {
                continue;
            }
            let mid = P2((a.0 + b.0) / 2.0, (a.1 + b.1) / 2.0);
            let n = P2(-d.1 / len, d.0 / len);
            if let (Some(x), Some(y)) = (face_at(P2(mid.0 + n.0 * 5.0, mid.1 + n.1 * 5.0)), face_at(P2(mid.0 - n.0 * 5.0, mid.1 - n.1 * 5.0)))
                && x != y
            {
                virt.insert((x.clone().min(y.clone()), x.max(y)));
            }
        }
        let mut sid_ = lname.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-').collect::<String>();
        if sid_.is_empty() {
            sid_ = format!("L{}", li + 1);
        }
        while !used.insert(sid_.clone()) {
            sid_.push('_');
        }
        ids["storeys"][&sid_] = json!(global_id(*lg));
        let mut st = json!({"id": sid_, "z_mm": levels[li].2.round() as i64, "rooms": rooms_out, "doors": doors_out});
        if !virt.is_empty() {
            st["virtual"] = json!(virt.into_iter().map(|(a, b)| json!([a, b])).collect::<Vec<_>>());
        }
        storeys.push(st);
        enclosures.push(encl);
    }
    // contiguous floor-to-floor heights
    let n = storeys.len();
    for k in 0..n {
        let z = storeys[k]["z_mm"].as_i64().unwrap_or(0);
        let next = if k + 1 < n { storeys[k + 1]["z_mm"].as_i64().unwrap_or(z) } else { z + o.top_height_mm };
        storeys[k]["height_mm"] = json!((next - z).max(1));
    }
    // stairs: exit enclosures stacked on consecutive storeys; the width of the stairs standing in the lower one
    let flights: Vec<(Guid, P2, f64)> = m
        .elements
        .iter()
        .filter_map(|(_, e)| match e {
            Element::Stair(s) => {
                let dir = P2(s.angle.cos(), s.angle.sin());
                let p = P2(s.start.0 + dir.0 * s.tread.max(250.0), s.start.1 + dir.1 * s.tread.max(250.0));
                Some((s.level, p, s.width))
            }
            _ => None,
        })
        .collect();
    let mut stairs: Vec<Value> = Vec::new();
    let mut widths_used = false;
    for k in 0..enclosures.len().saturating_sub(1) {
        for (ra, fa, pa) in &enclosures[k] {
            for (rb, fb, pb) in &enclosures[k + 1] {
                if !(geom::contains(fb, *pa) || geom::contains(fa, *pb)) {
                    continue;
                }
                let mut stid = format!("ST_{ra}_{rb}");
                while !used.insert(stid.clone()) {
                    stid.push('_');
                }
                let mut rec = json!({"id": stid, "rooms": [ra, rb], "entries": [[pa.0.round() as i64, pa.1.round() as i64], [pb.0.round() as i64, pb.1.round() as i64]]});
                let lg = levels[k].0;
                let w = flights.iter().filter(|(l, p, _)| m.same(*l, lg) && geom::contains(fa, *p)).map(|f| f.2).fold(f64::INFINITY, f64::min);
                if w.is_finite() && w > 0.0 {
                    rec["clear_width_mm"] = json!(w.round() as i64);
                    widths_used = true;
                }
                ids["stairs"][&stid] = Value::Null;
                stairs.push(rec);
            }
        }
    }
    if !stairs.is_empty() {
        notes.push("STAIRS_INFERRED exit enclosures on consecutive storeys are joined by a stair with a default 7/11 flight length".into());
    }
    if widths_used {
        notes.push("STAIR_WIDTH the stair's width is taken as its clear width (handrail projections are not deducted)".into());
    }
    let mut doc = json!({"schema": "building/1", "vertices": verts, "storeys": storeys});
    if !stairs.is_empty() {
        doc["stairs"] = json!(stairs);
    }
    if o.code {
        doc["code"] = json!({"standard": "IBC2021", "limits": {"min_exit_door_clear_width_mm": 813}});
        match o.sprinklered {
            Some(s) => doc["code"]["sprinklered"] = json!(s),
            None => notes.push("SPRINKLERS_UNKNOWN say sprinklered or not; until then a verdict passes only within the unsprinklered limit and fails only beyond the sprinklered one".into()),
        }
    }
    if o.clearance_mm > 0 {
        doc["egress"] = json!({"clearance_mm": o.clearance_mm});
    }
    if o.certificates {
        doc["certificates"] = json!(true);
    }
    Ok(Compiled { building: doc, map: json!({"source": "bimcraft", "ids": ids, "notes": notes}) })
}

/// The kernel's verdict on a compiled model.
pub fn check(c: &Compiled) -> Result<Value, String> {
    strata_kernel::compile(&c.building, false)
}

/// The revision gate between two checked revisions (the kernel's outputs).
#[derive(Clone, Debug)]
pub struct Gate {
    pub blocked: bool,
    pub blocked_codes: Vec<String>,
    pub advisory_codes: Vec<String>,
    pub report: Value,
}

pub fn gate(before: &Value, after: &Value) -> Result<Gate, String> {
    let r = strata_kernel::diff(before, after)?;
    let codes = |k: &str| r[k].as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_string)).collect()).unwrap_or_default();
    Ok(Gate { blocked: r["issue_gate_blocked"].as_bool().unwrap_or(false), blocked_codes: codes("blocked_codes"), advisory_codes: codes("advisory_codes"), report: r })
}

/// Compiles and checks two models and gates the change between them.
pub fn gate_models(before: &Model, after: &Model, o: &Options) -> Result<(Gate, Value), String> {
    let a = check(&compile(before, o)?)?;
    let b = check(&compile(after, o)?)?;
    Ok((gate(&a, &b)?, b))
}

/// Options from `STRATA_GATE` (`sprinklered`, `unsprinklered`, or `on` / `1` for unknown sprinklers), or `None` when unset or
/// `off`: how an app decides whether to register [`central_gate`].
pub fn options_from_env() -> Option<Options> {
    let v = std::env::var("STRATA_GATE").ok()?.trim().to_lowercase();
    let sprinklered = match v.as_str() {
        "" | "0" | "off" | "no" => return None,
        "sprinklered" => Some(true),
        "unsprinklered" => Some(false),
        _ => None,
    };
    Some(Options { sprinklered, ..Options::default() })
}

/// Central's commit gate ([`bimcraft_core::central::Gate`]): the head and the batch's result are compiled and checked, and the
/// change is refused when Strata's revision gate blocks it. A head the kernel can't check holds no proof to lose, so a change
/// from it is let through (and checked from then on); a change that makes a checkable model uncheckable is refused.
pub fn central_gate(o: Options) -> bimcraft_core::central::Gate {
    std::sync::Arc::new(move |head: &Model, after_m: &Model| {
        let before = compile(head, &o).and_then(|c| check(&c));
        let after = compile(after_m, &o).and_then(|c| check(&c));
        match (before, after) {
            (Err(_), _) => Ok(()),
            (Ok(_), Err(e)) => Err(format!("STRATA_UNCHECKABLE the change leaves a model the kernel can't check: {e}")),
            (Ok(a), Ok(b)) => {
                let g = gate(&a, &b)?;
                // a corridor or passageway narrowed below its clear width blocks too (the kernel can't see widths)
                let wa = compile(head, &o).map(|c| egress_widths(head, &c, &a)).unwrap_or_default();
                let wb = compile(after_m, &o).map(|c| egress_widths(after_m, &c, &b)).unwrap_or_default();
                let narrowed = width_regressions(&wa, &wb);
                if !g.blocked && narrowed.is_empty() {
                    return Ok(());
                }
                if !g.blocked {
                    return Err(format!("STRATA_GATE BLOCKED EGRESS_WIDTH [{}]", narrowed.join("; ")));
                }
                let flips: Vec<String> = g.report["ibc"]["flips"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .take(6)
                    .map(|f| format!("{} {} {}->{}", f["storey"].as_str().unwrap_or(""), f["predicate"].as_str().unwrap_or(""), f["before"].as_str().unwrap_or(""), f["after"].as_str().unwrap_or("")))
                    .collect();
                Err(format!("STRATA_GATE BLOCKED {} [{}]", g.blocked_codes.join(", "), flips.join("; ")))
            }
        }
    })
}

/// A short verdict for an agent: pass, the failing or undecided predicates per storey, and the compiler's notes.
pub fn summary(m: &Model, o: &Options) -> Result<Value, String> {
    let c = compile(m, o)?;
    let out = check(&c)?;
    let storeys: Vec<Value> = out["ibc"]["storeys"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|s| {
            let open: BTreeMap<String, Value> = s["predicates"]
                .as_object()
                .into_iter()
                .flatten()
                .filter(|(_, v)| matches!(v.as_str(), Some("fail" | "undecided")))
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect();
            json!({"storey": s["storey"], "open": open, "max_exit_access_travel_m": s["max_exit_access_travel_m"], "occupant_load": s["occupant_load"]})
        })
        .collect();
    let widths = egress_widths(m, &c, &out);
    let widths_ok = widths.iter().all(|w| w["verdict"] == "pass");
    Ok(json!({"pass": out["ibc"]["pass"].as_bool().unwrap_or(false) && widths_ok, "kernel_pass": out["ibc"]["pass"],
        "storeys": storeys, "egress_widths": widths, "warnings": out["ibc"]["warnings"], "notes": c.map["notes"]}))
}
