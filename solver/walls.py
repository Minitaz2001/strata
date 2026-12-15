"""Wall thickness for the rooms-first solver and its BIMCraft handoff (S9)."""
from __future__ import annotations

# S9: wall thickness, heuristic. With a brief `walls` block ({exterior, party, shaft, demising, partition} mm, any
# subset; these are the defaults) the solver still plans on centre lines (the lot is the exterior walls' centre-line box)
# but sizes what must fit BETWEEN walls: a room's least side is a clear dimension (+ one interior wall), and a door or
# exit edge must hold the leaf, its jambs and half an abutting wall at each end. Without the block, zero thickness (v0).
WALL_DEFAULTS = {"exterior": 300, "party": 300, "shaft": 200, "demising": 150, "partition": 125}


def walls_of(brief: dict) -> dict | None:
    return {**WALL_DEFAULTS, **brief["walls"]} if brief.get("walls") else None
