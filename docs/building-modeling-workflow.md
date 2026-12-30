# Modeling a Building with an Agent: Working Rules

How an agent takes a real building from source files to a native Revit model without rework.
Read this before the first element. For the element contract (axes, levels, `sync_key`, tolerances, audit codes) see
[agent-cad-guideline.md](agent-cad-guideline.md).

The rules come from modeling a real multi-storey building: BIMCraft, then `bimmux`, then an existing Revit project.
Most of the time was lost on three things: data lost silently between tools, checks that looked at the wrong
representation, and assumptions that should have been one question.

## The short version

1. Settle sources, datum and scope **before** modeling. Ask the open questions in one message.
2. Choose the right authoring path before touching the model (BIMCraft + `bimmux apply` vs surgical edits in a detached Revit copy).
3. Fix geometry in the authoring source. Never repair it by hand in Revit when using BIMCraft as the source of truth.
4. After **every** conversion, compare the result with what went in. "No errors" is not proof.
5. Check contacts and gaps, not only clashes. Look at the pictures.
6. Transfer to a **copy** of the Revit file first, then to the working file after approval.
7. Touch only what was approved. Prove that everything else stayed the same.

## Choosing the authoring path

Pick the authoring path based on how much of the model is changing:

- **New buildings, full rebuilds (> 40 % rework), and rapid option studies:** author in BIMCraft and transfer via `bimmux apply`.
  You get fast 15–30 s iteration cycles and automated geometry QA (`audit`, `clash --gaps`, `render`) outside Revit before committing anything.
- **Targeted surgical edits to an existing working Revit model (< 20–30 % of elements):** edit directly in a detached copy of the Revit model.
  This preserves existing `ElementId`s, native `.rfa` families, manual curtain grids, tags, dimensions, and rooms. Use `bimmux` as read-only QA (`bimmux compare`, `bimmux clash --gaps`, `bimmux audit`, `bimmux render`) until full diff-only sync is applicable.
- **Protections before and after every edit:** keep native project families protected with `--families existing` (the default on `plan` and `apply`), never move `Copy/Monitor` levels, and diff room counts/areas and shared parameters before and after every change.

---

## 1. Before modeling

### Sources

List every source with its date and what it is trusted for (plan, heights, facade, materials).
When two sources disagree, do not average them and do not pick silently. Write down the conflict, propose the newer source,
and get a decision if the choice changes geometry. Keep the decisions next to the model, so the next agent does not ask again.

### Datum

Do this first. An error here moves everything.

- Read the project base point: `bimmux doctor` shows its X, Y, Z shift and rotation. Internal Z may not be zero at elevation ±0.000.
  `plan` and `apply` warn when the point is shifted, and `plan` warns when all levels differ by the same height. Do not ignore these warnings.
- Write down one formula, for example `internal Z = elevation + 500`, and use elevations everywhere else in the script.
- Check X and Y against at least two grid lines, and Z against one level and one slab top in the target model.
- Know which `--origin` each tool uses. `bimcraft read` defaults to `internal`, `pull` defaults to `project_base`.

### Questions to ask once

Ask only what changes the result, in one message, with a recommended answer for each:

- Which source wins where they disagree?
- What is the scope? What must not be touched: neighbouring buildings, linked files, levels, existing views?
- Which existing families and types must be reused?
- For each storefront: how many doors, single or double leaf, which cell, which way they open?
- Which classification and parameters are filled in, and which stay empty on purpose?
- Who approves, and at which points?

Decide the rest yourself and state the assumption.

### Neighbours

Load adjoining buildings, the parking level and stairs as read-only context from the start. Check openings above and below
every stair and shaft before you draw the slab.

---

## 2. Modeling

- **One source of truth.** Keep a generator script or the authoring file. A manual fix in Revit is lost, or doubled, at the next transfer.
  If `bimmux` cannot carry something, report the defect instead of patching the target.
- **Explicit `sync_key` for every element, levels and grids included.** In BIMCraft, set the `bimmux_sync_key` parameter.
  Without it the key comes from an internal id, which changes when the element is recreated.
  BIMCraft levels and grids cannot carry parameters: `bimcraft read` builds their keys from the name, so do not rename them
  after the first transfer.
- **Bind vertical extents to levels.** Use `top_level` + `top_offset`, so that walls and columns end at the underside of the slab.
  Do not rely on default heights.
- **Let layers touch.** Structure, insulation, cladding, reveal and frame share faces. Every free edge of insulation needs
  a lining or a frame.
- **Size from the real opening,** not from the bounding box of a neighbour or from the same opening on another floor.
- **One family per real object.** Do not merge a storefront and its door into one family.
- **Give every solid its material** and compare it with the source by name and by picture. Similar tones are easy to mix up.
- **Set the IFC class in `extensions.ifc.class`,** for example `"IfcCovering"`. Do not write it through a parameter name:
  Revit parameter names depend on the interface language.
- **Doors need a plan symbol:** leaf and 90° arc, on the side where the door opens.

### Storefronts with doors

