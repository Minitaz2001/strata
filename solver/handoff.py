"""Pure geometry of the solver -> BIMCraft handoff (S9).

Written by the local Nanbeige swarm from the specs in strata-sprints/s9_bim/make_tasks.py and graded on hidden tests
(all four passed on the first wave); kept as generated. `wall_runs`: wall runs of a rectangular plan, typed by the rooms on
their two sides; `door_slot`: a door slid into the clear span its thick walls leave; `window_slot`: a window placed
between what is already on an edge; `room_groups`: rooms joined by open links, as one room each.
"""


# --- S9A_wall_runs (swarm, hidden 5/5)
def wall_runs(rects, virtual):
    """
    Find wall runs of a rectangular floor plan.

    Parameters:
        rects: dict room id -> (x0, y0, x1, y1)
                integer rectangle; x0 < x1, y0 < y1; rectangles tile part
                of the plane without overlapping.
        virtual: set of frozenset({a, b}) pairs of room ids joined by an open link
                 (no wall between them).

    Returns:
        List of wall-run tuples sorted with Python's sorted():
        (orient, line, a, b, lo, hi)
    """

    # Precompute sorted room order for point lookup.
    sorted_room_ids = sorted(rects)

    def room_at(px, py):
        """Return the room containing (px, py), or None if outside all rooms."""
        for rid in sorted_room_ids:
            x0, y0, x1, y1 = rects[rid]
            if x0 < px < x1 and y0 < py < y1:
                return rid
        return None

    # Collect all boundary coordinates.
    XS = sorted({v[0] for v in rects.values()} | {v[2] for v in rects.values()})
    YS = sorted({v[1] for v in rects.values()} | {v[3] for v in rects.values()})

    candidates = []

    # Generate horizontal candidates first:
    # y ascending, then consecutive pair (a, b) of XS ascending.
    for y in YS:
        for i in range(len(XS) - 1):
            a = XS[i]
            b = XS[i + 1]
            m = (a + b) / 2
            lo = room_at(m, y - 0.5)
            hi = room_at(m, y + 0.5)
            candidates.append(('h', y, a, b, lo, hi))

    # Then generate vertical candidates:
    # x ascending, then consecutive pair (a, b) of YS ascending.
    for x in XS:
        for i in range(len(YS) - 1):
            a = YS[i]
            b = YS[i + 1]
            m = (a + b) / 2
            lo = room_at(x - 0.5, m)
            hi = room_at(x + 0.5, m)
            candidates.append(('v', x, a, b, lo, hi))

    # Filter candidates.
    kept = []
    for seg in candidates:
        orient, line, a, b, lo, hi = seg

        # Skip when no wall / same room / virtual open link.
        if lo == hi:
            continue
        if lo is not None and hi is not None and frozenset((lo, hi)) in virtual:
            continue

        kept.append(seg)

    # Merge kept segments in generation order.
    merged = []
    for seg in kept:
        orient, line, a, b, lo, hi = seg

        if merged:
            prev_orient, prev_line, prev_a, prev_b, prev_lo, prev_hi = merged[-1]

            if (
                prev_orient == orient
                and prev_line == line
                and prev_b == a
                and prev_lo == lo
                and prev_hi == hi
            ):
                # Merge: keep previous a, take current b.
                merged[-1] = (
                    orient,
                    line,
                    prev_a,
                    b,
                    prev_lo,
                    prev_hi
                )
                continue

        merged.append(seg)

    # Return sorted with Python's sorted().
    return sorted(merged)


# --- S9B_door_slot (swarm, hidden 4/4)
def door_slot(lo, hi, pos, leaf, cut_lo, cut_hi, jamb=25):
    """
    Place a door leaf inside the clear span of a wall edge.

    Parameters:
        lo, hi: wall edge endpoints along the wall (lo < hi)
        pos: requested centre position of the door leaf
        leaf: width of the door leaf
        cut_lo: cut taken at the lo end by the wall
        cut_hi: cut taken at the hi end by the wall
        jamb: additional clearance required at each jamb (default 25)

    Returns:
        pos moved to the least necessary position so the whole leaf lies
        inside the clear span, or None if the clear span is too short.
    """
    # Compute the clear span after cuts and jamb allowance
    start = lo + cut_lo + jamb
    end = hi - cut_hi - jamb

    # If the clear span cannot contain the leaf, return None
    if end - start < leaf:
        return None

    # Centre must lie within the allowable interval so the whole leaf fits
    min_center = start + leaf / 2
    max_center = end - leaf / 2

    # Clamp pos to the allowable interval, moving it the least
    if pos < min_center:
        return min_center
    if pos > max_center:
        return max_center

    return pos


# --- S9C_window_slot (swarm, hidden 4/4)
def window_slot(a, b, width, busy, gap=150, step=50):
    """
    Return the free candidate centre c for a window, or None if no free candidate exists.

    Parameters:
        a, b: wall edge endpoints
        width: window width
        busy: list of (lo, hi) intervals already occupied
        gap: clearance required between window and busy intervals
        step: spacing between candidate centres

    Returns:
        The free candidate c nearest to (a + b) / 2; on ties, the smaller c.
        Returns None if no candidate is free or no candidates exist.
    """
    middle = (a + b) / 2.0
    half_width = width / 2.0

    # Candidate centres exactly as specified by the range.
    start = int(a + width / 2)
    stop = int(b - width / 2) + 1

    best = None
    best_distance = None

    for c in range(start, stop, step):
        free = True

        # Check against every occupied interval.
        for lo, hi in busy:
            left_clear = c + half_width + gap <= lo
            right_clear = c - half_width - gap >= hi

            if not (left_clear or right_clear):
                free = False
                break

        if free:
            distance = abs(c - middle)

            # Choose nearest to middle; tie-break with smaller c.
            if (
                best is None
                or distance < best_distance
                or (distance == best_distance and c < best)
            ):
                best = c
                best_distance = distance

    return best


# --- S9D_room_groups (swarm, hidden 4/4)
def room_groups(areas, virtual):
    """
    Groups rooms joined by open links.

    Parameters:
    areas: dict mapping room id -> area (number)
    virtual: iterable of 2-element sets/frozensets of room ids joined by an open link

    Returns:
    list of groups. Each group is a list of room ids sorted by:
        1. area descending
        2. room id ascending
    The groups themselves are sorted by their first element.
    """
    # Union-Find setup over all rooms present in areas
    parent = {room: room for room in areas}
    size = {room: 1 for room in areas}

    def find(x):
        while parent[x] != x:
            parent[x] = parent[parent[x]]  # path compression
            x = parent[x]
        return x

    def union(a, b):
        ra, rb = find(a), find(b)
        if ra == rb:
            return
        # Union by size
        if size[ra] < size[rb]:
            ra, rb = rb, ra
        parent[rb] = ra
        size[ra] += size[rb]

    # Build connected components from valid links
    for link in virtual:
        if len(link) != 2:
            continue
        a, b = link
        if a in areas and b in areas:
            union(a, b)

    # Collect rooms by their connected-component root
    groups_by_root = {}
    for room in areas:
        root = find(room)
        groups_by_root.setdefault(root, []).append(room)

    # Sort each group by area descending, then room id ascending
    result = []
    for members in groups_by_root.values():
        result.append(sorted(members, key=lambda r: (-areas[r], r)))

    # Sort groups by their first element
    result.sort(key=lambda group: group[0])

    return result
