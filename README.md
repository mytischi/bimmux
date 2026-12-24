# bimmux

An agent-first CLI for Revit. It brings in models from Rhino, Blender, SketchUp, IFC and other software, so you don't have to model them again.

You describe the task to your AI assistant, and the assistant runs bimmux. You can also run every command yourself.

[Download](https://github.com/mytischi/bimmux/releases/latest) | [Website](https://archplusplus.com/bimmux/) | Revit 2024–2026, Windows

![Example house in bimmux Cockpit, with areas and volumes on the right](docs/images/cockpit.png)

## What it makes easier

- **Design changes.** Run the transfer again, and bimmux updates the same Revit elements. No duplicates to clean up.
- **Trust in the result.** You see what will be added, changed or deleted before anything is written. Afterwards, bimmux can compare Revit with the source model.
- **Coordination.** It finds clashes in your model or in Revit with its links, and exports them to BCF.
- **Areas and volumes.** It calculates them from the model and compares them with the previous version.
- **Issuing documents.** It exports sheets, models and schedules to PDF, DWG, IFC and CSV in one go.

<img src="docs/images/clashes.png" alt="Three clashes highlighted in red" width="560">

## Install

Paste this into PowerShell. No administrator rights needed.

```powershell
irm https://raw.githubusercontent.com/mytischi/bimmux/main/install.ps1 | iex
```

Then restart Revit and your AI assistant.

Rhino, Blender and SketchUp models need [Python 3](https://www.python.org/downloads/). Install it first, then run the command above. For Rhino, also run `pip install rhino3dm pyyaml`.

## Try it

Open a copy of your project in Revit and ask the assistant:

> Bring tower.3dm into the open Revit model with bimmux. Show me the changes before you apply them.

To protect a working file from changes, ask the assistant to lock it with `bimmux guard`.

## What you get in Revit

| Source | Result |
| --- | --- |
| BIMCraft | Walls, floors, stairs and other native elements, with parametric families |
| Rhino | Walls, floors, roofs, columns and beams from lines, outlines and points, matched by layer. Solids arrive as shapes |
| Blender | Walls and floors from curves. Meshes arrive as shapes |
| SketchUp, IFC, OBJ, STL, GLB | Shapes sorted by Revit category |
| Python scripts, including those your assistant writes | Any native element bimmux supports |

A shape has a category and can be scheduled, but you cannot edit it like a wall.

## Learn more

- [Modeling a building with an assistant](docs/building-modeling-workflow.md)
- [Installation details and commands](docs/commands.md)
- [Guide for AI assistants](skill/SKILL.md)
- [How bimmux is built](docs/development.md)
- [Report a problem](https://github.com/mytischi/bimmux/issues)

MIT License. Part of [{arch++}](https://archplusplus.com/).
