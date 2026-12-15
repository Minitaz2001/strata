"""Independent re-derivations of the L0.9 IBC rules for the zero-trust verifier.

Written by the local Nanbeige4.3-3B swarm from plain-language specs (strata-sprints/s6_kernel/make_tasks.py), each
graded on hidden tests validated against a separate reference, then reviewed (one fix, marked below). They share no
code with the Rust kernel, so agreement between the two is evidence, not tautology.
"""


from collections import deque
from typing import List, Dict, Set, Tuple


def discharge_class(
    rooms,
    doors,
    stairs,
    exterior,
    stacks
):
    """
    Classify each stack according to the IBC 2021 1028.2 rules.

    Parameters
    ----------
    rooms : List[Dict]
        Each room: {"storey": int, "role": str}
        role may be:
          "enclosure", "passageway", "discharge_area", "access"
    doors : List[Tuple[int, int]]
        Undirected interior doors.
    stairs : List[Tuple[int, int]]
        Undirected stair connections between rooms on different storeys.
    exterior : List[Tuple[int, str]]
        Exterior doors: (room_index, kind), kind in {"exit", "untyped"}.
    stacks : List[List[int]]
        Each stack is a set/list of enclosure room indices.

    Returns
    -------
    List[str]
        One classification string per stack, in input stack order:
        "direct", "exception_asserted", "exception", "untyped", or "none".
    """

    n = len(rooms)

    # ------------------------------------------------------------------
    # Helpers / precomputation
    # ------------------------------------------------------------------

    # role_is_enc[i] -> True if room i is ENC (enclosure or passageway)
    role_is_enc = [
        room["role"] in {"enclosure", "passageway"}
        for room in rooms
    ]

    # Build adjacency structures.
    # door_adj: undirected doors
    door_adj = [[] for _ in range(n)]
    # stair_adj: undirected stairs
    stair_adj = [[] for _ in range(n)]

    for a, b in doors:
        door_adj[a].append(b)
        door_adj[b].append(a)

    for a, b in stairs:
        stair_adj[a].append(b)
        stair_adj[b].append(a)

    # exterior_kinds[i] = every kind of exterior door room i has (review fix: the swarm kept only the last one,
    # so a room with an asserted exit door AND an untyped door could lose its "direct" class by door order)
    exterior_kinds = [set() for _ in range(n)]
    for room, kind in exterior:
        exterior_kinds[room].add(kind)

    # ------------------------------------------------------------------
    # ENC-REACH(seeds)
    #
    # Start with ENC rooms among seeds, then traverse only through ENC rooms
    # using doors or stairs.
    def enc_reach(seeds):
        visited = set()
        q = deque()

        for s in seeds:
            if role_is_enc[s] and s not in visited:
                visited.add(s)
                q.append(s)

        while q:
            u = q.popleft()

            # doors between ENC rooms only
            for v in door_adj[u]:
                if role_is_enc[v] and v not in visited:
                    visited.add(v)
                    q.append(v)

            # stairs between ENC rooms only
            for v in stair_adj[u]:
                if role_is_enc[v] and v not in visited:
                    visited.add(v)
                    q.append(v)

        return visited

    # ------------------------------------------------------------------
    # DIRECT
    # ------------------------------------------------------------------
    # Rooms with an exterior door of kind "exit" are seeds.
    direct_seeds = [r for r in range(n) if "exit" in exterior_kinds[r]]
    DIRECT = enc_reach(direct_seeds)

    # ------------------------------------------------------------------
    # AREA-REACH(kinds, asserted_only)
    #
    # Start with non-ENC rooms having an exterior door whose kind is in kinds.
    # Grow through DOORS ONLY, staying on the same storey as the current room.
    # If asserted_only is True, only rooms with role "discharge_area" are used
    # (and starting rooms must themselves be "discharge_area").
    #
    # After obtaining the non-ENC region, GATES are ENC rooms sharing a door
    # with any room in that region. The final ENC-REACH(GATES) is returned.
    # ------------------------------------------------------------------
    def area_reach(kinds, asserted_only):
        # Determine starting non-ENC rooms with exterior door kind in kinds.
        # If asserted_only, require role == "discharge_area".
        start_rooms = []
        for r in range(n):
            if not role_is_enc[r]:
                if exterior_kinds[r] & set(kinds):
                    if asserted_only and rooms[r]["role"] != "discharge_area":
                        continue
                    start_rooms.append(r)

        # BFS/DFS over non-ENC rooms using doors only, same storey constraint.
        region = set()
        q = deque()

        for s in start_rooms:
            if s not in region:
                region.add(s)
                q.append(s)

        while q:
            u = q.popleft()

            for v in door_adj[u]:
                # Must be non-ENC, not visited, and same storey as u.
                if (
                    not role_is_enc[v]
                    and v not in region
                    and rooms[v]["storey"] == rooms[u]["storey"]
                ):
                    region.add(v)
                    q.append(v)

        # GATES: ENC rooms that share a door with a room of this region.
        gates = set()
        for r in region:
            for v in door_adj[r]:
                if role_is_enc[v]:
                    gates.add(v)

        # Result = ENC-REACH(GATES)
        return enc_reach(gates)

    # EXC_A and EXC
    EXC_A = area_reach(("exit",), True)
    EXC = area_reach(("exit",), False)

    # ------------------------------------------------------------------
    # UNTYPED
    #
    # ENC-REACH(rooms with exterior door kind "exit" or "untyped")
    # union AREA-REACH(("exit", "untyped"), False)
    untyped_seeds = [r for r in range(n) if exterior_kinds[r] & {"exit", "untyped"}]
    untyped_enc = enc_reach(untyped_seeds)
    untyped_area = area_reach(("exit", "untyped"), False)
    UNTYPED = untyped_enc | untyped_area

    # ------------------------------------------------------------------
    # Classify each stack
    # ------------------------------------------------------------------
    result = []

    for stack in stacks:
        stack_set = set(stack)

        # First applicable rule: direct
        if stack_set & DIRECT:
            result.append("direct")
            continue

        # exception_asserted
        if stack_set & EXC_A:
            result.append("exception_asserted")
            continue

        # exception
        if stack_set & EXC:
            result.append("exception")
            continue

        # untyped
        if stack_set & UNTYPED:
            result.append("untyped")
            continue

        # none
        result.append("none")

    return result

