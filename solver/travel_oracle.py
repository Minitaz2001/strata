"""Independent anchored exit-access travel on rectangular-room plans (matches the kernel to < 1 mm on the B plan).

Written by the local Nanbeige4.3-3B swarm from a plain-language spec (strata-sprints/s7_travel), graded on hidden
tests validated against a separate reference, then reviewed: two fixes, marked 'review fix'. Shares no code with the kernel or the solver.
"""
import math
import heapq

def anchored_travel(links, enclosures, room, sources, pitch=500.0):
    """
    Compute the exit-access travel (in mm) from `room` according to the
    specified floor-plan model.

    Parameters
    ----------
    links : list
        Each link is:
            (room_a, room_b, (ax, ay), (bx, by), open)
        where open is bool.
    enclosures : set
        Room ids that are exit-enclosure/stair rooms.
    room : str/object
        Room from which the requested maximum exit-access travel is measured.
    sources : list of (x, y)
        Points belonging to `room`.
    pitch : float, default 500.0
        Spacing between anchor points for open links.

    Returns
    -------
    float
        max over sources of min over nodes touching `room` of
        (Euclidean distance(source, node) + node's Dijkstra distance).
        Returns math.inf if no node touches `room`.
    """

    # ------------------------------------------------------------------
    # 1. Build all crossing-point nodes.
    # Each node stores:
    #   key: coordinate tuple (for deduplication)
    #   coord: (x, y)
    #   rooms: (room_a, room_b)
    # ------------------------------------------------------------------
    nodes = []          # list of dicts
    node_by_coord = {}   # coordinate -> node index, with tolerance-based dedupe

    def add_node(coord):
        # Use a small tolerance to merge numerically identical crossing points.
        # The problem uses exact geometric computations; a tolerance avoids
        # duplicate nodes caused by equivalent floating-point representations.
        found = None
        for idx, nd in enumerate(nodes):
            if math.hypot(nd["coord"][0] - coord[0],
                          nd["coord"][1] - coord[1]) <= 1e-9:
                found = idx
                break
        if found is not None:
            return found

        idx = len(nodes)
        nodes.append({"coord": tuple(coord), "rooms": None})
        node_by_coord[(round(coord[0], 12), round(coord[1], 12))] = idx
        return idx

    for link in links:
        room_a, room_b, p1, p2, open = link
        ax, ay = p1
        bx, by = p2

        dx = bx - ax
        dy = by - ay
        length = math.hypot(dx, dy)

        mid = ((ax + bx) / 2.0, (ay + by) / 2.0)

        anchors = [mid]

        if open:
            half_len = length / 2.0
            k = 1
            while k * pitch <= half_len + 1e-9:
                offset = k * pitch
                # Point at distance offset from midpoint along the segment.
                t = offset / length if length > 0 else 0.0
                x = mid[0] + t * dx
                y = mid[1] + t * dy
                anchors.append((x, y))
                # review fix 1: anchors lie on BOTH sides of the midpoint (the swarm emitted one side only)
                anchors.append((mid[0] - t * dx, mid[1] - t * dy))
                k += 1

        for anchor in anchors:
            # review fix 2: one node per crossing point of EACH link (the swarm merged coincident points of different
            # links and kept only the last link's rooms, cutting a shared anchor off from one side)
            nodes.append({"coord": tuple(anchor), "rooms": (room_a, room_b)})

    # ------------------------------------------------------------------
    # 2. Identify walkable rooms and exit nodes.
    # ------------------------------------------------------------------
    walkable_rooms = set()
    for r in links:
        if r[0] not in ("OUT",) and r[0] not in enclosures:
            walkable_rooms.add(r[0])
        if r[1] not in ("OUT",) and r[1] not in enclosures:
            walkable_rooms.add(r[1])

    exit_nodes = set()

    for idx, nd in enumerate(nodes):
        ra, rb = nd["rooms"]
        if rb == "OUT" or ra == "OUT" or ra in enclosures or rb in enclosures:
            exit_nodes.add(idx)

    # ------------------------------------------------------------------
    # 3. Build graph: nodes connected when they share a walkable room.
    # ------------------------------------------------------------------
    adj = [[] for _ in nodes]

    # Group nodes by room they touch.
    room_nodes = {}
    for idx, nd in enumerate(nodes):
        ra, rb = nd["rooms"]
        for r in (ra, rb):
            if r in walkable_rooms:
                room_nodes.setdefault(r, []).append(idx)

    for r, indices in room_nodes.items():
        # Connect every pair of nodes in this room with Euclidean distance.
        for i in range(len(indices)):
            i1 = indices[i]
            x1, y1 = nodes[i1]["coord"]
            for j in range(i + 1, len(indices)):
                i2 = indices[j]
                x2, y2 = nodes[i2]["coord"]
                w = math.hypot(x1 - x2, y1 - y2)
                adj[i1].append((i2, w))
                adj[i2].append((i1, w))

    # ------------------------------------------------------------------
    # 4. Multi-source Dijkstra from all exit nodes.
    # ------------------------------------------------------------------
    INF = math.inf
    dist = [INF] * len(nodes)
    pq = []

    for idx in exit_nodes:
        dist[idx] = 0.0
        heapq.heappush(pq, (0.0, idx))

    while pq:
        d, u = heapq.heappop(pq)
        if d > dist[u]:
            continue

        for v, w in adj[u]:
            nd = d + w
            if nd < dist[v]:
                dist[v] = nd
                heapq.heappush(pq, (nd, v))

    # ------------------------------------------------------------------
    # 5. For each source, find min over nodes touching `room` of
    #    source-to-node distance + node Dijkstra distance.
    #    Return the maximum over all sources.
    # ------------------------------------------------------------------
    # Collect node indices whose link touches the requested room.
    touching_nodes = set()
    for idx, nd in enumerate(nodes):
        if nd["rooms"][0] == room or nd["rooms"][1] == room:
            touching_nodes.add(idx)

    if not touching_nodes:
        return INF

    result = -INF

    for sx, sy in sources:
        best_for_source = INF
        for idx in touching_nodes:
            x, y = nodes[idx]["coord"]
            source_node_dist = math.hypot(sx - x, sy - y)
            total = source_node_dist + dist[idx]
            if total < best_for_source:
                best_for_source = total

        if best_for_source > result:
            result = best_for_source

    return result