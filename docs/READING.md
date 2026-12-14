# What to steal from the literature

## The shared object is the interface

[Paoluzzi, Shapiro and DiCarlo, Regularized arrangements of cellular complexes](https://arxiv.org/abs/1704.00142) · [local paper](reading/lar.pdf). The important move is to partition space once so independently specified geometry shares lower-dimensional cells. Our global coordinate product implements that idea only for axis-aligned planes. It deliberately over-fragments. A local arrangement is the obvious replacement when a door head starts splitting unrelated rooms.

[Paoluzzi et al., Topological computing of arrangements with (co)chains](https://arxiv.org/abs/1911.08130) · [local paper](reading/chains.pdf). This is the most direct precedent for the export contract. Treat the operators themselves as reusable data. An exterior skin is a sum of oriented volume boundaries. The same signed interface relation gives temperature differences by transposition. The paper's general arrangement algorithms go well beyond the restricted box compiler here.

[Jabi and Chatzivasileiadi, Topologic](https://orca.cardiff.ac.uk/id/eprint/132847/1/Topologic.pdf) and [Jabi, Linking design and simulation using non-manifold topology](https://doi.org/10.1080/00038628.2015.1117959). Architectural precedent for sharing surfaces between spaces and building multiple analyses on their topology. We keep circulation separate from geometric adjacency. Two rooms can share a thermal interface and have no door. The original IFC also supplies virtual boundaries that separate room names without a solid partition.

## What should remain exact

[Shewchuk, Robust Predicates](https://www.cs.cmu.edu/~quake/robust.html) · [local technical note](reading/predicates.html). Branches that decide topology are particularly sensitive to roundoff. This kernel limits the domain so integer order, equality and bounded wide products suffice. Introducing diagonal walls introduces intersection construction as a separate problem. Rounding each independently computed intersection to the nearest millimetre would break this contract.

[CGAL 2D Arrangements manual](https://doc.cgal.org/latest/Arrangement_on_surface_2/index.html) and [observer callbacks](https://doc.cgal.org/5.4/Arrangement_on_surface_2/classCGAL_1_1Arr__observer.html). A useful precedent for the next implementation. Split events have a before and after, and the algorithm knows which old face produced which children. Record that event while it is known. A later nearest-face lookup discards information available during the operation.

## Stable names and a second representation

[Ondsel, FreeCAD’s topological naming problem](https://www.ondsel.com/blog/toponaming-problem-is-history/) · [local essay](reading/naming.html). A persistent reference must survive a parametric change. Here the bathroom plane and door share a source parameter, and door coverage is checked after compilation. That handles movement. Splitting the support into multiple valid child patches still requires an explicit descendant policy. Room pair alone is not unique.

[Matt Keeter, Fidget](https://www.mattkeeter.com/projects/fidget/) · [local essay](reading/fidget.html), and [libfive](https://libfive.com/) · [local overview](reading/libfive.html). These are precedents for programmable geometry and a small kernel with multiple front ends. A field representation is attractive for freeform geometry. Before admitting it as a replacement for a planar patch, require a repeatable mapping back to the oriented neighboring cells, area and attachment references.

[Crane et al., Digital Geometry Processing with Discrete Exterior Calculus](https://ddg.cs.columbia.edu/). The topological difference operator and geometric or material weights play different roles. Our scalar network uses a diagonal conductance per interface. It is a simple graph discretization with assumed U-values, not a general DEC heat solver.

## The next discriminating test

Split the support under an existing door into two collinear children. First keep both children in the same room pair and verify aggregate aperture area is invariant. Then change one child to a third room. Compilation must flag the conflicting patch before accepting the edit. Finally rotate this fixture off-axis and demand the same results. The first two pass in the aperture_straddles_split test. The last one forces a genuinely new arrangement algorithm.

The Opus review prompted the independent ring, divergence, edge-contact and door-coverage checks. The local copies are for reading in this workspace. Cardiff and CGAL returned HTTP 403 on file download, so their entries are links. The portable archive contains citations only.

