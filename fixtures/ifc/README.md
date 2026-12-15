IFC4 written by `bimcraft-cli` (BIMCraft 1.0.0-pre.1, IPedrax/BIMCraft @ 59b9c9b, MIT OR Apache-2.0) from its built-in sample
house (`run --sample --save house.ifc`); the second file is the same project after `delete {"ids": [100016]}` (an interior
door). Used by `verify/oracle.py` check 15.

`walkup_e2e.zip`: the 4-storey walk-up an architect agent authored in BIMCraft for the 2026-12-15 end-to-end audit
(`it3.ifc`, its third design iteration), plus five revisions made as BIMCraft command edits of that same project
(`e_<name>.txt` -> `e_<name>.ifc`, so GUIDs persist): move the Stair 1 doors 250 mm, narrow the exit-passageway street door
to 764 mm clear, delete it, combine units 4A + 4B, rename unit 4B to 4C. Used by `verify/oracle.py` check 16.
