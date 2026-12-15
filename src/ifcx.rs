//! `ifcx/1`: deterministic IFC5 / IFCX ECS component-graph export (Strata L0.7).
//!
//! Ported from audited kernel S4K4. Maps a compiled `building/1` model into a canonical flat
//! `data[]` node/component graph with `path`, `children`, and `attributes` under
//! `bsi::ifc::*` and `strata::*`, preserving exact room and 2LSB slab areas.

use crate::scene::tris_of_poly;
use serde_json::{json, Value as V};
use std::collections::BTreeMap as Map;

type Res<T> = Result<T, String>;

pub struct IfcxStoreyInput<'a> {
    pub id: &'a str,
    pub z_mm: i64,
    pub height_mm: i64,
    pub slope: [i64; 2],
    pub betti: &'a V,
    pub rooms: &'a [V],
    pub walls: &'a [V],
    pub doors: &'a [V],
    pub cell_polys: &'a [(usize, Vec<[i64; 2]>)],
}

pub struct IfcxInput<'a> {
    pub building_id: &'a str,
    pub storeys: Vec<IfcxStoreyInput<'a>>,
    pub slabs: &'a [V],
    pub stairs: &'a [V],
    pub ibc: Option<&'a V>,
    pub separations: Option<&'a V>,
    pub certificates: Option<&'a V>,
}

