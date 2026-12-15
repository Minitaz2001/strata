"""Fold leftover filler rectangles into a neighbour when the union is a rectangle within the neighbour's area cap.

Written by the local Nanbeige4.3-3B swarm from a plain-language spec (strata-sprints/s7_travel), graded on hidden
tests validated against a separate reference. Shares no code with the kernel or the solver.
"""
def absorb_fillers(rects, fillers, caps):
    """
    Fold leftover filler rectangles into neighbouring rooms.

    Parameters
    ----------
    rects : dict
        id -> [x0, y0, x1, y1] axis-aligned rectangles.
    fillers : set
        ids of leftover filler rectangles.
    caps : dict
        id -> maximum allowed area for rooms in caps.
        Rooms not present in caps are unlimited.

    Returns
    -------
    (rects_copy, merged_pairs)
        rects_copy : dict id -> [x0, y0, x1, y1]
            A copy of the input rectangles after absorption.
        merged_pairs : list of (f, r)
            Pairs in the order merges occur.
    """

    # Work on a copy; never mutate the input rectangles.
    rects_copy = {rid: list(rect) for rid, rect in rects.items()}
    merged_pairs = []

    # Process fillers in sorted order.
    for f in sorted(fillers):
        # A filler may not exist in the current rectangle copy.
        if f not in rects_copy:
            continue

        fr = rects_copy[f]

        # Candidate rooms r must be present, not fillers, and not f itself.
        # Iterate in sorted order so ties resolve to the first sorted id.
        best_r = None
        best_area = None

        for r in sorted(rects_copy.keys()):
            if r == f or r in fillers:
                continue

            rr = rects_copy[r]

            # Check whether f and r share a FULL edge.
            same_y = (fr[1] == rr[1] and fr[3] == rr[3])
            vertical_edge = (rr[2] == fr[0] or fr[2] == rr[0])

            same_x = (fr[0] == rr[0] and fr[2] == rr[2])
            horizontal_edge = (rr[3] == fr[1] or fr[3] == rr[1])

            if not (same_y and vertical_edge or same_x and horizontal_edge):
                continue

            # Build the union rectangle.
            if same_y and vertical_edge:
                union = [
                    min(fr[0], rr[0]),
                    fr[1],
                    max(fr[2], rr[2]),
                    rr[3],
                ]
            else:  # same_x and horizontal_edge
                union = [
                    fr[0],
                    min(fr[1], rr[1]),
                    fr[2],
                    max(fr[3], rr[3]),
                ]

            union_area = (union[2] - union[0]) * (union[3] - union[1])

            # Respect caps for rooms that have a cap.
            if r in caps and union_area > caps[r]:
                continue

            # Choose smallest union area; ties go to earlier sorted id.
            if best_area is None or union_area < best_area:
                best_area = union_area
                best_r = r

        # If a valid neighbour was found, absorb f into it.
        if best_r is not None:
            fr = rects_copy[f]
            rr = rects_copy[best_r]

            same_y = (fr[1] == rr[1] and fr[3] == rr[3])
            vertical_edge = (rr[2] == fr[0] or fr[2] == rr[0])

            same_x = (fr[0] == rr[0] and fr[2] == rr[2])
            horizontal_edge = (rr[3] == fr[1] or fr[3] == rr[1])

            if same_y and vertical_edge:
                new_rect = [
                    min(fr[0], rr[0]),
                    fr[1],
                    max(fr[2], rr[2]),
                    rr[3],
                ]
            else:  # same_x and horizontal_edge
                new_rect = [
                    fr[0],
                    min(fr[1], rr[1]),
                    fr[2],
                    max(fr[3], rr[3]),
                ]

            rects_copy[best_r] = new_rect
            del rects_copy[f]
            merged_pairs.append((f, best_r))

    return rects_copy, merged_pairs