def single_exit_space(group, occupant_load, common_path_mm, sprinklered, rows):
    """
    Implements the IBC 2021 Table 1006.2.1 test for a space allowed ONE exit
    or exit access doorway.

    Parameters:
        group: The group identifier to search for in each row's "groups".
        occupant_load: Current occupant load (integer).
        common_path_mm: Common path length in mm.
        sprinklered: Boolean indicating whether the space is sprinklered.
        rows: List of dicts with keys:
            - "groups": list of group strings
            - "max_ol": maximum occupant load
            - "cp_unspr_le30": common-path limit when not sprinklered and load <= 30
            - "cp_unspr_gt30": common-path limit when not sprinklered and load > 30
            - "cp_spr": common-path limit when sprinklered

    Returns:
        bool: True if the space satisfies the test, False otherwise.
    """

    # Find the first row whose "groups" contains the requested group.
    for row in rows:
        if group in row["groups"]:
            # Occupant load must not exceed the row's maximum allowed load.
            if occupant_load > row["max_ol"]:
                return False

            # Determine the applicable common-path limit.
            if sprinklered:
                limit = row["cp_spr"]
            else:
                if occupant_load <= 30:
                    limit = row["cp_unspr_le30"]
                else:
                    limit = row["cp_unspr_gt30"]

            # A limit of None means not permitted.
            if limit is None:
                return False

            # Final common-path comparison.
            return common_path_mm <= limit

    # No matching row found.
    return False

def single_exit_story(
    story,
    groups,
    occupant_load,
    dwelling_units,
    travel_mm,
    sprinklered,
    r2,
    other_rows
):
    """
    Implement IBC 2021 1006.3.4 single-exit determination.

    Parameters
    ----------
    story : int
        Story number above the grade plane (1 = first).
    groups : list[str]
        Occupancy group strings on the story.
    occupant_load : int
        Occupant load for the story/group check.
    dwelling_units : int
        Number of dwelling units on the story.
    travel_mm : int
        Travel distance in mm.
    sprinklered : bool
        Whether sprinklers are installed.
    r2 : dict
        Rules dictionary with keys:
          max_story, max_dwelling_units, max_travel, requires_sprinklers.
    other_rows : list[dict]
        Rows containing story, groups, max_ol, and max_travel.

    Returns
    -------
    bool
        True if the story may have a single exit under the specified rules,
        otherwise False.
    """

    # Rule: empty occupancy groups -> False
    if not groups:
        return False

    # Table 1006.3.4(1): special R-2 / dwelling-unit case
    if set(groups) == {"R-2"} and dwelling_units > 0:
        return (
            1 <= story <= r2["max_story"]
            and dwelling_units <= r2["max_dwelling_units"]
            and travel_mm <= r2["max_travel"]
            and (sprinklered or not r2["requires_sprinklers"])
        )

    # Table 1006.3.4(2): general case
    for group in groups:
        # Find the first row for this story containing the group
        matching_row = None
        for row in other_rows:
            if row["story"] == story and group in row["groups"]:
                matching_row = row
                break

        # No valid row found for this group
        if matching_row is None:
            return False

        # Check occupant load and travel limits for the selected row
        if occupant_load > matching_row["max_ol"] or travel_mm > matching_row["max_travel"]:
            return False

    return True

def room_limits(group, sprinklered, occupant_load, data):
    result = {
        "travel_mm": None,
        "common_path_mm": None,
        "dead_end_mm": None,
        "travel_permitted": True,
    }

    # Special case: if group is None, leave everything None except travel_permitted
    if group is None:
        return result

    # Travel limit
    for row in data["travel"]["rows"]:
        if group in row["groups"]:
            selected_travel = row["spr"] if sprinklered else row["unspr"]
            result["travel_mm"] = selected_travel
            result["travel_permitted"] = selected_travel is not None
            break

    # Common path limit
    for row in data["single_exit_space"]["rows"]:
        if group in row["groups"]:
            if sprinklered:
                result["common_path_mm"] = row["cp_spr"]
            else:
                if occupant_load <= 30:
                    result["common_path_mm"] = row["cp_unspr_le30"]
                else:
                    result["common_path_mm"] = row["cp_unspr_gt30"]
            break

    # Dead end limit
    dead_end = data["dead_end"]
    if sprinklered and group in dead_end["sprinklered_groups"]:
        result["dead_end_mm"] = dead_end["sprinklered"]
    else:
        result["dead_end_mm"] = dead_end["base"]

    return result