- Model a curtain wall. Each door goes into its own cell and replaces the panel.
- Every glass cell has a mullion or frame on all four sides. The only bottom mullion to remove is the one under a door.
- A double-leaf door is **one** door element, not two elements side by side.
- If a storefront stands in front of a backing wall, that wall needs its own plain opening.
- Turn off room bounding on the storefront when the backing wall already bounds the room.

### Site model

- **Ground surfaces share vertices.** Split the plot into areas from one common set of lines and take every height from one
  function. Otherwise neighbouring surfaces get gaps, overlaps and small steps.
- **The site boundary follows the terrain.** Use `property_line`: one closed strip of constant height and zero thickness.
  A strip drawn straight between the corners of the plot leaves the ground: 180 mm on a nearly flat plot.
  From BIMCraft, `bimmux` lays it on the toposolids of the same model. In other sources, give each point its height
  and add points where the ground bends.
- **Building footprints must not overlap in plan:** above ground, overhangs and the underground part. An area that is counted twice
  changes the building area.
- **Revit's own property line has no 3D geometry** and does not get into IFC.

### Regulated models (permits, expert review)

- Read the text of the requirement, the table of classes and the table of clash checks. Then open the regulator's sample file and
  measure it. If the sample contradicts the text, follow the text, write down the contradiction and tell the user.
- Before you fix an overlap, check whether the requirement compares these two groups of elements at all.
- A passed IDS check is not proof of geometry: IDS reads classes and properties, not positions.

### Working in BIMCraft

- Curtain walls are placed by a face line, not by the centre. Calculate the line from the face you need.
- A plain hole in a wall is a window family without forms. It reaches Revit as an opening, not as a window.
- Read the warning `BIMCRAFT_WALL_LOCATION_LINE`: the converter could not find the middle of that wall, so it may be shifted.
- Turn wall joining off when the ends are already exact.
- In family forms on the `xz` plane, `from` and `to` run along **-Y**.
- Curtain wall doors have no leaf and arc on the BIMCraft plan. This is a drawing limit: check the symbol in the IR or in Revit.
- A rebuild overwrites the `.bimc` file. Tell the user before they edit it by hand.

---

## 3. Checking

### Look at the right representation

The model exists several times: authoring file, IR, viewer, Revit. Each step can lose something.
A clean picture in the authoring tool says nothing about the IR.

| Step | Compare | Typical loss |
| --- | --- | --- |
| Source files to authoring model | Overlay plan and section on the source | Wrong datum, outdated source |
| Authoring model to IR | `bimmux bimcraft read --verify` for number, boxes and volumes; materials by hand; read `diagnostics` and the skipped list | Skipped element types, profile replaced by a box, default height |
| IR to viewer | `bimmux render` of the same IR | Openings or voids not cut |
| IR to Revit | `bimmux verify model.ir.json`: bounding box, volume and material by `sync_key`; read the skipped list | Shifted elements, empty families, merged materials |
| Any tool to IFC | Open the **IFC itself**: classes, positions, property sets | A class replaced by a proxy, elements shifted by the level height, a missing property set |

Read the reasons in the skipped list. "No differences" says nothing about a skipped element.

Pass criterion used in practice: position within 1 mm, volume within 0.5 %.

### Clashes and gaps

- `bimmux clash` finds overlaps. It does not prove that parts touch: a 150 mm hole passes with zero clashes.
- `bimmux clash --gaps` finds near misses: walls and columns below a slab, wall to wall, wall to column, frame to opening.
  It also lists ordinary distances, for example from a door to the next wall. Read each group, then put the intended pairs in `--ignore-gaps`.
- Measure the distance from each face of a new element to its neighbours and state it in mm.
- Cut sections through every typical node with `bimmux render --section`, `--plan-cut` and `--crop`: slab edge, window head and sill, storefront, parapet, stair, junction with the neighbour.
- Do not trust a report without testing it once: put in a known clash and a known gap and see that both are found.

### Pictures

- Take at least a plan and a section or 3D close-up of the changed node with its neighbours, after the **last** edit. Open every picture.
- Hide reference drawings and imports on check views. Their lines look like defects of the model.
- If a view looks odd, check the camera and the crop before you blame the model.
- **Derived area zones (`bimmux zones derive`):** after generating gross/net storey envelope zones (`IPMS 1` / `IPMS 2` or local area schemes), **always inspect the generated zone polygons visually** overlaid on walls, slabs, and shafts (via `bimmux render --plan-cut <Z> --show-zones` or 3D highlight in Cockpit, opening every captured PNG) before applying to Revit or reporting area figures — verify no balconies/canopies were over-included, no shafts/voids were missed, and every boundary loop is closed.

### Spatial audit & opt-in KPI gating

- `bimmux audit` also flags spatial issues automatically:
  - `ROOM_UNENCLOSED` — a room has neither a valid closed boundary nor a positive declared area (check `room_bounding: false` on storefronts/partitions or add a room separator).
  - `ROOM_NO_FLOOR_BELOW` — a room placement point falls outside every floor slab on its level or inside a slab opening/shaft.
  - `AREA_SCHEME_OVERLAP` — two `kind: "area"` zones in the same `(level, area_scheme)` overlap by more than `0.25 m²`, which would double-count floor area.
