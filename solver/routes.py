"""Simple routes through the room-link graph (depth-first, sorted by length).

Written by the local Nanbeige4.3-3B swarm from a plain-language spec (strata-sprints/s7_travel), graded on hidden
tests validated against a separate reference. Shares no code with the kernel or the solver.
"""
def simple_paths(adj, src, targets, max_len, allowed):
    """
    Enumerate simple routes from src through a room graph.

    Parameters:
        adj: dict mapping each room to a list of neighbouring rooms.
              (Undirected; both directions are present.)
        src: start room.
        targets: set of rooms where a route ends.
        max_len: maximum number of edges allowed in a route.
        allowed: predicate for intermediate rooms.

    Returns:
        A list of recorded paths sorted by (len(path), path).
    """
    recorded_paths = []

    def dfs(path):
        u = path[-1]

        # Record when reaching a target after at least one edge.
        # Do not continue past u.
        if len(path) > 1 and u in targets:
            recorded_paths.append(list(path))
            return

        # Stop if the current path exceeds max_len edges.
        # Since len(path) counts rooms, this permits at most max_len edges.
        if len(path) > max_len:
            return

        # Visit sorted neighbours, avoiding revisits and disallowed intermediate rooms.
        for v in sorted(adj.get(u, [])):
            if v in path:
                continue

            # Skip v only when it is not a target and not allowed.
            if v not in targets and not allowed(v):
                continue

            path.append(v)
            dfs(path)
            path.pop()

    dfs([src])

    # Return recorded paths sorted by (length, path).
    return sorted(recorded_paths, key=lambda p: (len(p), p))