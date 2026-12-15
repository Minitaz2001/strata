//! `ibc/1`: IBC 2021 Chapter 10 exit semantics and egress metrics on top of the exact egress engine.
//!
//! Every distance here comes from `egress::building_egress_full` (exact visibility predicates,
//! correctly rounded segment lengths, `eps_bound_m`) run on a sub-problem with redefined sinks:
//!
//! - **exit access** (IBC 1017): per storey, rooms of the exit-access area only (exit enclosures
//!   and stairs excluded), sinks = doors into exit enclosures that discharge + exterior doors that
//!   discharge to a public way;
//! - **tenancy** (IBC 1016.2): each tenant's rooms are routed only through their own tenancy and
//!   untagged (common) rooms; a room that can only get out through another tenancy is flagged;
//! - **common path** (IBC 1006.2.1 / definition in 202): on the room graph with ONE node per
//!   distinct exit (stack or public-way door) and a super-sink, the rooms with two internally
//!   vertex-disjoint routes to two different exits are the 2-vertex-connected block of the sink
//!   (Menger; audited kernel S3K6b, ported iteratively). Common path is 0 in those rooms and, for
//!   every other room, the exact engine's travel to the nearest throat into such a room (or to an
//!   exit), i.e. multi-source Dijkstra from those sinks (audited kernel S3K7);
//! - **remoteness** (IBC 1007.1.1): exact integers, k^2 S^2 >= D^2 with k = 2, or 3 sprinklered
//!   (audited kernel S3K5, over per-exit point sets so the two ends of one door never count);
//! - **occupant load and capacity** (IBC 1004.5, 1005.3.1, 1005.3.2, 1005.5): exact rationals
//!   (audited kernel S3K10); decimal load factors are read as typed decimals, not binary floats.
//!
//! Code values are never assumed: travel / common-path / exit-count / door-width limits are
//! user inputs under `code.limits`. The only tabulated values used are cited in `interpretation`.

use crate::egress::{build_travel_certificate, building_egress_full, EgressOptions, EgressRoomInput, PortalInput};
use crate::num::Pt;
use serde_json::{json, Value as V};
use std::collections::{BTreeMap as Map, BTreeSet as Set, VecDeque};

type Res<T> = Result<T, String>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExitKind {
    PublicWay,
    Court,
    Yard,
    Roof,
}

impl ExitKind {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "public_way" => Some(Self::PublicWay),
            "court" => Some(Self::Court),
            "yard" => Some(Self::Yard),
            "roof" => Some(Self::Roof),
            _ => None,
        }
    }
    pub fn name(self) -> &'static str {
        match self {
            Self::PublicWay => "public_way",
            Self::Court => "court",
            Self::Yard => "yard",
            Self::Roof => "roof",
        }
    }
}

/// `"exit": {"kind": ..., "discharge_to_public_way": bool}` on a door to OUT.
#[derive(Clone, Debug)]
pub struct ExitTag {
    pub kind: ExitKind,
    /// public_way: always true; court / yard / roof: only when the user asserts a route to a public
    /// way (IBC 1028.5 egress court / safe dispersal area), reported as `asserted`
    pub discharge: bool,
}

#[derive(Clone, Debug, Default)]
pub struct RoomTags {
    pub exit_enclosure: bool,
    pub corridor: bool,
    pub occupancy: Option<String>,
    pub tenancy: Option<String>,
    pub occupiable: Option<bool>,
    /// m^2 per occupant as an exact rational (num, den)
    pub load_factor: Option<(i128, i128)>,
    /// IBC 2021 1007.1.1: interlocking / scissor stairs count as ONE exit stairway. Exit-enclosure rooms that
    /// share a scissor_group are joined into a single exit stack.
    pub scissor_group: Option<String>,
    /// rated exit passageway (IBC 1024): part of the exit, joined to the stair stack it serves
    pub exit_passageway: bool,
    /// exit-access room on the level of exit discharge that the designer asserts meets IBC 2021 1028.2 Exception 1/2
    pub exit_discharge_area: bool,
}

impl RoomTags {
    pub fn any(&self) -> bool {
        self.exit_enclosure
            || self.corridor
            || self.occupancy.is_some()
            || self.tenancy.is_some()
            || self.occupiable.is_some()
            || self.load_factor.is_some()
            || self.scissor_group.is_some()
            || self.exit_passageway
            || self.exit_discharge_area
    }
}

pub struct IbcRoom {
    pub storey: usize,
    pub tags: RoomTags,
    /// twice the exact area in mm^2
    pub area2: i128,
}

pub struct IbcDoor {
    pub id: String,
    pub a: Pt,
    pub b: Pt,
    pub room_a: usize,
    /// None = OUT
    pub room_b: Option<usize>,
    pub virtual_portal: bool,
    pub exit: Option<ExitTag>,
    pub clear_width_mm: Option<i64>,
}

pub struct IbcStair {
    pub room_a: usize,
    pub room_b: usize,
    pub clear_width_mm: Option<i64>,
}

#[derive(Clone, Debug, Default)]
pub struct Limits {
    pub travel_m: Option<f64>,
    pub common_path_m: Option<f64>,
    pub dead_end_m: Option<f64>,
    pub min_exits_per_storey: Option<usize>,
    /// per-storey overrides of `min_exits_per_storey` (e.g. a single-exit first storey, IBC 1006.3.4)
    pub min_exits_by_storey: Map<String, usize>,
    pub min_exit_door_clear_width_mm: Option<i64>,
}

#[derive(Clone, Debug)]
pub struct CodeSpec {
    pub standard: String,
    pub sprinklered: Option<bool>,
    pub limits: Limits,
    pub raw_limits: V,
    /// derive per-room limits from data/ibc2021.json where no explicit scalar limit is given (L0.9)
    pub tables: bool,
}

const IBC2021_DATA: &str = include_str!("../data/ibc2021.json");

/// The IBC 2021 tables (numbers + sources) as data; no code value is written in Rust (audit 2026-12-15).
pub struct Tables {
    v: V,
    groups: Vec<String>,
}

impl Tables {
    pub fn load() -> Res<Self> {
        let v: V = serde_json::from_str(IBC2021_DATA).map_err(|e| format!("CODE_DATA {e}"))?;
        let groups = v["groups"].as_array().ok_or("CODE_DATA groups")?.iter().filter_map(|g| g.as_str().map(String::from)).collect();
        Ok(Self { v, groups })
    }
    /// "R2" / "r-2" -> "R-2"; "A-3" -> "A"; None when the tables do not know the group
    pub fn group(&self, occ: &str) -> Option<String> {
        let u: String = occ.trim().to_uppercase().chars().filter(|c| !c.is_whitespace()).collect();
        let u = if u.len() >= 2 && u.as_bytes()[1].is_ascii_digit() { format!("{}-{}", &u[..1], &u[1..]) } else { u };
        if self.groups.iter().any(|g| *g == u) {
            return Some(u);
        }
        let head = u.split('-').next().unwrap_or("").to_string();
        self.groups.iter().any(|g| *g == head).then_some(head)
    }
    fn row(&self, key: &str, g: &str) -> Option<&V> {
        self.v[key]["rows"].as_array()?.iter().find(|r| r["groups"].as_array().map_or(false, |gs| gs.iter().any(|x| x == g)))
    }
    /// metres; a JSON null in the table ("not permitted") is -1 so nothing passes and everything fails
    fn m(v: &V) -> f64 {
        v.as_f64().map_or(-1.0, |x| x / 1000.0)
    }
    /// (pass limit, fail limit) for unknown sprinklers: pass under the unsprinklered, fail over the sprinklered value
    fn pair(unspr: f64, spr: f64, sprinklered: Option<bool>) -> (f64, f64) {
        match sprinklered {
            Some(true) => (spr, spr),
            Some(false) => (unspr, unspr),
            None => (unspr.min(spr), unspr.max(spr)),
        }
    }
    pub fn travel(&self, g: &str, sprinklered: Option<bool>) -> Option<(f64, f64)> {
        let r = self.row("travel", g)?;
        Some(Self::pair(Self::m(&r["unspr"]), Self::m(&r["spr"]), sprinklered))
    }
    pub fn common_path(&self, g: &str, sprinklered: Option<bool>, occupants: i128) -> Option<(f64, f64)> {
        let r = self.row("single_exit_space", g)?;
        let un = if occupants <= 30 { Self::m(&r["cp_unspr_le30"]) } else { Self::m(&r["cp_unspr_gt30"]) };
        Some(Self::pair(un, Self::m(&r["cp_spr"]), sprinklered))
    }
    pub fn dead_end(&self, g: &str, sprinklered: Option<bool>) -> (f64, f64) {
        let d = &self.v["dead_end"];
        let base = Self::m(&d["base"]);
        let spr = if d["sprinklered_groups"].as_array().map_or(false, |gs| gs.iter().any(|x| x == g)) { Self::m(&d["sprinklered"]) } else { base };
        Self::pair(base, spr, sprinklered)
    }
    /// Table 1006.2.1: may a space of this group and load have ONE exit or exit access doorway (common path checked
    /// separately against the same row)? (pass, possible)
    pub fn single_exit_space(&self, g: &str, occupants: i128, common_path_m: f64, sprinklered: Option<bool>) -> (bool, bool) {
        let Some(r) = self.row("single_exit_space", g) else { return (false, false) };
        if occupants > r["max_ol"].as_i64().unwrap_or(0) as i128 {
            return (false, false);
        }
        let (lo, hi) = self.common_path(g, sprinklered, occupants).unwrap();
        (common_path_m <= lo, common_path_m <= hi)
    }
    pub fn exits_by_load(&self, load: i128) -> usize {
        for row in self.v["exits_by_story_load"]["rows"].as_array().into_iter().flatten() {
            match row[0].as_i64() {
                Some(cap) if load <= cap as i128 => return row[1].as_u64().unwrap_or(2) as usize,
                None => return row[1].as_u64().unwrap_or(4) as usize,
                _ => {}
            }
        }
        2
    }
    /// Table 1006.3.4(1)/(2): may this story have a single exit? (pass, possible) over the sprinkler uncertainty
    pub fn single_exit_story(&self, story: i64, groups: &Set<String>, load: i128, units: usize, travel_m: f64, sprinklered: Option<bool>) -> (bool, bool) {
        if groups.is_empty() {
            return (false, false);
        }
        if groups.len() == 1 && groups.contains("R-2") && units > 0 {
            let r = &self.v["single_exit_story_r2"];
            let base = story >= 1
                && story <= r["max_story"].as_i64().unwrap_or(0)
                && units <= r["max_dwelling_units"].as_u64().unwrap_or(0) as usize
                && travel_m <= Self::m(&r["max_travel"]);
            let need_spr = r["requires_sprinklers"].as_bool().unwrap_or(true);
            return (base && (!need_spr || sprinklered == Some(true)), base && (!need_spr || sprinklered != Some(false)));
        }
        let ok = groups.iter().all(|g| {
            self.v["single_exit_story_other"]["rows"].as_array().into_iter().flatten().find(|row| {
                row["story"].as_i64() == Some(story) && row["groups"].as_array().map_or(false, |gs| gs.iter().any(|x| x == g.as_str()))
            }).map_or(false, |row| load <= row["max_ol"].as_i64().unwrap_or(0) as i128 && travel_m <= Self::m(&row["max_travel"]))
        });
        (ok, ok)
    }
}