- **Opt-in KPI / TEP gating (strictly on user request):** `bimmux metrics` supports thresholds (`min`, `max`, `warn_below`, `warn_above`), per-storey deltas (`--prev prev.ir.json`), and exit-code gating (`--fail-on fail`) for any metric — gross/net floor area, parking stall count (`agg: count`), unit count, or glazing ratio.
  **Do not enforce target KPI limits by default.** Enable `--fail-on` or add `min`/`max` target bounds only when the user explicitly asks to track or guard specific project targets during design.
- **Federated multi-building tracking (`.bimmux/project.yaml`):** for complexes with multiple authoring models (e.g. separate `.bimc` files and shared context `.ifc`), declare them in `.bimmux/project.yaml` so Cockpit aggregates metrics across all buildings and lets the user switch scope per source:

```yaml
schema: bimmux.project/1
sources:
  - id: building-a
    path: ./building-a.bimc
    watch: true
  - id: building-b
    path: ./building-b.bimc
    base_offset: [32000, 0, 0]
    watch: true
  - id: parking-context
    path: ./parking.ifc
    role: reference
```

### Definition of done for a floor

- [ ] Every wall and column reaches the slab above.
- [ ] Slab openings match stairs and shafts above and below.
- [ ] No unexpected clashes. Gaps are measured or intended.
- [ ] Ceilings follow the real wall outline, and none are placed in shafts.
- [ ] Glass has frames on all sides. Doors open the right way, handles are on the outside.
- [ ] Materials match the source.
- [ ] Junctions with neighbouring buildings are checked in plan and section.

---

## 4. Transfer to Revit

1. **Same version everywhere.** Run `bimmux --version`, `bimmux doctor` and `bimmux update --check`. An add-in update waits
   until Revit is closed; then run `bimmux update --apply-pending`. Make sure the converter you call is the one you updated.
2. **Copy the file** and work on the copy, outside the working folder.
3. **Take a snapshot** of all model elements: id, type, bounding box, volume, room area, number of warnings.
4. **Plan.** Read every `create`, `update` and `delete`. An unexpected line means stop.
5. **Apply.** Large models go in parts. After an interruption, repeat the same command.
6. **Plan again.** Everything must be `noop`.
7. **Compare the snapshots.** Only the intended elements differ, and there are no new warnings.
8. **Compare with the IR:** `bimmux verify model.ir.json` must pass. Then look at plan, section and 3D.
9. **Show the user** and wait for approval.
10. **Repeat on the working file** with a backup. The result must match the copy.

### Transferring only a part

- Keep the full IR and choose the part by key: `bimmux plan model.ir.json --only "arch/L1/*"`, then `apply` with the same mask.
  Host walls, inserts, levels, types, materials and families are added by themselves; `plan` lists them separately.
- With `--only`, `--prune` deletes only tracked elements whose key matches the mask.
- **Never use `--prune` with a hand-cut IR.** It deletes every tracked element of that `source.id` that is missing from the file.
- If new elements replace old ones under other keys, delete the old ones explicitly by id. Check the family name first,
  and stop if Revit deletes more than you listed.
- Look for tags and dimensions on the old elements: they have to be placed again.

### Existing Revit files

- Copied and monitored levels belong to coordination. Do not move them; the user decides. Until then use offsets.
- By default (`--families existing`), `plan` and `apply` never overwrite an existing Revit family that was not created by `bimmux` — they reuse the native family as-is and warn with `NATIVE_FAMILY_GEOMETRY_DIFF` if its bounding box or origin differs from the incoming IR by more than 5 mm. Pass `--families new` to block name collisions with `NATIVE_FAMILY_COLLISION`, or `--families replace` only when you explicitly want to overwrite a native family.
- `plan` reports any elements marked `lossy` (simplified during conversion), and `apply` refuses before the first Revit write with `REVIT_LOSSY_BLOCKED` unless you fix the source or explicitly pass `--allow-lossy`.
- Load structural column families into the target file before `apply`.
- Do not press "load" on an unsigned add-in prompt for the user. That is their decision, unless their own rules (for example `AGENTS.md`) already allow it.
- Before closing Revit, check for unsaved changes. Close it normally, never by killing the process.
- Remove temporary views, or roll them back after the pictures are taken.

### Revit family limits

- `JoinGeometry` and solid-solid cuts are not allowed in ordinary families.
- Combined forms share one material. To keep materials apart, use separate combinations, each with its own copy of the void.
- `NewBlend` needs the top profile drawn at the top elevation.

---

## 5. Reporting

- Say which files changed and which did **not**. A new tool feature does not change the model until the model is rebuilt with it.
- Separate "checked" from "assumed". State numbers, not "looks good".
- Report problems you did not cause, for example a missing porch under a door, as a question.
- When a tool is at fault, record version, steps, expected and actual result, and the workaround.
  Reproduce it on the raw tool output, not on a file your own script has changed.
- Remove a workaround once the fix is released. Test this: run the raw tool and compare it with the patched result.