pub fn build_ifcx(inp: &IfcxInput) -> Res<V> {
    let mut nodes: Vec<(String, V)> = Vec::new();
    let mut building_children: Map<String, String> = Map::new();

    // Index optional IBC room & continuous certificate records by room id
    let mut ibc_rooms: Map<&str, &V> = Map::new();
    if let Some(ib) = inp.ibc {
        if let Some(arr) = ib["rooms"].as_array() {
            for r in arr {
                if let Some(id) = r["room"].as_str() {
                    ibc_rooms.insert(id, r);
                }
            }
        }
    }
    let mut cont_claims: Map<&str, &V> = Map::new();
    if let Some(certs) = inp.certificates {
        if let Some(arr) = certs["building_egress"]["continuous_claims"].as_array() {
            for c in arr {
                if let Some(id) = c["room"].as_str() {
                    cont_claims.insert(id, c);
                }
            }
        }
    }
    let mut sep_slab_viol: Map<(String, String), &V> = Map::new();
    if let Some(sep) = inp.separations {
        if let Some(arr) = sep["violations"].as_array() {
            for v in arr {
                if v["kind"] == "slab_2lsb" {
                    if let (Some(a), Some(b)) = (v["rooms"][0].as_str(), v["rooms"][1].as_str()) {
                        let key = if a <= b { (a.to_string(), b.to_string()) } else { (b.to_string(), a.to_string()) };
                        sep_slab_viol.insert(key, v);
                    }
                }
            }
        }
    }

    let mut total_rooms = 0usize;
    let mut total_area_m2 = 0.0f64;
    let mut total_vol_m3 = 0.0f64;

    for st in &inp.storeys {
        let s_path = format!("storey/{}", st.id);
        building_children.insert(st.id.to_string(), s_path.clone());
        let mut s_children: Map<String, String> = Map::new();
        let z0_m = st.z_mm as f64 / 1000.0;
        let top_m = |x: i64, y: i64| -> f64 {
            (st.z_mm as f64 + st.height_mm as f64 + (st.slope[0] * x + st.slope[1] * y) as f64 / 1000.0) / 1000.0
        };

        for (ri, r) in st.rooms.iter().enumerate() {
            let rid = r["id"].as_str().ok_or("IFCX_ROOM_ID")?;
            let r_path = format!("{s_path}/space/{rid}");
            s_children.insert(format!("space:{rid}"), r_path.clone());
            total_rooms += 1;
            let area = r["area"].as_f64().unwrap_or(0.0);
            let vol = r["volume"].as_f64().unwrap_or(0.0);
            total_area_m2 += area;
            total_vol_m3 += vol;

            // Exact CW floor triangulation USD mesh (metres)
            let mut pts: Vec<[f64; 3]> = Vec::new();
            let mut idx_map: Map<[i64; 2], usize> = Map::new();
            let mut face_indices: Vec<usize> = Vec::new();
            let mut face_counts: Vec<usize> = Vec::new();
            for (r1based, poly) in st.cell_polys {
                if *r1based != ri + 1 {
                    continue;
                }
                for tri in tris_of_poly(poly)? {
                    for p in tri {
                        let idx = *idx_map.entry(p).or_insert_with(|| {
                            let i = pts.len();
                            pts.push([p[0] as f64 / 1000.0, p[1] as f64 / 1000.0, z0_m]);
                            i
                        });
                        face_indices.push(idx);
                    }
                    face_counts.push(3);
                }
            }

            let mut attrs = serde_json::Map::new();
            attrs.insert("bsi::ifc::class".into(), json!({"code": "IfcSpace", "id": rid}));
            attrs.insert("bsi::ifc::prop::area_m2".into(), json!(area));
            attrs.insert("bsi::ifc::prop::volume_m3".into(), json!(vol));
            attrs.insert(
                "bsi::ifc::usd::mesh".into(),
                json!({
                    "points": pts,
                    "faceVertexIndices": face_indices,
                    "faceVertexCounts": face_counts,
                }),
            );
            attrs.insert(
                "strata::cell::space".into(),
                json!({
                    "storey": st.id,
                    "cw_cells": r["cw_cells"],
                    "occupancy": r["occupancy"],
                    "tenancy": r["tenancy"],
                    "exit_enclosure": r["exit_enclosure"] == json!(true),
                }),
            );
            if let Some(ir) = ibc_rooms.get(rid) {
                attrs.insert(
                    "strata::ibc::space".into(),
                    json!({
                        "occupant_load": ir["occupant_load"],
                        "exit_access_travel_m": ir["exit_access_travel_m"],
                        "common_path_m": ir["common_path_m"],
                        "two_way": ir["two_way"],
                        "exits_accessible": ir["exits_accessible"],
                    }),
                );
            }
            if let Some(cc) = cont_claims.get(rid) {
                attrs.insert(
                    "strata::cert::space".into(),
                    json!({
                        "lo_m": cc["lo_m"],
                        "hi_m": cc["hi_m"],
                        "converged": cc["converged"],
                        "leaf_count": cc["leaf_count"],
                    }),
                );
            }
            nodes.push((r_path, json!({"path": format!("{s_path}/space/{rid}"), "children": {}, "attributes": attrs})));
        }

        for w in st.walls {
            let wid = w["id"].as_u64().ok_or("IFCX_WALL_ID")?.to_string();
            let w_path = format!("{s_path}/wall/{wid}");
            s_children.insert(format!("wall:{wid}"), w_path.clone());
            let ax = w["a"][0].as_i64().unwrap_or(0);
            let ay = w["a"][1].as_i64().unwrap_or(0);
            let bx = w["b"][0].as_i64().unwrap_or(0);
            let by = w["b"][1].as_i64().unwrap_or(0);
            let pts = [
                [ax as f64 / 1000.0, ay as f64 / 1000.0, z0_m],
                [bx as f64 / 1000.0, by as f64 / 1000.0, z0_m],
                [bx as f64 / 1000.0, by as f64 / 1000.0, top_m(bx, by)],
                [ax as f64 / 1000.0, ay as f64 / 1000.0, top_m(ax, ay)],
            ];
            nodes.push((
                w_path.clone(),
                json!({
                    "path": w_path,
                    "children": {},
                    "attributes": {
                        "bsi::ifc::class": {"code": "IfcWall", "id": wid},
                        "bsi::ifc::prop::area_m2": w["area"],
                        "bsi::ifc::usd::mesh": {
                            "points": pts,
                            "faceVertexIndices": [0, 1, 2, 3],
                            "faceVertexCounts": [4],
                        },
                        "strata::cell::wall": {"rooms": w["rooms"]},
                    }
                }),
            ));
        }

        for d in st.doors {
            let did = d["id"].as_str().ok_or("IFCX_DOOR_ID")?;
            let d_path = format!("{s_path}/door/{did}");
            s_children.insert(format!("door:{did}"), d_path.clone());
            let ax = d["a"][0].as_i64().unwrap_or(0);
            let ay = d["a"][1].as_i64().unwrap_or(0);
            let bx = d["b"][0].as_i64().unwrap_or(0);
            let by = d["b"][1].as_i64().unwrap_or(0);
            let z1_m = z0_m + d["height"].as_f64().unwrap_or(0.0) / 1000.0;
            let pts = [
                [ax as f64 / 1000.0, ay as f64 / 1000.0, z0_m],
                [bx as f64 / 1000.0, by as f64 / 1000.0, z0_m],
                [bx as f64 / 1000.0, by as f64 / 1000.0, z1_m],
                [ax as f64 / 1000.0, ay as f64 / 1000.0, z1_m],
            ];
            nodes.push((
                d_path.clone(),
                json!({
                    "path": d_path,
                    "children": {},
                    "attributes": {
                        "bsi::ifc::class": {"code": "IfcDoor", "id": did},
                        "bsi::ifc::prop::area_m2": d["area"],
                        "bsi::ifc::usd::mesh": {
                            "points": pts,
                            "faceVertexIndices": [0, 1, 2, 3],
                            "faceVertexCounts": [4],
                        },
                        "strata::cell::door": {
                            "rooms": d["rooms"],
                            "height_mm": d["height"],
                            "clear_width_mm": d["clear_width_mm"],
                        },
                    }
                }),
            ));
        }

        nodes.push((
            s_path.clone(),
            json!({
                "path": s_path,
                "children": s_children,
                "attributes": {
                    "bsi::ifc::class": {"code": "IfcBuildingStorey", "id": st.id},
                    "bsi::ifc::prop::elevation_m": z0_m,
                    "strata::cell::storey": {
                        "z_mm": st.z_mm,
                        "height_mm": st.height_mm,
                        "slope": st.slope,
                        "betti": st.betti,
                    },
                }
            }),
        ));
    }

    let mut slab_children: Map<String, String> = Map::new();
    for sl in inp.slabs {
        let b0 = sl["between"][0].as_str().unwrap_or("");
        let b1 = sl["between"][1].as_str().unwrap_or("");
        for (idx, iface) in sl["interfaces"].as_array().into_iter().flatten().enumerate() {
            let lo = iface["lower"].as_str().unwrap_or("");
            let up = iface["upper"].as_str().unwrap_or("");
            let key = format!("{b0}_{b1}_{idx}_{lo}_{up}");
            let path = format!("slabs/{key}");
            slab_children.insert(key.clone(), path.clone());
            let mut attrs = serde_json::Map::new();
            attrs.insert("bsi::ifc::class".into(), json!({"code": "IfcRelSpaceBoundary2ndLevel", "id": key}));
            attrs.insert("bsi::ifc::prop::area_m2".into(), iface["area_m2"].clone());
            attrs.insert(
                "strata::cell::slab_2lsb".into(),
                json!({
                    "between": [b0, b1],
                    "lower": lo,
                    "upper": up,
                    "area_mm2_rat": iface["area_mm2_rat"],
                }),
            );
            let pair_key = if lo <= up { (lo.to_string(), up.to_string()) } else { (up.to_string(), lo.to_string()) };
            if let Some(sv) = sep_slab_viol.get(&pair_key) {
                attrs.insert(
                    "strata::separation::interface".into(),
                    json!({
                        "violation": true,
                        "required_hr": sv["required_hr"],
                        "actual_hr": sv["actual_hr"],
                    }),
                );
            }
            nodes.push((path.clone(), json!({"path": path, "children": {}, "attributes": attrs})));
        }
    }
    if !slab_children.is_empty() {
        building_children.insert("slabs".into(), "slabs".into());
        nodes.push(("slabs".into(), json!({"path": "slabs", "children": slab_children, "attributes": {}})));
    }

    let mut stair_children: Map<String, String> = Map::new();
    for st in inp.stairs {
        let stid = st["id"].as_str().unwrap_or("S");
        let path = format!("stairs/{stid}");
        stair_children.insert(stid.to_string(), path.clone());
        nodes.push((
            path.clone(),
            json!({
                "path": path,
                "children": {},
                "attributes": {
                    "bsi::ifc::class": {"code": "IfcStairFlight", "id": stid},
                    "bsi::ifc::prop::length_m": st["length_m"],
                    "strata::cell::stair": {
                        "rooms": st["rooms"],
                        "nosing_source": st["nosing_source"],
                        "entries_clear": st["entries_clear"],
                    },
                }
            }),
        ));
    }
    if !stair_children.is_empty() {
        building_children.insert("stairs".into(), "stairs".into());
        nodes.push(("stairs".into(), json!({"path": "stairs", "children": stair_children, "attributes": {}})));
    }

    let mut b_attrs = serde_json::Map::new();
    b_attrs.insert("bsi::ifc::class".into(), json!({"code": "IfcBuilding", "id": inp.building_id}));
    b_attrs.insert(
        "strata::cell::building".into(),
        json!({
            "storeys": inp.storeys.len(),
            "rooms": total_rooms,
            "total_area_m2": total_area_m2,
            "total_volume_m3": total_vol_m3,
        }),
    );
    if let Some(ib) = inp.ibc {
        b_attrs.insert(
            "strata::ibc::summary".into(),
            json!({
                "pass": ib["pass"],
                "failing_codes": ib["failing_codes"],
                "exit_enclosures": ib["exit_enclosures"],
            }),
        );
    }
    if let Some(sep) = inp.separations {
        b_attrs.insert(
            "strata::separation::summary".into(),
            json!({
                "pass": sep["pass"],
                "compartment_count": sep["compartment_count"],
                "violation_count": sep["violations"].as_array().map_or(0, |a| a.len()),
                "total_violation_area_m2": sep["total_violation_area_m2"],
            }),
        );
    }
    if let Some(certs) = inp.certificates {
        b_attrs.insert(
            "strata::cert::summary".into(),
            json!({
                "scale": certs["building_egress"]["scale"],
                "claims_count": certs["building_egress"]["claims"].as_array().map_or(0, |a| a.len()),
                "continuous_claims_count": certs["building_egress"]["continuous_claims"].as_array().map_or(0, |a| a.len()),
                "continuous_scope": certs["building_egress"]["continuous_scope"],
            }),
        );
    }
    nodes.push((
        "building".into(),
        json!({"path": "building", "children": building_children, "attributes": b_attrs}),
    ));

    nodes.sort_by(|a, b| a.0.cmp(&b.0));
    let data: Vec<V> = nodes.into_iter().map(|n| n.1).collect();

    Ok(json!({
        "schema": "ifcx/1",
        "header": {
            "version": "ifcx/1",
            "authoringTool": "strata-l0",
        },
        "schemas": [
            "bsi::ifc::class",
            "bsi::ifc::prop::area_m2",
            "bsi::ifc::prop::elevation_m",
            "bsi::ifc::prop::length_m",
            "bsi::ifc::prop::volume_m3",
            "bsi::ifc::usd::mesh",
            "strata::cell::building",
            "strata::cell::door",
            "strata::cell::slab_2lsb",
            "strata::cell::space",
            "strata::cell::stair",
            "strata::cell::storey",
            "strata::cell::wall",
            "strata::cert::space",
            "strata::cert::summary",
            "strata::ibc::space",
            "strata::ibc::summary",
            "strata::separation::interface",
            "strata::separation::summary",
        ],
        "data": data,
    }))
}
