# Milestone 5: creating layers

Phases 5.1 through 5.4 are built. Phase 5.5 remains a proposal.

People can create layers and whole screens with undo, checks and `.ponte` files. Phase 5.5
will give agents those edits too.

Phases are named 5.1 to 5.5, to keep them apart from the numbered phases of Milestones 3 and 4.

## Phases

Phase 5.4 splits placement and editing into separate document and app pull requests.

### 5.1 Layers that come and go (built)

In `ponte-core`, `ponte-fig` and `ponte-doc`. Nothing in the app or for agents yet.

- **Edits:** `create` (frame, rectangle, ellipse, text), `duplicate`, `delete` and `reparent`. Several
  edits can be one undo step, which grouping needs.
- **`FigDocument`:** `take_node` and `put_node` remove and insert a layer. A removed layer leaves a gap,
  so all others keep their position, and their order is the same again after an undo.
- **Undo:** a new kind of change swaps whole layers in and out.
- **GUIDs:** each open document takes a random session number that Figma does not use. The app and an
  agent can then create layers at the same time, and so can several people later.
- **Empty groups:** a group or boolean shape goes with its last layer, as in Figma.
- **`.ponte` files:** a created or moved layer is saved with its parent, its position there and the
  sibling before it, not only in a list of children, so it keeps its place when the design is exported
  again. If its new parent is gone, only its place has to wait, and its other edits still apply. A duplicate names the
  layer it comes from, so outlines and pictures stay in the `.fig`. Such files are version 2. Files
  without created, deleted or moved layers stay version 1, and older versions of Ponte still open them.
  A design without a `.fig` is version 3.
- **A new export:** a created layer whose parent or original is gone stays in the file and is reported,
  like edits of missing layers now.
- **Deleted components:** a main component that copies still show leaves the page, but stays in the
  document until the last copy is deleted. It cannot be edited or put back other than by undo.
- **Refused, with the reason:** pages, anything inside a copy, a layer moved into itself, a boolean
  shape that could not be drawn afterwards, and duplicates of main components. Phase 5.4 opened the inside of local mains.
- **Limits:** 50,000 created layers, nested 60 deep, because a `.ponte` file can come from anyone.

Random sequences of all edits, undone completely, give exactly the original design, and saving and
opening gives the same design as before saving (`crates/ponte-doc/tests/layers.rs`).
`crates/ponte-mcp/tests/real_design.rs` tries the same on a real design.

### 5.2 What a new layer needs (built)

- **Edits:** `name`, `auto_layout` (on, off, direction, alignment, wrap, spacing, padding), `sizing`
  (fixed, hug or fill per side), `stroke` (paints, weight, side), `clip`, and `text_style` (font, size,
  weight, line height, alignment). What an edit leaves out stays as it is.
- **New layers:** `create` takes the same settings, so a layer can be made in one edit. A frame with
  auto-layout and no width is as wide as its content, as a text is.
- **Copies** of a component follow its new settings, except those of its own box: a copy has its own
  fills, strokes and clipping there.
- **Checks:** `ponte-lint` refuses exactly what the document refuses, and warns if a value is no token
  or if a parent would stop following its content.
- **Agents and plugins** can propose these edits for layers that are there already.
- **The Edit panel** has fields for all of them.
- **`.ponte` files** with these settings are version 4. Others stay version 1, 2 or 3.
- **Strokes** without an outline from Figma are drawn on the side they belong to. Before, they were
  always along the middle.
- **Not sent to code:** strokes, text styles and layout, like size and place before. They are counted.

A card with a title, a text and a button, built only with edits, has the same boxes in `Figma-Exact`,
`CSS-Native` and a real browser (`crates/ponte-cli/src/verify.rs`).

### 5.3 Creating in the app (built)

- **Tools** for frame (F), rectangle (R), ellipse (O) and text (T), drawn on the canvas into the frame
  under the pointer. A design can start without a `.fig`.
- **Several layers** are selected with Shift+Click or a rectangle, and moved, deleted, copied and
  grouped together, each time as one undo step.
- **Copy, cut, paste and duplicate** within one design. Another design could not show the outlines,
  pictures and components, which stay in the `.fig` of the first one.
- **Dragging into another frame**, also into a place in a row or column.
- **Groups and boolean shapes:** the edits `group` and `ungroup` are new for this. Files with a new
  group or shape, or with a layer that ungrouping turned, are version 5. All others keep their version.
- **Shortcuts** do nothing while a field is being typed in.
- **Send to code** leaves new layers out and says how many there are.

The window tests do each of these with clicks and keys. `crates/ponte-mcp/tests/real_design.rs` does them
in random order on a real design and compares every layer after undo, redo, and saving and opening. It
also compares pictures of frames before and after layers in them are grouped.

Not included: changing a value of several layers at once, aligning and distributing, moving with the
arrow keys, and pasting from Figma or from other programs.

### 5.4 Components (built)

- **Built:** `place` makes a linked copy of a local, embedded or attached library component.
  Version 6 saves the link, including when a new export temporarily lacks the main. Live resolves
  the component as for imported copies. Send to code leaves out and counts the new layer.
- **Components** (I) searches by name, variant, page or ID. Filter by library, preview a result
  with the pointer or arrow keys, then click it or press Enter. Click the canvas to place the
  component at its natural size. Escape cancels.
- **Editing local mains** works like editing a frame. Draw, paste or drag layers into a main or
  variant, move them out again, duplicate, group or delete them. The set itself and embedded library originals stay protected. A layer keeps
  overrides when moved within its main or returned to it. Overrides stay dormant while it is absent.
  New children are laid out for each copy, including in nested components. Recursive placement is
  refused. Structural changes inside a main also need version 6.
- The real-design tests compare placements with their mains and exercise edits across copies with
  different sizes, texts and swaps. They expose library originals in memory for the editing test.
- **Attach library** in the component picker or pass `--lib path/to/library.fig` for each library.
  A new canvas can use these components too. The source file stays read-only. Saving keeps a
  relative reference to each library still in use. Keep those exports with the design when moving
  or sharing it. A missing file or a different canvas checksum stops opening with an explanation.
  Restore the original export to open it again.
- A real-design test starts with a blank canvas, places components from the export, reopens the
  saved document and compares the pictures with the source. Fixtures exercise overlapping node
  IDs and image hashes, nested overrides and video playback previews.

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

- **Send to code (#56, #57):** a new layer has no place in the code. It is counted as such, and never
  matched with a component that only looks like it (built with 5.3).
- **Plugins (Milestone 4):** they propose edits like agents, so these are refused until 5.5. A
  parent or original that a plugin names must already be one it was given. By 5.5, the GUIDs of new
  layers have to pass that check, and the app's window has to list them, although they are not in the
  document yet.
- **Multiplayer (Milestone 4):** it has to sync exactly these edits. Random session numbers and places
  given by a sibling are chosen with that in mind.

## Not in this milestone

- **Back to Figma:** the `.fig` is never written, so new layers exist in Ponte only. SVG export works.
- Writing source code for new layers. The snippets for them work as for any layer.
- Drawing with a pen, new main components and variants, new pages, new images, and grids.

## Order

| Phase | Needs | Why |
|---|---|---|
| 5.2 | 5.1 | |
| 5.3 | 5.2 | |
| 5.4 | 5.1, and 5.3 for its part in the app | |
| 5.5 | 5.2, and 5.4 for components | |

## Decisions

1. A main component that still has copies can be deleted, and the copies stay as they are, as in Figma.
2. New layers stay in Ponte and do not go back to Figma.
3. The app came before agents: 5.3 was built before 5.5.