/// three-valued room verdict against (pass, fail) limits: pass if the model's upper value is within the pass limit,
/// fail if the sound lower value exceeds the fail limit
fn verdict3(upper: Option<f64>, lower: Option<f64>, eps: f64, lim: Option<(f64, f64)>) -> &'static str {
    match (lim, upper) {
        (None, _) => "na",
        (Some(_), None) => "fail",
        (Some((p, f)), Some(u)) => {
            if u + eps <= p {
                "pass"
            } else if lower.map_or(u - eps, |l| l) > f {
                "fail"
            } else {
                "undecided"
            }
        }
    }
}

fn combine3(vs: &[&'static str]) -> &'static str {
    if vs.iter().any(|v| *v == "fail") {
        "fail"
    } else if vs.iter().any(|v| *v == "undecided") {
        "undecided"
    } else if vs.iter().any(|v| *v == "pass") {
        "pass"
    } else {
        "na"
    }
}

pub struct IbcInput<'a> {
    pub storey_ids: Vec<String>,
    /// storey floor elevations (mm), for the story number above grade plane (1006.3.4)
    pub storey_z: Vec<i64>,
    pub rooms: &'a [EgressRoomInput],
    pub meta: Vec<IbcRoom>,
    pub doors: Vec<IbcDoor>,
    pub stairs: Vec<IbcStair>,
    pub opts: EgressOptions,
    pub code: CodeSpec,
}

// ---------------------------------------------------------------------------------------------
// exact helpers
// ---------------------------------------------------------------------------------------------

/// Exact rational from a JSON number as the user typed it: the shortest round-trip decimal of the
/// parsed f64, re-read at 15 significant digits if the parser landed one ulp off. Returns
/// (num, den) with den a power of ten, or None if out of range or non-positive.
pub fn decimal_rational(x: f64) -> Option<(i128, i128)> {
    if !(x.is_finite() && x > 0.0 && x < 1e12) {
        return None;
    }
    let mut s = format!("{x}");
    let digits = s.chars().filter(|c| c.is_ascii_digit()).collect::<String>();
    if digits.trim_start_matches('0').len() > 15 {
        // f64 -> 15 significant digits, trailing zeros stripped
        let e = format!("{x:.14e}");
        let (m, exp) = e.split_once('e')?;
        let exp: i32 = exp.parse().ok()?;
        let m = m.replace('.', "");
        let mut num: i128 = m.parse().ok()?;
        let mut den: i128 = 1;
        let scale = 14 - exp;
        if scale >= 0 {
            den = 10i128.checked_pow(scale as u32)?;
        } else {
            num = num.checked_mul(10i128.checked_pow((-scale) as u32)?)?;
        }
        let g = gcd(num, den);
        return Some((num / g, den / g));
    }
    if !s.contains('.') {
        s.push_str(".0");
    }
    let (ip, fp) = s.split_once('.')?;
    if fp.len() > 18 {
        return None;
    }
    let den = 10i128.checked_pow(fp.len() as u32)?;
    let num = ip.parse::<i128>().ok()?.checked_mul(den)?.checked_add(fp.parse::<i128>().ok()?)?;
    let g = gcd(num, den);
    Some((num / g, den / g))
}

fn gcd(mut a: i128, mut b: i128) -> i128 {
    a = a.abs();
    b = b.abs();
    while b != 0 {
        let t = a % b;
        a = b;
        b = t;
    }
    a.max(1)
}

fn ceil_div(a: i128, b: i128) -> i128 {
    let q = a / b;
    if a % b != 0 && ((a > 0) == (b > 0)) { q + 1 } else { q }
}

/// Occupants of a room: ceil(area_m2 / factor) exactly, area_m2 = area2 / 2e6, factor = n / d.
pub fn occupants(area2: i128, factor: (i128, i128)) -> i128 {
    ceil_div(area2 * factor.1, 2_000_000 * factor.0)
}

/// Nodes sharing a biconnected block of >= 2 edges with `s`: exactly the nodes with two internally
/// vertex-disjoint paths to `s` (Menger). Multigraph (parallel edges form 2-edge cycles).
/// Iterative port of audited kernel S3K6b `two_way_rooms` (the Python drafts and reference are
/// recursive and kill CPython 3.10 at ~2,500 nodes of depth).
pub fn two_way_nodes(n: usize, edges: &[(usize, usize)], s: usize) -> Vec<bool> {
    let mut adj: Vec<Vec<(usize, usize)>> = vec![Vec::new(); n];
    for (eid, &(u, v)) in edges.iter().enumerate() {
        adj[u].push((v, eid));
        adj[v].push((u, eid));
    }
    const NIL: usize = usize::MAX;
    let mut disc = vec![NIL; n];
    let mut low = vec![0usize; n];
    let mut out = vec![false; n];
    let mut estack: Vec<usize> = Vec::new();
    let mut stack: Vec<(usize, usize, usize)> = vec![(s, NIL, 0)];
    disc[s] = 0;
    low[s] = 0;
    let mut t = 1usize;
    while let Some(&(u, pe, i)) = stack.last() {
        if i < adj[u].len() {
            stack.last_mut().unwrap().2 += 1;
            let (v, eid) = adj[u][i];
            if eid == pe {
                continue;
            }
            if disc[v] == NIL {
                estack.push(eid);
                disc[v] = t;
                low[v] = t;
                t += 1;
                stack.push((v, eid, 0));
            } else if disc[v] < disc[u] {
                estack.push(eid);
                low[u] = low[u].min(disc[v]);
            }
        } else {
            stack.pop();
            if let Some(&(p, _, _)) = stack.last() {
                low[p] = low[p].min(low[u]);
                if low[u] >= disc[p] {
                    let mut comp = Vec::new();
                    while let Some(e) = estack.pop() {
                        comp.push(e);
                        if e == pe {
                            break;
                        }
                    }
                    if comp.len() >= 2 {
                        let verts: Set<usize> = comp.iter().flat_map(|&e| [edges[e].0, edges[e].1]).collect();
                        if verts.contains(&s) {
                            for v in verts {
                                if v != s {
                                    out[v] = true;
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    out
}

/// Exact IBC 1007.1.1 remoteness over per-exit point sets (audited kernel S3K5, generalised so two
/// points of the SAME exit never count as a separation): returns (ok, S^2, D^2) with
/// S^2 = max squared distance between points of different exits, D^2 = max squared distance between
/// two points of the area served, ok iff >= 2 exits and k^2 S^2 >= D^2.
/// true iff some edge of ring a and some edge of ring b are collinear and overlap in a segment of positive length
pub fn rings_share_wall(a: &[Pt], b: &[Pt]) -> bool {
    let cr = |o: Pt, p: Pt, q: Pt| -> i128 { (p[0] - o[0]) as i128 * (q[1] - o[1]) as i128 - (p[1] - o[1]) as i128 * (q[0] - o[0]) as i128 };
    for i in 0..a.len() {
        let (p, q) = (a[i], a[(i + 1) % a.len()]);
        let (dx, dy) = ((q[0] - p[0]) as i128, (q[1] - p[1]) as i128);
        let len2 = dx * dx + dy * dy;
        if len2 == 0 {
            continue;
        }
        for j in 0..b.len() {
            let (u, v) = (b[j], b[(j + 1) % b.len()]);
            if cr(p, q, u) != 0 || cr(p, q, v) != 0 {
                continue;
            }
            let t = |x: Pt| (x[0] - p[0]) as i128 * dx + (x[1] - p[1]) as i128 * dy;
            let (tu, tv) = (t(u), t(v));
            let (lo, hi) = (tu.min(tv).max(0), tu.max(tv).min(len2));
            if hi > lo {
                return true;
            }
        }
    }
    false
}

/// How an exit-stair stack reaches the outside (IBC 2021 1028.2), best class first.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Discharge {
    /// through exit enclosures / exit passageways only, to an asserted exit door
    Direct,
    /// through exit-access rooms on the level of exit discharge, all tagged `exit_discharge_area` (1028.2 Exc. 1/2 asserted)
    ExceptionAsserted,
    /// through exit-access rooms on the level of exit discharge, exception conditions not asserted
    Exception,
    /// only through exterior doors with no `exit` tag
    Untyped,
    None,
}

impl Discharge {
    pub fn name(self) -> &'static str {
        match self {
            Self::Direct => "direct",
            Self::ExceptionAsserted => "exception_asserted",
            Self::Exception => "exception",
            Self::Untyped => "untyped",
            Self::None => "none",
        }
    }
}

/// Room role for discharge: 0 enclosure/passageway, 1 discharge area, 2 other exit access.
/// `doors`: interior (a, b); `stairs`: (a, b); `exterior`: (room, asserted_exit). A stack never reaches the outside by
/// crossing exit-access rooms of another storey (audit 2026-12-15 e2e #1): exit-access rooms are entered only on the
/// storey of the exterior door, through doors, and never left again for an enclosure.
pub fn discharge_class(
    role: &[u8],
    storey: &[usize],
    doors: &[(usize, usize)],
    stairs: &[(usize, usize)],
    exterior: &[(usize, bool)],
    stacks: &[Vec<usize>],
) -> Vec<Discharge> {
    let n = role.len();
    let enc = |r: usize| role[r] == 0;
    let mut adj: Vec<Vec<(usize, bool)>> = vec![Vec::new(); n];
    for &(a, b) in doors {
        adj[a].push((b, true));
        adj[b].push((a, true));
    }
    for &(a, b) in stairs {
        adj[a].push((b, false));
        adj[b].push((a, false));
    }
    let enc_reach = |seeds: &mut dyn Iterator<Item = usize>| -> Vec<bool> {
        let mut seen = vec![false; n];
        let mut q: VecDeque<usize> = VecDeque::new();
        for s in seeds {
            if enc(s) && !seen[s] {
                seen[s] = true;
                q.push_back(s);
            }
        }
        while let Some(u) = q.pop_front() {
            for &(v, _) in &adj[u] {
                if enc(v) && !seen[v] {
                    seen[v] = true;
                    q.push_back(v);
                }
            }
        }
        seen
    };
    let via_area = |untyped_ok: bool, asserted_only: bool| -> Vec<bool> {
        let ok = |r: usize| !enc(r) && (!asserted_only || role[r] == 1);
        let mut region = vec![false; n];
        let mut q: VecDeque<usize> = VecDeque::new();
        for &(r, asserted) in exterior {
            if (asserted || untyped_ok) && ok(r) && !region[r] {
                region[r] = true;
                q.push_back(r);
            }
        }
        while let Some(u) = q.pop_front() {
            for &(v, is_door) in &adj[u] {
                if is_door && ok(v) && !region[v] && storey[v] == storey[u] {
                    region[v] = true;
                    q.push_back(v);
                }
            }
        }
        let mut gates: Vec<usize> = Vec::new();
        for u in 0..n {
            if region[u] {
                gates.extend(adj[u].iter().filter(|&&(v, d)| d && enc(v)).map(|&(v, _)| v));
            }
        }
        enc_reach(&mut gates.into_iter())
    };
    let direct = enc_reach(&mut exterior.iter().filter(|e| e.1).map(|e| e.0));
    let exc_a = via_area(false, true);
    let exc = via_area(false, false);
    let un_d = enc_reach(&mut exterior.iter().map(|e| e.0));
    let un_e = via_area(true, false);
    stacks
        .iter()
        .map(|st| {
            let hit = |m: &[bool]| st.iter().any(|&r| m[r]);
            if hit(&direct) {
                Discharge::Direct
            } else if hit(&exc_a) {
                Discharge::ExceptionAsserted
            } else if hit(&exc) {
                Discharge::Exception
            } else if hit(&un_d) || hit(&un_e) {
                Discharge::Untyped
            } else {
                Discharge::None
            }
        })
        .collect()
}

pub fn remoteness(area_pts: &[Pt], exits: &[Vec<Pt>], k: i128) -> (bool, i128, i128) {
    let d2 = |a: Pt, b: Pt| -> i128 {
        let (dx, dy) = ((a[0] - b[0]) as i128, (a[1] - b[1]) as i128);
        dx * dx + dy * dy
    };
    let mut dmax = 0i128;
    for i in 0..area_pts.len() {
        for j in (i + 1)..area_pts.len() {
            dmax = dmax.max(d2(area_pts[i], area_pts[j]));
        }
    }
    let mut smax = 0i128;
    for i in 0..exits.len() {
        for j in (i + 1)..exits.len() {
            for &a in &exits[i] {
                for &b in &exits[j] {
                    smax = smax.max(d2(a, b));
                }
            }
        }
    }
    (exits.len() >= 2 && k * k * smax >= dmax, smax, dmax)
}

/// Three-valued limit check of an f64 travel with its rounding bound: pass iff value + eps <= limit,
/// fail iff value - eps > limit, else undecided (within rounding of the limit).
// ---------------------------------------------------------------------------------------------
// sub-problem runner
// ---------------------------------------------------------------------------------------------

struct Portal {
    id: String,
    a: Pt,
    b: Pt,
    room_a: usize,
    /// Some(room) = crossing to that room; None = sink
    room_b: Option<usize>,
    virtual_portal: bool,
    /// exit id when this portal is an exit (sink) of the sub-problem
    exit: Option<String>,
}

struct RoomResult {
    travel: Option<f64>,
    /// sound lower bound on TRUE travel from the worst point (metres), see egress::relaxed_lower_bounds
    lb: Option<f64>,
    worst: V,
    path: V,
    exit: Option<String>,
}

struct SubRun {
    by_room: Map<usize, RoomResult>,
    eps: f64,
    cert: Option<V>,
}

fn run_sub(inp: &IbcInput, rooms: &[usize], sources: &Set<usize>, portals: &[Portal], emit_cert: bool) -> Res<SubRun> {
    if rooms.is_empty() {
        return Ok(SubRun { by_room: Map::new(), eps: 0.0, cert: None });
    }
    let local: Map<usize, usize> = rooms.iter().enumerate().map(|(i, &g)| (g, i)).collect();
    let er: Vec<EgressRoomInput> = rooms
        .iter()
        .map(|&g| {
            let r = &inp.rooms[g];
            EgressRoomInput {
                id: r.id.clone(),
                storey: r.storey.clone(),
                region: r.region.clone(),
                sources: if sources.contains(&g) { r.sources.clone() } else { Some(Vec::new()) },
            }
        })
        .collect();
    let mut pi: Vec<PortalInput> = Vec::new();
    let mut exit_of: Vec<Option<String>> = Vec::new();
    for p in portals {
        let (Some(&la), lb) = (local.get(&p.room_a), p.room_b.map(|b| local.get(&b).copied())) else { continue };
        let lb = match lb {
            None => None,
            Some(Some(b)) => Some(b),
            Some(None) => continue, // far room not in this sub-problem and not a sink
        };
        pi.push(PortalInput { id: p.id.clone(), a: p.a, b: p.b, room_a: la, room_b: lb, virtual_portal: p.virtual_portal });
        exit_of.push(p.exit.clone());
    }
    let run = building_egress_full(&er, &pi, &[], &inp.opts)?;
    let eps = run.json["eps_bound_m"].as_f64().unwrap_or(0.0);
    let rlb = crate::egress::relaxed_lower_bounds(&er, &pi, &[], crate::egress::LB_PITCH_MM)?;
    let mut by_room = Map::new();
    for (li, &g) in rooms.iter().enumerate() {
        if !sources.contains(&g) {
            continue;
        }
        let rj = &run.json["rooms"][li];
        by_room.insert(
            g,
            RoomResult {
                travel: rj["travel_m"].as_f64(),
                lb: run.worst[li].and_then(|w| rlb.at(li, w.0)).map(|v| v as f64 / 2_000_000.0),
                worst: rj["worst_source"].clone(),
                path: rj["path"].clone(),
                exit: run.exit_portal[li].and_then(|k| exit_of[k].clone()),
            },
        );
    }
    let cert = if emit_cert {
        Some(build_travel_certificate(&run, &er, &[], &pi, inp.opts.clearance_mm)?)
    } else {
        None
    };
    Ok(SubRun { by_room, eps, cert })
}

// ---------------------------------------------------------------------------------------------
// analysis
// ---------------------------------------------------------------------------------------------

pub fn analyze(inp: &IbcInput) -> Res<V> {
    Ok(analyze_with_certs(inp, false)?.0)
}

pub fn analyze_with_certs(inp: &IbcInput, emit_certs: bool) -> Res<(V, Vec<V>)> {
    let mut exit_access_certs: Vec<V> = Vec::new();
    let nr = inp.rooms.len();
    let ns = inp.storey_ids.len();
    // exit enclosures and exit passageways are both part of an exit (never exit access)
    let enc = |r: usize| inp.meta[r].tags.exit_enclosure || inp.meta[r].tags.exit_passageway;
    let stair_enc = |r: usize| inp.meta[r].tags.exit_enclosure && !inp.meta[r].tags.exit_passageway;
    let occupiable = |r: usize| !enc(r) && inp.meta[r].tags.occupiable != Some(false);
    let mut warnings: Vec<String> = Vec::new();

    // ---- exit enclosure stacks: enclosure rooms joined by stairs or by doors between enclosures
    let mut parent: Vec<usize> = (0..nr).collect();
    fn root(p: &mut [usize], mut x: usize) -> usize {
        while p[x] != x {
            p[x] = p[p[x]];
            x = p[x];
        }
        x
    }
    let join = |a: usize, b: usize, p: &mut Vec<usize>| {
        let (x, y) = (root(p, a), root(p, b));
        if x != y {
            p[x.max(y)] = x.min(y);
        }
    };
    for st in &inp.stairs {
        if stair_enc(st.room_a) && stair_enc(st.room_b) {
            join(st.room_a, st.room_b, &mut parent);
        }
        if enc(st.room_a) != enc(st.room_b) {
            warnings.push(format!(
                "stair between {} and {} joins an exit enclosure to a non-enclosure room",
                inp.rooms[st.room_a].id, inp.rooms[st.room_b].id
            ));
        }
    }
    // an exit passageway is part of the exit but never joins two stairs into one exit
    for d in &inp.doors {
        if let Some(b) = d.room_b {
            if stair_enc(d.room_a) && stair_enc(b) {
                join(d.room_a, b, &mut parent);
            }
        }
    }
    // IBC 1007.1.1 scissor / interlocking stairs: one exit stairway
    let mut scissor: Map<String, usize> = Map::new();
    for r in 0..nr {
        if let Some(g) = &inp.meta[r].tags.scissor_group {
            if !enc(r) {
                warnings.push(format!("SCISSOR_GROUP_ON_NON_ENCLOSURE room {} scissor_group={g} (ignored: only exit_enclosure rooms form exit stairways)", inp.rooms[r].id));
                continue;
            }
            match scissor.get(g) {
                Some(&r0) => join(r0, r, &mut parent),
                None => {
                    scissor.insert(g.clone(), r);
                }
            }
        }
    }
    let mut stacks: Map<usize, Vec<usize>> = Map::new();
    for r in 0..nr {
        if enc(r) {
            stacks.entry(root(&mut parent, r)).or_default().push(r);
        }
    }
    // enclosures of DIFFERENT stacks sharing a wall on one storey are a likely scissor pair (warn; IBC 1007.1.1)
    {
        // stair enclosures only: an exit passageway beside a stair is not a scissor pair (e2e #12)
        let roots: Vec<(usize, usize)> = (0..nr).filter(|&r| stair_enc(r)).map(|r| (r, root(&mut parent, r))).collect();
        for i in 0..roots.len() {
            for j in i + 1..roots.len() {
                let ((ra, sa), (rb, sb)) = (roots[i], roots[j]);
                if sa != sb && inp.rooms[ra].storey == inp.rooms[rb].storey && rings_share_wall(&inp.rooms[ra].region.outer, &inp.rooms[rb].region.outer) {
                    warnings.push(format!(
                        "POSSIBLE_SCISSOR_PAIR {} {} (exit enclosures of separate stacks share a wall; if these are interlocking/scissor stairs tag both with the same scissor_group, IBC 2021 1007.1.1 counts them as one exit)",
                        inp.rooms[ra].id, inp.rooms[rb].id
                    ));
                }
            }
        }
    }
    let stack_name = |rt: usize, stacks: &Map<usize, Vec<usize>>| -> String {
        let first = stacks[&rt].iter().map(|&r| inp.rooms[r].id.as_str()).min().unwrap_or("?");
        format!("ENC:{first}")
    };

    // ---- discharge (IBC 2021 1028): how each stack reaches the outside; exit-access rooms only on the level of exit
    // discharge, never another storey's (audit 2026-12-15 e2e #1)
    let mut untyped: Vec<String> = Vec::new();
    let role: Vec<u8> = (0..nr).map(|r| if enc(r) { 0 } else if inp.meta[r].tags.exit_discharge_area { 1 } else { 2 }).collect();
    let rstorey: Vec<usize> = (0..nr).map(|r| inp.meta[r].storey).collect();
    let mut idoors: Vec<(usize, usize)> = Vec::new();
    let mut exterior: Vec<(usize, bool)> = Vec::new();
    for d in &inp.doors {
        match d.room_b {
            Some(b) => idoors.push((d.room_a, b)),
            None => match &d.exit {
                Some(t) if t.discharge => exterior.push((d.room_a, true)),
                Some(_) => {}
                None => {
                    untyped.push(d.id.clone());
                    exterior.push((d.room_a, false));
                }
            },
        }
    }
    let istairs: Vec<(usize, usize)> = inp.stairs.iter().map(|st| (st.room_a, st.room_b)).collect();
    if !untyped.is_empty() {
        warnings.push(format!(
            "UNTYPED_EXTERIOR_DOOR {} exterior door(s) carry no `exit` tag: they count only as POSSIBLE exits (exits can be undecided, never pass on them): {}",
            untyped.len(),
            untyped.join(", ")
        ));
    }
    let stack_roots: Vec<usize> = stacks.keys().copied().collect();
    let stack_rooms: Vec<Vec<usize>> = stack_roots.iter().map(|rt| stacks[rt].clone()).collect();
    // `blocked` rooms are the exit access of the storey being solved: a stair that reaches the outside only through
    // them is not an exit FOR that storey
    let classify = |blocked: &dyn Fn(usize) -> bool| -> Map<usize, Discharge> {
        let role_k: Vec<u8> = (0..nr).map(|r| if role[r] != 0 && blocked(r) { 3 } else { role[r] }).collect();
        let ext_k: Vec<(usize, bool)> = exterior.iter().copied().filter(|&(r, _)| role_k[r] != 3).collect();
        let doors_k: Vec<(usize, usize)> = idoors.iter().copied().filter(|&(a, b)| role_k[a] != 3 && role_k[b] != 3).collect();
        let cls = discharge_class(&role_k, &rstorey, &doors_k, &istairs, &ext_k, &stack_rooms);
        stack_roots.iter().copied().zip(cls).collect()
    };
    let global_class = classify(&|_| false);
    // the rooms a stack's discharge runs through: its exit components (enclosures, passageways) and, for an exception
    // discharge, the exit-access rooms on the level of exit discharge it crosses (never the solved storey's own)
    let route_rooms = |rt: usize, blocked: &dyn Fn(usize) -> bool, via_area: bool| -> Vec<usize> {
        let mut seen = vec![false; nr];
        let mut q: VecDeque<usize> = stacks[&rt].iter().copied().collect();
        for &r in &q {
            seen[r] = true;
        }
        while let Some(u) = q.pop_front() {
            for d in &inp.doors {
                let Some(b) = d.room_b else { continue };
                let v = if d.room_a == u { b } else if b == u { d.room_a } else { continue };
                // a direct discharge stays inside exit components; only an exception discharge crosses exit access
                let ok = if enc(v) { !blocked(v) } else { via_area && !blocked(v) && (enc(u) || inp.meta[v].storey == inp.meta[u].storey) };
                if ok && !seen[v] {
                    seen[v] = true;
                    q.push_back(v);
                }
            }
            if enc(u) {
                for st in &inp.stairs {
                    let v = if st.room_a == u { st.room_b } else if st.room_b == u { st.room_a } else { continue };
                    if enc(v) && !seen[v] {
                        seen[v] = true;
                        q.push_back(v);
                    }
                }
            }
        }
        (0..nr).filter(|&r| seen[r]).collect()
    };
    let stacks_json: Vec<V> = stacks
        .iter()
        .map(|(&rt, rs)| {
            json!({
                "id": stack_name(rt, &stacks),
                "rooms": rs.iter().map(|&r| inp.rooms[r].id.clone()).collect::<Vec<_>>(),
                "discharges_to_public_way": global_class[&rt] != Discharge::None,
                "discharge": global_class[&rt].name(),
            })
        })
        .collect();
    for (&rt, &c) in &global_class {
        match c {
            Discharge::Exception => warnings.push(format!(
                "DISCHARGE_THROUGH_EXIT_ACCESS {} reaches a public way only through exit-access rooms on the level of exit discharge: IBC 2021 1028.2 Exceptions 1/2 allow that for at most half of the required exits and only under their conditions; tag those rooms exit_discharge_area to assert the conditions, or give the stair its own discharge or an exit_passageway",
                stack_name(rt, &stacks)
            )),
            Discharge::None => warnings.push(format!("STACK_NO_DISCHARGE {} reaches no public way through exit components", stack_name(rt, &stacks))),
            _ => {}
        }
    }

    let sprinklered = inp.code.sprinklered;
    let tables: Option<Tables> = if inp.code.tables { Some(Tables::load()?) } else { None };
    if sprinklered.is_none() {
        warnings.push("code.sprinklered not given: remoteness uses the unsprinklered 1/2-diagonal rule (IBC 2021 1007.1.1)".into());
    }
    let k_rem: i128 = if sprinklered == Some(true) { 3 } else { 2 };
    let lim = &inp.code.limits;

    let mut storeys_json = Vec::new();
    let mut rooms_json = Vec::new();
    let mut failing: Set<&'static str> = Set::new();
    let mut no_factor: Vec<String> = Vec::new();

    for k in 0..ns {
        let on_k: Vec<usize> = (0..nr).filter(|&r| inp.meta[r].storey == k).collect();
        let area: Vec<usize> = on_k.iter().copied().filter(|&r| !enc(r)).collect();
        let in_area: Set<usize> = area.iter().copied().collect();
        // stacks that are exits for storey k: reach a public way without re-entering storey k's
        // exit-access area (a stair that discharges back into this storey's lobby is not an exit here)
        let class_k = classify(&|r| in_area.contains(&r));
        let mut exit_class: Map<String, Discharge> = Map::new();

        // ---- portals of storey k's exit-access problem
        let mut internal: Vec<Portal> = Vec::new();
        let mut exits: Vec<Portal> = Vec::new();
        let mut non_exit_ext: Vec<V> = Vec::new();
        let mut non_dis_enc: Vec<V> = Vec::new();
        for d in &inp.doors {
            let (ra, rb) = (d.room_a, d.room_b);
            let a_in = in_area.contains(&ra);
            let b_in = rb.map_or(false, |b| in_area.contains(&b));
            let mk = |from: usize, to: Option<usize>, exit: Option<String>| Portal {
                id: d.id.clone(),
                a: d.a,
                b: d.b,
                room_a: from,
                room_b: to,
                virtual_portal: d.virtual_portal,
                exit,
            };
            match (a_in, rb, b_in) {
                (true, Some(_), true) => internal.push(mk(ra, rb, None)),
                (true, None, _) => {
                    let dis = d.exit.as_ref().map_or(true, |t| t.discharge);
                    if dis {
                        exit_class.insert(format!("PW:{}", d.id), if d.exit.is_some() { Discharge::Direct } else { Discharge::Untyped });
                        exits.push(mk(ra, None, Some(format!("PW:{}", d.id))));
                    } else {
                        non_exit_ext.push(json!({"door": d.id, "kind": d.exit.as_ref().map(|t| t.kind.name())}));
                    }
                }
                (a, Some(b), bb) if a != bb => {
                    let (from, other) = if a { (ra, b) } else { (b, ra) };
                    if enc(other) {
                        let rt = root(&mut parent, other);
                        if class_k[&rt] != Discharge::None {
                            exit_class.insert(stack_name(rt, &stacks), class_k[&rt]);
                            exits.push(mk(from, None, Some(stack_name(rt, &stacks))));
                        } else {
                            non_dis_enc.push(json!({
                                "door": d.id,
                                "enclosure": stack_name(rt, &stacks),
                                "reason": "the enclosure reaches a public way only through this storey's exit-access area, or not at all",
                            }));
                        }
                    }
                }
                _ => {}
            }
        }
        let exit_ids: Vec<String> = exits.iter().filter_map(|e| e.exit.clone()).collect::<Set<_>>().into_iter().collect();

        // ---- tenancy groups (None = common)
        let tenancies: Set<Option<String>> = area.iter().map(|&r| inp.meta[r].tags.tenancy.clone()).collect();
        let tagged = tenancies.iter().any(|t| t.is_some());
        let sources_all: Set<usize> = area.iter().copied().filter(|&r| occupiable(r)).collect();
        let mut travel: Map<usize, RoomResult> = Map::new();
        let mut cp: Map<usize, Option<f64>> = Map::new();
        let mut two_way: Map<usize, bool> = Map::new();
        let mut exits_acc: Map<usize, usize> = Map::new();
        let mut eps = 0.0f64;
        let mut max_de: Option<f64> = Some(0.0);
        let mut dead_end_pockets_json: Vec<V> = Vec::new();
        let mut storey_certs: Vec<V> = Vec::new();
        let has_corridors = area.iter().any(|&r| inp.meta[r].tags.corridor);
        let all_portals: Vec<&Portal> = internal.iter().chain(exits.iter()).collect();
        for g in &tenancies {
            let trav: Vec<usize> = area
                .iter()
                .copied()
                .filter(|&r| {
                    let t = &inp.meta[r].tags.tenancy;
                    t.is_none() || t == g
                })
                .collect();
            let tset: Set<usize> = trav.iter().copied().collect();
            let srcs: Set<usize> = trav.iter().copied().filter(|&r| sources_all.contains(&r) && &inp.meta[r].tags.tenancy == g).collect();
            let corr_g: Set<usize> = trav
                .iter()
                .copied()
                .filter(|&r| inp.meta[r].tags.corridor && &inp.meta[r].tags.tenancy == g)
                .collect();
            if srcs.is_empty() && corr_g.is_empty() {
                continue;
            }
            let ports: Vec<Portal> = all_portals
                .iter()
                .filter(|p| tset.contains(&p.room_a) && p.room_b.map_or(true, |b| tset.contains(&b)))
                .map(|p| Portal { id: p.id.clone(), a: p.a, b: p.b, room_a: p.room_a, room_b: p.room_b, virtual_portal: p.virtual_portal, exit: p.exit.clone() })
                .collect();
            // room graph of the group: rooms, one node per distinct exit, super-sink S
            let li: Map<usize, usize> = trav.iter().enumerate().map(|(i, &r)| (r, i)).collect();
            let gx: Map<&String, usize> = exit_ids.iter().enumerate().map(|(i, e)| (e, trav.len() + i)).collect();
            let s = trav.len() + exit_ids.len();
            let mut edges: Vec<(usize, usize)> = Vec::new();
            for p in &ports {
                match (&p.exit, p.room_b) {
                    (Some(e), _) => edges.push((li[&p.room_a], gx[e])),
                    (None, Some(b)) => edges.push((li[&p.room_a], li[&b])),
                    _ => {}
                }
            }
            for i in 0..exit_ids.len() {
                edges.push((trav.len() + i, s));
            }
            let tw = two_way_nodes(s + 1, &edges, s);
            if !srcs.is_empty() {
                let run = run_sub(inp, &trav, &srcs, &ports, emit_certs)?;
                if let Some(c) = run.cert {
                    storey_certs.push(c.clone());
                    exit_access_certs.push(json!({
                        "storey": inp.storey_ids[k],
                        "tenancy": g,
                        "certificate": c,
                    }));
                }
                eps = eps.max(run.eps);
                // distinct exits reachable per room (room nodes only between)
                let mut radj: Vec<Vec<usize>> = vec![Vec::new(); s];
                for &(u, v) in &edges {
                    if v < s {
                        radj[u].push(v);
                        radj[v].push(u);
                    }
                }
                let mut count = vec![0usize; trav.len()];
                for x in 0..exit_ids.len() {
                    let xn = trav.len() + x;
                    let mut seen = vec![false; s];
                    let mut q = VecDeque::new();
                    for &w in &radj[xn] {
                        if w < trav.len() && !seen[w] {
                            seen[w] = true;
                            q.push_back(w);
                        }
                    }
                    while let Some(u) = q.pop_front() {
                        count[u] += 1;
                        for &w in &radj[u] {
                            if w < trav.len() && !seen[w] {
                                seen[w] = true;
                                q.push_back(w);
                            }
                        }
                    }
                }
                // common path: sinks = throats into two-way rooms + exits, on the non-two-way rooms
                let not_tw: Vec<usize> = trav.iter().copied().filter(|&r| !tw[li[&r]]).collect();
                let ntw: Set<usize> = not_tw.iter().copied().collect();
                let cports: Vec<Portal> = ports
                    .iter()
                    .filter_map(|p| {
                        let a_n = ntw.contains(&p.room_a);
                        let b_n = p.room_b.map(|b| ntw.contains(&b));
                        let mk = |from: usize, to: Option<usize>, ex: Option<String>| Portal {
                            id: p.id.clone(),
                            a: p.a,
                            b: p.b,
                            room_a: from,
                            room_b: to,
                            virtual_portal: p.virtual_portal,
                            exit: ex,
                        };
                        match (a_n, b_n) {
                            (true, None) => Some(mk(p.room_a, None, p.exit.clone())),
                            (true, Some(true)) => Some(mk(p.room_a, p.room_b, None)),
                            (true, Some(false)) => Some(mk(p.room_a, None, Some("TWO_WAY".into()))),
                            (false, Some(true)) => Some(mk(p.room_b.unwrap(), None, Some("TWO_WAY".into()))),
                            _ => None,
                        }
                    })
                    .collect();
                let csrc: Set<usize> = srcs.iter().copied().filter(|r| ntw.contains(r)).collect();
                let crun = run_sub(inp, &not_tw, &csrc, &cports, false)?;
                eps = eps.max(crun.eps);
                for &r in &srcs {
                    let t = tw[li[&r]];
                    two_way.insert(r, t);
                    cp.insert(r, if t { Some(0.0) } else { crun.by_room.get(&r).and_then(|x| x.travel) });
                    let reach = run.by_room.get(&r).map_or(false, |x| x.travel.is_some());
                    exits_acc.insert(r, if reach { count[li[&r]] } else { 0 });
                }
                for (r, res) in run.by_room {
                    if srcs.contains(&r) {
                        travel.insert(r, res);
                    }
                }
            }
            // IBC 1020.5 dead-end corridor pockets (audited kernel S5K4)
            if !corr_g.is_empty() {
                    let dead_corr: Set<usize> = corr_g.iter().copied().filter(|&r| !tw[li[&r]]).collect();
                    if !dead_corr.is_empty() {
                        let mut g_adj: Map<Option<usize>, Vec<Option<usize>>> = Map::new();
                        for &r in &trav {
                            g_adj.insert(Some(r), Vec::new());
                        }
                        g_adj.insert(None, Vec::new());
                        for p in &ports {
                            let ra = Some(p.room_a);
                            let rb = p.room_b;
                            g_adj.entry(ra).or_default().push(rb);
                            g_adj.entry(rb).or_default().push(ra);
                        }
                        let mut seen_dc: Set<usize> = Set::new();
                        for &start in &dead_corr {
                            if seen_dc.contains(&start) {
                                continue;
                            }
                            let mut comp: Set<usize> = Set::new();
                            let mut q = VecDeque::from([start]);
                            seen_dc.insert(start);
                            while let Some(u) = q.pop_front() {
                                comp.insert(u);
                                for &nxt_opt in g_adj.get(&Some(u)).map(|v| v.as_slice()).unwrap_or(&[]) {
                                    if let Some(nxt) = nxt_opt {
                                        if dead_corr.contains(&nxt) && seen_dc.insert(nxt) {
                                            q.push_back(nxt);
                                        }
                                    }
                                }
                            }
                            // Nodes outside comp reaching (two_way | OUT) in G \ comp
                            let mut can_reach: Set<Option<usize>> = Set::from([None]);
                            let mut rq = VecDeque::from([None]);
                            for &r in &trav {
                                if tw[li[&r]] && !comp.contains(&r) && can_reach.insert(Some(r)) {
                                    rq.push_back(Some(r));
                                }
                            }
                            while let Some(u_opt) = rq.pop_front() {
                                for &nxt_opt in g_adj.get(&u_opt).map(|v| v.as_slice()).unwrap_or(&[]) {
                                    let blocked = nxt_opt.map_or(false, |v| comp.contains(&v));
                                    if !blocked && can_reach.insert(nxt_opt) {
                                        rq.push_back(nxt_opt);
                                    }
                                }
                            }
                            let mut entry_throats: Vec<(usize, &Portal)> = Vec::new();
                            for p in &ports {
                                let a_in = comp.contains(&p.room_a);
                                let b_in = p.room_b.map_or(false, |b| comp.contains(&b));
                                if a_in && !b_in && can_reach.contains(&p.room_b) {
                                    entry_throats.push((p.room_a, p));
                                } else if b_in && !a_in && can_reach.contains(&Some(p.room_a)) {
                                    entry_throats.push((p.room_b.unwrap(), p));
                                }
                            }
                            if entry_throats.is_empty() {
                                max_de = None;
                                dead_end_pockets_json.push(json!({
                                    "rooms": comp.iter().map(|&r| inp.rooms[r].id.clone()).collect::<Vec<_>>(),
                                    "entry_throats": [],
                                    "dead_end_m": V::Null,
                                }));
                            } else {
                                let comp_rooms: Vec<usize> = comp.iter().copied().collect();
                                let mut de_ports: Vec<Portal> = ports
                                    .iter()
                                    .filter(|p| comp.contains(&p.room_a) && p.room_b.map_or(false, |b| comp.contains(&b)))
                                    .map(|p| Portal {
                                        id: p.id.clone(),
                                        a: p.a,
                                        b: p.b,
                                        room_a: p.room_a,
                                        room_b: p.room_b,
                                        virtual_portal: p.virtual_portal,
                                        exit: None,
                                    })
                                    .collect();
                                let mut throats_json = Vec::new();
                                for &(from_r, p) in &entry_throats {
                                    let to_name = if p.room_a == from_r {
                                        p.room_b.map(|b| inp.rooms[b].id.clone())
                                    } else {
                                        Some(inp.rooms[p.room_a].id.clone())
                                    };
                                    throats_json.push(json!({
                                        "portal": p.id,
                                        "from_corridor": inp.rooms[from_r].id,
                                        "to": to_name,
                                    }));
                                    de_ports.push(Portal {
                                        id: p.id.clone(),
                                        a: p.a,
                                        b: p.b,
                                        room_a: from_r,
                                        room_b: None,
                                        virtual_portal: p.virtual_portal,
                                        exit: Some("DEAD_END_THROAT".into()),
                                    });
                                }
                                // Measure travel inside the dead-end corridor pocket with `sample_mm` dense sources on corridor rooms
                                // so dead-end corners and far wall midpoint are both covered accurately
                                let drun = run_sub(inp, &comp_rooms, &comp, &de_ports, false)?;
                                eps = eps.max(drun.eps);
                                let mut pocket_max: Option<f64> = Some(0.0);
                                for &r in &comp_rooms {
                                    match drun.by_room.get(&r).and_then(|x| x.travel) {
                                        Some(v) => pocket_max = pocket_max.map(|m| m.max(v)),
                                        None => pocket_max = None,
                                    }
                                }
                                max_de = match (max_de, pocket_max) {
                                    (Some(m), Some(v)) => Some(m.max(v)),
                                    _ => None,
                                };
                                dead_end_pockets_json.push(json!({
                                    "rooms": comp_rooms.iter().map(|&r| inp.rooms[r].id.clone()).collect::<Vec<_>>(),
                                    "entry_throats": throats_json,
                                    "dead_end_m": pocket_max,
                                }));
                            }
                        }
                    }
                }
        }
        // unrestricted run (only meaningful with tenancy tags): who gets out only via another tenancy?
        let mut through: Vec<String> = Vec::new();
        let mut unrestricted: Map<usize, Option<f64>> = Map::new();
        if tagged {
            let ports: Vec<Portal> = all_portals
                .iter()
                .map(|p| Portal { id: p.id.clone(), a: p.a, b: p.b, room_a: p.room_a, room_b: p.room_b, virtual_portal: p.virtual_portal, exit: p.exit.clone() })
                .collect();
            let run = run_sub(inp, &area, &sources_all, &ports, false)?;
            eps = eps.max(run.eps);
            for (&r, res) in &run.by_room {
                unrestricted.insert(r, res.travel);
                let restricted = travel.get(&r).and_then(|x| x.travel);
                if restricted.is_none() && res.travel.is_some() {
                    through.push(inp.rooms[r].id.clone());
                }
            }
        }

        // ---- occupant load (IBC 1004.5 factors supplied per room) and per-room records
        let mut load: i128 = 0;
        let mut load_complete = true;
        let mut unreachable: Vec<String> = Vec::new();
        let (mut max_t, mut max_reach_t, mut max_cp): (Option<f64>, Option<f64>, Option<f64>) = (Some(0.0), None, Some(0.0));
        let mut max_lb: f64 = 0.0;
        let mut min_acc: Option<usize> = None;
        let occ_rooms: Vec<usize> = area.iter().copied().filter(|&r| occupiable(r)).collect();
        let mut travel_v: Vec<&'static str> = Vec::new();
        let mut cp_v: Vec<&'static str> = Vec::new();
        // (room, accessible exits, occupants, common path, group) for the per-room exit requirement (1006.2.1)
        let mut acc_rec: Vec<(usize, usize, Option<i128>, Option<f64>, Option<String>)> = Vec::new();
        let mut story_groups: Set<String> = Set::new();
        let mut group_unknown = false;
        let mut units: Set<String> = Set::new();
        let mut de_lims: Vec<(f64, f64)> = Vec::new();
        for &r in &occ_rooms {
            let m = &inp.meta[r];
            let occ = m.tags.load_factor.map(|f| occupants(m.area2, f));
            match occ {
                Some(o) => load += o,
                None => {
                    load_complete = false;
                    no_factor.push(inp.rooms[r].id.clone());
                }
            }
            let res = travel.get(&r);
            let t = res.and_then(|x| x.travel);
            let t_lb = res.and_then(|x| x.lb);
            max_lb = max_lb.max(t_lb.unwrap_or(0.0));
            match t {
                Some(v) => {
                    max_reach_t = Some(max_reach_t.map_or(v, |m| m.max(v)));
                    max_t = max_t.map(|m| m.max(v));
                }
                None => {
                    unreachable.push(inp.rooms[r].id.clone());
                    max_t = None;
                }
            }
            let c = cp.get(&r).copied().flatten();
            max_cp = match (max_cp, c) {
                (Some(m), Some(v)) => Some(m.max(v)),
                _ => None,
            };
            let acc = exits_acc.get(&r).copied().unwrap_or(0);
            min_acc = Some(min_acc.map_or(acc, |m| m.min(acc)));
            let grp = match (&tables, &m.tags.occupancy) {
                (Some(tb), Some(o)) => tb.group(o),
                _ => None,
            };
            match &grp {
                Some(g) => {
                    story_groups.insert(g.clone());
                    if g == "R-2" {
                        if let Some(t) = &m.tags.tenancy {
                            units.insert(t.clone());
                        }
                    }
                }
                None => group_unknown = true,
            }
            let tlim: Option<(f64, f64)> = match (lim.travel_m, &grp, &tables) {
                (Some(l), _, _) => Some((l, l)),
                (None, Some(g), Some(tb)) => tb.travel(g, sprinklered),
                _ => None,
            };
            let clim: Option<(f64, f64)> = match (lim.common_path_m, &grp, &tables) {
                (Some(l), _, _) => Some((l, l)),
                (None, Some(g), Some(tb)) => tb.common_path(g, sprinklered, occ.unwrap_or(i128::MAX)),
                _ => None,
            };
            if let (None, Some(g), Some(tb)) = (lim.dead_end_m, &grp, &tables) {
                de_lims.push(tb.dead_end(g, sprinklered));
            }
            let tv = verdict3(t, t_lb, eps, tlim);
            let cv = verdict3(c, None, eps, clim);
            travel_v.push(tv);
            cp_v.push(cv);
            acc_rec.push((r, acc, occ, c, grp.clone()));
            let src = if lim.travel_m.is_some() || lim.common_path_m.is_some() { "code.limits" } else if grp.is_some() && tables.is_some() { "IBC 2021 Tables 1017.2 / 1006.2.1 (data/ibc2021.json)" } else { "none" };
            let mut rj = json!({
                "room": inp.rooms[r].id,
                "storey": inp.storey_ids[k],
                "occupancy": m.tags.occupancy,
                "tenancy": m.tags.tenancy,
                "area_m2": m.area2 as f64 / 2e6,
                "occupant_load": occ.map(|o| o as i64),
                "exit_access_travel_m": t,
                "exit_access_travel_lb_m": t_lb,
                "worst_point": res.map(|x| x.worst.clone()),
                "nearest_exit": res.and_then(|x| x.exit.clone()),
                "exits_accessible": acc,
                "two_way": two_way.get(&r).copied().unwrap_or(false),
                "common_path_m": c,
                "path": res.map(|x| x.path.clone()),
                "occupancy_group": grp,
                "limits": {"travel_m": tlim.map(|x| [x.0, x.1]), "common_path_m": clim.map(|x| [x.0, x.1]), "source": src},
                "travel": tv,
                "common_path": cv,
            });
            if tagged {
                rj["unrestricted_travel_m"] = json!(unrestricted.get(&r).copied().flatten());
                rj["through_tenancy"] = json!(through.contains(&inp.rooms[r].id));
            }
            rooms_json.push(rj);
        }
        if occ_rooms.is_empty() {
            max_t = None;
            max_cp = None;
        }

        // ---- exits, widths and capacity (IBC 1005.3.1 stairs 0.3 in, 1005.3.2 other 0.2 in per
        // occupant). Capacities in units of 1/381 occupant: door w mm -> 75 w, stair w mm -> 50 w.
        let mut exits_json = Vec::new();
        let mut caps: Vec<i128> = Vec::new();
        let mut narrow: Vec<V> = Vec::new();
        // doors with no clear_width_mm: the span is only an UPPER bound on the IBC 1010.1.1 clear width (measured
        // between door face and stop with the door open 90 deg), so width checks that pass on the span are undecided
        let mut width_unknown: Vec<String> = Vec::new();
        let mut pts_by_exit: Vec<Vec<Pt>> = Vec::new();
        for e in &exit_ids {
            let ds: Vec<&Portal> = exits.iter().filter(|p| p.exit.as_ref() == Some(e)).collect();
            let mut pts: Vec<Pt> = Vec::new();
            let mut wsum: i128 = 0;
            let mut widths = Vec::new();
            for p in &ds {
                pts.push(p.a);
                pts.push(p.b);
                let door = inp.doors.iter().find(|d| d.id == p.id).unwrap();
                let (w, src) = match door.clear_width_mm {
                    Some(w) => (w as i128, "clear_width_mm"),
                    None => {
                        let (dx, dy) = ((p.b[0] - p.a[0]) as i128, (p.b[1] - p.a[1]) as i128);
                        width_unknown.push(p.id.clone());
                        (crate::num::isqrt128(dx * dx + dy * dy), "door_span_upper_bound")
                    }
                };
                wsum += w;
                widths.push(json!({"door": p.id, "clear_width_mm": w as i64, "width_source": src}));
                if let Some(minw) = lim.min_exit_door_clear_width_mm {
                    if (w as i64) < minw {
                        narrow.push(json!({"door": p.id, "clear_width_mm": w as i64, "min_mm": minw}));
                    }
                }
            }
            let mut cap = 75 * wsum;
            let mut stair_w: Option<i64> = None;
            let mut discharge_json: Vec<V> = Vec::new();
            if let Some(rt) = e.strip_prefix("ENC:").and_then(|_| {
                ds.first().and_then(|p| inp.doors.iter().find(|d| d.id == p.id)).map(|d| {
                    let other = if in_area.contains(&d.room_a) { d.room_b.unwrap() } else { d.room_a };
                    root(&mut parent, other)
                })
            }) {
                let ws: Vec<Option<i64>> = inp
                    .stairs
                    .iter()
                    .filter(|st| stacks[&rt].contains(&st.room_a) || stacks[&rt].contains(&st.room_b))
                    .map(|st| st.clear_width_mm)
                    .collect();
                if !ws.is_empty() && ws.iter().all(|w| w.is_some()) {
                    let w = ws.iter().flatten().copied().min().unwrap();
                    stair_w = Some(w);
                    cap = cap.min(50 * w as i128);
                } else if !ws.is_empty() {
                    width_unknown.push(format!("stair:{e}"));
                }
                // exterior doors of the discharge route (1005.4 continuity, 1010.1.1, 1028.3): width-checked, and their
                // combined capacity caps the exit (e2e #3: a narrowed passageway street door was never checked)
                let via = !matches!(class_k.get(&rt), Some(Discharge::Direct));
                let route = route_rooms(rt, &|r| in_area.contains(&r), via);
                let mut dsum: i128 = 0;
                let mut dsum_known = true;
                for d in inp.doors.iter().filter(|d| d.room_b.is_none() && route.contains(&d.room_a)) {
                    if d.exit.as_ref().map_or(false, |t| !t.discharge) {
                        continue;
                    }
                    let w = match d.clear_width_mm {
                        Some(w) => w as i128,
                        None => {
                            width_unknown.push(d.id.clone());
                            dsum_known = false;
                            let (dx, dy) = ((d.b[0] - d.a[0]) as i128, (d.b[1] - d.a[1]) as i128);
                            crate::num::isqrt128(dx * dx + dy * dy)
                        }
                    };
                    dsum += w;
                    discharge_json.push(json!({"door": d.id, "clear_width_mm": w as i64, "width_source": if d.clear_width_mm.is_some() { "clear_width_mm" } else { "door_span_upper_bound" }}));
                    if let Some(minw) = lim.min_exit_door_clear_width_mm {
                        if (w as i64) < minw {
                            narrow.push(json!({"door": d.id, "clear_width_mm": w as i64, "min_mm": minw, "on": "discharge"}));
                        }
                    }
                }
                if !discharge_json.is_empty() {
                    cap = cap.min(75 * dsum);
                    let _ = dsum_known;
                }
            }
            caps.push(cap);
            pts_by_exit.push(pts);
            let tag = ds.first().and_then(|p| inp.doors.iter().find(|d| d.id == p.id)).and_then(|d| d.exit.clone());
            exits_json.push(json!({
                "id": e,
                "kind": if e.starts_with("ENC:") { "exit_enclosure" } else { tag.as_ref().map_or("untyped_exterior_door", |t| t.kind.name()) },
                "discharge_asserted": tag.as_ref().map_or(false, |t| t.kind != ExitKind::PublicWay),
                "doors": widths,
                "stair_clear_width_mm": stair_w,
                "discharge_doors": discharge_json,
                "capacity_occupants": cap as f64 / 381.0,
                "capacity_exact": [cap.to_string(), "381".to_string()],
            }));
        }
        let total: i128 = caps.iter().sum();
        let maxcap: i128 = caps.iter().copied().max().unwrap_or(0);
        let by_load = if load == 0 {
            0
        } else {
            match &tables {
                Some(tb) => tb.exits_by_load(load),
                None => {
                    if load <= 500 {
                        2
                    } else if load <= 1000 {
                        3
                    } else {
                        4
                    }
                }
            }
        };
        let lim_k = lim.min_exits_by_storey.get(&inp.storey_ids[k]).copied().or(lim.min_exits_per_storey);
        let (required, req_src): (Option<usize>, &str) = match (lim_k, occ_rooms.is_empty()) {
            (_, true) => (None, "no occupiable rooms"),
            (Some(m), _) => (Some(m), "code.limits.min_exits_per_storey"),
            (None, _) if load > 0 => (Some(by_load), "IBC 2021 Table 1006.3.3 by occupant load"),
            (None, _) => (None, "unknown (no load factors and no limit)"),
        };
        // 1006.3.4 single-exit story (only when the table count is 2 and no explicit limit): pass needs the story to
        // qualify with certainty, otherwise the requirement stays 2 and the verdict can only be undecided, not fail
        let story_no: i64 = {
            let mut above: Vec<i64> = inp.storey_z.iter().copied().filter(|&z| z >= 0).collect();
            above.sort();
            let z = inp.storey_z[k];
            if z < 0 { 1 } else { above.iter().position(|&x| x == z).map_or(1, |i| i as i64 + 1) }
        };
        let mut single_story: (bool, bool) = (false, false);
        let (required, req_src) = match (&tables, lim_k, required) {
            (Some(tb), None, Some(2)) if !group_unknown && load_complete => {
                single_story = tb.single_exit_story(story_no, &story_groups, load, units.len(), max_t.unwrap_or(f64::INFINITY), sprinklered);
                if single_story.0 {
                    (Some(1), "IBC 2021 1006.3.4 single-exit story")
                } else {
                    (required, req_src)
                }
            }
            _ => (required, req_src),
        };
        // 1006.2.1 single-exit spaces: a qualifying room needs one accessible exit, every other room `required`
        let mut rooms_short: Vec<String> = Vec::new();
        let mut rooms_maybe: Vec<String> = Vec::new();
        if let Some(rq) = required {
            for (r, acc, occ, c, grp) in &acc_rec {
                if *acc >= rq {
                    continue;
                }
                let (ok, maybe) = match (&tables, grp, occ, c) {
                    (Some(tb), Some(g), Some(o), Some(cpm)) => tb.single_exit_space(g, *o, *cpm, sprinklered),
                    _ => (false, false),
                };
                if *acc >= 1 && ok {
                    continue;
                } else if *acc >= 1 && (maybe || (single_story.1 && !single_story.0)) {
                    rooms_maybe.push(inp.rooms[*r].id.clone());
                } else {
                    rooms_short.push(inp.rooms[*r].id.clone());
                }
            }
        }
        let load_known = load > 0;
        let ok_width = !load_known || total >= 381 * load;
        let need_loss = required.map_or(false, |r| r >= 2) && caps.len() >= 2;
        let ok_loss = !need_loss || !load_known || 2 * (total - maxcap) >= 381 * load;
        let cap_pred = if occ_rooms.is_empty() || (!load_known && lim.min_exit_door_clear_width_mm.is_none()) {
            "na"
        } else if !(ok_width && ok_loss && narrow.is_empty()) {
            "fail" // fails even with every unknown clear width at its span upper bound: definite
        } else if !width_unknown.is_empty() {
            "undecided" // would pass only if the clear widths reach the door spans; give clear_width_mm
        } else {
            "pass"
        };
        if !width_unknown.is_empty() && cap_pred != "na" {
            warnings.push(format!(
                "CLEAR_WIDTH_UNKNOWN storey {} doors [{}] (no clear_width_mm; the door span is only an upper bound on the IBC 1010.1.1 clear width, so capacity/min-width cannot pass)",
                inp.storey_ids[k],
                width_unknown.join(", ")
            ));
        }

        // ---- remoteness (area served = exit-access rooms of the storey)
        let area_pts: Vec<Pt> = area.iter().flat_map(|&r| inp.rooms[r].region.outer.iter().copied()).collect();
        let (rem_ok, s2, d2) = remoteness(&area_pts, &pts_by_exit, k_rem);
        let rem_pred = match required {
            Some(r) if r >= 2 => {
                if rem_ok {
                    "pass"
                } else {
                    "fail"
                }
            }
            _ => "na",
        };
        // exits (1006.3, 1028.2): direct exits count; exception discharges count up to half the required number;
        // untyped / unasserted ones can make the answer undecided, never pass
        let n_of = |c: Discharge| exit_ids.iter().filter(|e| exit_class.get(*e) == Some(&c)).count();
        let (n_dir, n_exa, n_exc, n_unt) = (n_of(Discharge::Direct), n_of(Discharge::ExceptionAsserted), n_of(Discharge::Exception), n_of(Discharge::Untyped));
        let exits_pred = match required {
            None => "na",
            Some(r) => {
                // 50 % of the required number: floor to pass, ceil to fail (one required exit is ambiguous -> undecided)
                let (half_lo, half_hi) = (r / 2, (r + 1) / 2);
                let definite = n_dir + n_exa.min(half_lo);
                let possible = n_dir + (n_exa + n_exc).min(half_hi) + n_unt;
                let story_maybe = single_story.1 && !single_story.0 && r == 2;
                if (!rooms_short.is_empty() || possible < r) && !(story_maybe && possible >= 1 && rooms_short.is_empty()) {
                    "fail"
                } else if definite >= r && rooms_short.is_empty() && rooms_maybe.is_empty() {
                    "pass"
                } else {
                    "undecided"
                }
            }
        };
        // pass on the anchored model (an upper bound on true travel at the sampled points); fail only when
        // the sound relaxation already exceeds the limit (audit CE1: the anchored model alone is not a lower bound)
        let travel_pred = if occ_rooms.is_empty() { "na" } else { combine3(&travel_v) };
        let _ = max_lb;
        let cp_pred = if occ_rooms.is_empty() { "na" } else { combine3(&cp_v) };
        let de_lim: Option<(f64, f64)> = match lim.dead_end_m {
            Some(l) => Some((l, l)),
            None if !de_lims.is_empty() => Some((de_lims.iter().map(|x| x.0).fold(f64::INFINITY, f64::min), de_lims.iter().map(|x| x.1).fold(f64::INFINITY, f64::min))),
            None => None,
        };
        let de_pred = if occ_rooms.is_empty() && !has_corridors { "na" } else { verdict3(max_de, None, eps, de_lim) };
        let ten_pred = if !tagged || occ_rooms.is_empty() {
            "na"
        } else if through.is_empty() {
            "pass"
        } else {
            "fail"
        };
        for (p, code) in [
            (exits_pred, "LOST_EXIT"),
            (rem_pred, "REMOTENESS"),
            (travel_pred, "TRAVEL_OVER_LIMIT"),
            (cp_pred, "COMMON_PATH_OVER_LIMIT"),
            (de_pred, "DEAD_END_OVER_LIMIT"),
            (cap_pred, "CAPACITY"),
            (ten_pred, "THROUGH_TENANCY"),
        ] {
            if p == "fail" || p == "undecided" {
                failing.insert(code);
            }
        }
        let sqrt = |x: i128| (x as f64).sqrt() / 1000.0;
        let mut sj = json!({
            "storey": inp.storey_ids[k],
            "exits": exits_json,
            "exit_count": exit_ids.len(),
            "required_exits": required,
            "required_exits_source": req_src,
            "story_above_grade": story_no,
            "single_exit_story": {"qualifies": single_story.0, "possible": single_story.1},
            "rooms_without_required_exits": rooms_short,
            "rooms_single_exit_undecided": rooms_maybe,
            "exits_by_discharge": {"direct": n_dir, "exception_asserted": n_exa, "exception": n_exc, "untyped": n_unt},
            "dead_end_limit_m": de_lim.map(|x| [x.0, x.1]),
            "required_exits_by_load": if load_known { json!(by_load) } else { V::Null },
            "min_exits_accessible": if occ_rooms.is_empty() { V::Null } else { json!(min_acc.unwrap_or(0)) },
            "occupant_load": if load_known || load_complete { json!(load as i64) } else { V::Null },
            "occupant_load_complete": load_complete,
            "max_exit_access_travel_m": max_t,
            "max_exit_access_travel_lb_m": max_lb,
            "max_reachable_travel_m": max_reach_t,
            "max_common_path_m": max_cp,
            "max_dead_end_m": max_de,
            "dead_end_pockets": dead_end_pockets_json,
            "eps_bound_m": eps,
            "remoteness": {
                "k": k_rem,
                "max_exit_separation_m": sqrt(s2),
                "diagonal_m": sqrt(d2),
                "separation_sq_mm2": s2.to_string(),
                "diagonal_sq_mm2": d2.to_string(),
                "ok": rem_ok,
            },
            "capacity": {
                "occupant_load": load as i64,
                "total_capacity_occupants": total as f64 / 381.0,
                "ok_width": ok_width,
                "loss_rule_applies": need_loss,
                "ok_loss_of_one_exit": ok_loss,
                "doors_below_min_width": narrow,
            },
            "unreachable": unreachable,
            "through_tenancy": through,
            "non_exit_exterior_doors": non_exit_ext,
            "enclosure_doors_not_exits": non_dis_enc,
            "predicates": {
                "exits": exits_pred,
                "remoteness": rem_pred,
                "travel": travel_pred,
                "common_path": cp_pred,
                "dead_end": de_pred,
                "capacity": cap_pred,
                "tenancy": ten_pred,
            },
        });
        if emit_certs {
            let mut max_lo_u: Option<u64> = None;
            let mut max_hi_u: Option<u64> = None;
            let mut any_incomplete = !unreachable.is_empty();
            for cert in &storey_certs {
                if !cert["empty_fc_rooms"].as_array().map_or(true, |a| a.is_empty())
                    || !cert["pinched_unreachable_components"].as_array().map_or(true, |a| a.is_empty())
                {
                    any_incomplete = true;
                }
                for cc in cert["continuous_claims"].as_array().into_iter().flatten() {
                    if let Some(hi) = cc["hi"].as_u64() {
                        max_hi_u = Some(max_hi_u.map_or(hi, |m| m.max(hi)));
                    }
                }
                // lower end: the sound relaxation (CE1), never the anchored model's lo
                for lc in cert["sound_lb"]["claims"].as_array().into_iter().flatten() {
                    if let Some(lo) = lc["lo"].as_u64() {
                        max_lo_u = Some(max_lo_u.map_or(lo, |m| m.max(lo)));
                    }
                }
            }
            sj["certified_continuous_travel_m"] = match (any_incomplete, max_lo_u, max_hi_u) {
                (false, Some(lo), Some(hi)) => json!([lo as f64 / 2_000_000.0, hi as f64 / 2_000_000.0]),
                _ => V::Null,
            };
        }
        storeys_json.push(sj);
    }
    if !no_factor.is_empty() {
        warnings.push(format!(
            "{} occupiable room(s) have no load_factor; their storeys' occupant load is a lower bound: {}",
            no_factor.len(),
            no_factor.join(", ")
        ));
    }
    let enclosures: Vec<String> = (0..nr).filter(|&r| enc(r)).map(|r| inp.rooms[r].id.clone()).collect();
    let out = json!({
        "schema": "ibc/1",
        "standard": inp.code.standard,
        "sprinklered": sprinklered,
        "limits": inp.code.raw_limits,
        "exit_enclosures": enclosures,
        "enclosure_stacks": stacks_json,
        "storeys": storeys_json,
        "rooms": rooms_json,
        "pass": failing.is_empty(),
        "failing_codes": failing,
        "warnings": warnings,
        // L0.9 (audit e2e #10): a PASS says what it covered, what it assumed and what it never looked at
        "coverage": {
            "evaluated": ["1004.5 occupant load (per room, from load factors)", "1005.3 / 1005.5 capacity incl. discharge doors and stair widths", "1006.2.1 single-exit spaces", "1006.3.3 / 1006.3.4 exits per story", "1007.1.1 remoteness and scissor stairs", "1010.1.1 door clear width (exit and discharge doors)", "1016.2 through-tenancy egress", "1017 exit access travel", "1006.2.1 common path", "1020.5 dead ends", "1028.2 exit discharge through the level of exit discharge"],
            "not_evaluated": ["occupancy classification itself (Chapter 3)", "sprinkler requirements (903)", "1009 accessible means of egress", "1010.1.2 door swing and hardware", "1011 stairway geometry, headroom and roof access (1011.12)", "1020.2 / 1020.3 corridor rating and width", "1023 enclosure ratings (see separations)", "1024 exit passageway construction", "1028.2 exception conditions (asserted by exit_discharge_area tags)", "Chapter 11 accessibility", "Chapter 12 interior environment", "local amendments"],
            "assumptions": {
                "sprinklered": match sprinklered { Some(true) => "given: sprinklered", Some(false) => "given: not sprinklered", None => "unknown: pass needs the unsprinklered limit, fail the sprinklered one" },
                "limits": if inp.code.tables { "code.limits where given, else data/ibc2021.json by each room's occupancy group" } else { "code.limits only (tables off)" },
                "untyped_exterior_doors_counted_as_possible_exits": untyped,
                "rooms_without_load_factor": no_factor,
            },
        },
        "interpretation": {
            "exit": "an exit is (a) a door from a storey's exit-access area into an exit-enclosure stack (rooms tagged exit_enclosure, joined by stairs) that reaches a public way without re-entering that storey's exit-access area, or (b) an exterior door whose exit kind discharges to a public way (kind public_way, or court/yard/roof with discharge_to_public_way asserted). Each enclosure stack is ONE exit however many doors open into it.",
            "exit_access_travel": "IBC 1017.3: from the most remote point (the engine's corner / dense sources) to the nearest exit door throat, within the storey, exit enclosures and stairs excluded, routed only through the room's own tenancy and untagged rooms (IBC 1016.2)",
            "common_path": "IBC 202 / 1006.2.1: room-level. Rooms in the 2-vertex-connected block of the super-sink of the room graph (one node per distinct exit) have two separate routes to two different exits from the room itself (common path 0: exact for convex rooms, an under-estimate where both routes bend round the same reflex corner of the room). Every other room: exact travel to the nearest throat into such a room, or to an exit when no such room is reachable",
            "remoteness": "IBC 2021 1007.1.1: max straight-line distance between points of two different exits (door endpoints; 'any point of the door width' per secondary sources, not re-read here) >= 1/2 of the diagonal of the exit-access area (1/3 sprinklered, exception 2); exception 1 (rated corridor measurement) not modelled",
            "occupant_load": "IBC 2021 1004.5: ceil(area / load_factor) per room, exact rationals; load factors are user inputs (m2, or load_factor_ft2 with 1 ft2 = 0.09290304 m2 exactly)",
            "capacity": "IBC 2021 1005.3.1 (stairways 0.3 in = 7.62 mm per occupant, from stair clear_width_mm when every stair of the stack has one) and 1005.3.2 (doors 0.2 in = 5.08 mm per occupant, door clear_width_mm or the door span rounded down); 1005.5 loss of any one exit keeps >= 50% of the required capacity. The sprinklered/voice-alarm width exceptions are not applied",
            "required_exits": "code.limits.min_exits_per_storey if given, else IBC 2021 Table 1006.3.3 by storey occupant load (1-500: 2, 501-1000: 3, >1000: 4); single-exit storeys (1006.3.4) must be declared through the limit",
            "limits": "travel_m, common_path_m, min_exits_per_storey, min_exit_door_clear_width_mm are user inputs (no code value is assumed). Travel comparisons are three-valued with eps_bound_m: pass, fail, or undecided within rounding of the limit",
            "sources": "section numbers are from the IBC 2021 as recalled while writing this module, not re-read against the published text",
        },
    });
    Ok((out, exit_access_certs))
}
