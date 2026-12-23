# Milestone 5: creating layers

Status: proposed on 2026-12-23. Nothing is built yet.

Ponte can change the layers of a design, but not add or delete any. After this milestone, people and
agents can create layers and whole screens, with the undo, checks and `.ponte` files that edits have
now. It serves two goals of `ARCHITECTURE.md`: direct editing without tokens, and design generation.

Phases are named 5.1 to 5.5, because Milestones 3 and 4 both have a "Phase 13" at the moment.

## What stands in the way today

Read in the code of `main` with #54 and `claude/shader-fills`:

| Where | What it assumes |
|---|---|
| `FigDocument` (`ponte-fig/src/scene.rs`) | `guid_to_idx`, `pages` and `internal_canvas` are positions in `nodes`, so removing a layer would shift them |
| `Prop` (`ponte-doc/src/edit.rs`) | An undo step swaps values of a layer that exists before and after it |
| `Document::shown_by`, `component_edits` (`document.rs`) | Edits never add a copy of a component, and never move a layer to another parent |
| `NodePatch` (`file.rs`) | A saved list of children only counts if it has exactly the children of the design |
| `child_override_id` (`ponte-fig/src/instance.rs`) | Layers are told apart by `override_key`. A duplicate that keeps it would share the changes of a copy with its original |
| `Edit` (`ponte-core/src/edit.rs`) | No edit for auto-layout direction, alignment, hug and fill, strokes, or font and text size |
| `LibraryIndex`, `ImageCache` | A library is only an index of names, and pictures come from one `.fig` |
| `PonteApp::selected` | One layer at a time, so there is nothing to group |

## Phases

Each phase is a pull request of its own that is useful without the next one, except 5.1, which only
tests use.

### 5.1 Layers that come and go

In `ponte-core`, `ponte-fig` and `ponte-doc`. Nothing in the app or for agents yet.

- **Edits:** `create` (frame, rectangle, ellipse, text), `duplicate`, `delete` and `reparent`. Several
  edits can be one undo step, which grouping needs.
- **`FigDocument`:** one function to insert and one to remove a layer. Only they touch the positions.
  The order of all other layers is the same again after an undo.
- **Undo:** a new kind of change swaps a whole layer in and out.
- **GUIDs:** each open document takes a random session number that the design does not use. The app and
  an agent can then create layers at the same time, and so can several people later.
- **`.ponte` files:** a created layer is saved with its parent and the sibling before it, not only in a
  list of children, so it keeps its place when the design is exported again. A duplicate names the
  layer it comes from, so outlines and pictures stay in the `.fig`. Such files are version 2. Files
  without created, deleted or moved layers stay version 1, and older versions of Ponte still open them.
- **A new export:** a created layer whose parent or original is gone stays in the file and is reported,
  like edits of missing layers now.
- **Refused, with the reason:** pages, anything inside a copy, a component that still has copies, a
  layer moved into itself, and for now anything inside a main component (see 5.4).
- **Limits:** on the number and depth of created layers, because a `.ponte` file can come from anyone.

Done when random sequences of all edits, undone completely, give exactly the original design, and
saving and opening gives the same design as before saving.

### 5.2 What a new layer needs

- Edits for name, auto-layout (on, off, direction, alignment, wrap), hug, fill and fixed size, strokes,
  clipping, and font, size, weight, line height and alignment of text.
- The checks of `ponte-lint` for each: valid values, and a warning if a value is no token.
- `create` takes the same properties, so a layer can be made in one edit.
- Fields for them in the Edit panel. They also help with layers that a design already has.

Done when a card with a title, text and button, built only with edits, has the same boxes in
`Figma-Exact`, `CSS-Native` and a real browser (`ponte fig verify`).

### 5.3 Creating in the app

- Tools for frame (F), rectangle (R), ellipse (O) and text (T), drawn on the canvas into the frame
  under the pointer.
- Copy, paste, duplicate and delete, and dragging into another frame.
- Selecting several layers, then grouping them or making a boolean shape of them.
- Shortcuts do nothing while a field is being typed in.

Done when the window tests do each of these with clicks and keys, and a try with a real design on macOS
finds nothing lost after undo, save and open.

### 5.4 Components

- Place a copy of any component that the file holds. That includes library components it already uses,
  because Figma keeps those in the file.
- Create, delete and move layers inside a main component. All copies follow, also those of another size
  or with changes of their own. This is the riskiest part, so it comes with tests of its own on real
  designs.
- Then components of attached libraries that the design does not use yet. This needs pictures from
  several `.fig` files, and can become a later milestone if it grows.

Done when a placed copy looks like one from Figma, and shows its real component under **Live**.

### 5.5 Screens by agents

- `ponte_propose_edits` accepts new layers. A proposal can name a layer it creates, such as `"$card"`,
  and use that name in its later edits. The answer has the final GUIDs.
- One edit can create a layer with everything inside it. The limit of 100 edits stays, with a separate
  one for layers.
- A proposal can return a picture, so an agent sees a screen before anything is saved.
- The rules of `ponte_get_design_system` say to prefer components, then tokens, then plain values.

Done when an agent builds a screen from a short description with components and tokens of a real design
system, the checks find no error, and one undo takes all of it back.

## Effects on other parts

- **Send to code (#56, #57):** a new layer has no place in the code. It must be listed as such, and never
  matched with a component that only looks like it.
- **Multiplayer (Milestone 4):** it has to sync exactly these edits. Random session numbers and places
  given by a sibling are chosen with that in mind. If it is started before 5.1 is done, both have to
  agree on them first.

## Not in this milestone

- **Back to Figma:** the `.fig` is never written, so new layers exist in Ponte only. SVG export works.
- Writing source code for new layers. The snippets for them work as for any layer.
- Drawing with a pen, new main components and variants, new pages, new images, and grids.

## Order

| Phase | Needs | Why |
|---|---|---|
| 5.1 | #54 and #56 merged | Both change `document.rs`; #54 also `edit.rs`, `file.rs` and `instance.rs` |
| 5.2 | 5.1, #55, #57 and `claude/shader-fills` merged | These change `app.rs`, and the last one the checks in `ponte-lint` |
| 5.3 | 5.2 | |
| 5.4 | 5.1, and 5.3 for its part in the app | |
| 5.5 | 5.2, and 5.4 for components | |

## Decisions to confirm

1. A component that still has copies cannot be deleted. Figma allows it and keeps the copies.
2. New layers stay in Ponte and do not go back to Figma.
3. The app comes before agents. 5.5 could come before 5.3 if generating screens matters more.
