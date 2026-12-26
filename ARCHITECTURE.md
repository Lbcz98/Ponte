# Ponte Architecture

Ponte is a native desktop design-to-code application built in Rust (macOS first, with Skia software rasterization on every platform). It connects design files, design systems, and developer AI coding tools into one fast, local-first workflow.

## Product Pillars

1. **Zero-Paywall Design Inspection + Agentic Handoff MCP** — Developers open `.fig` files offline with no subscription or API cap, inspect exact measurements/tokens/code snippets/assets/diffs, and hand designs straight to coding agents (Claude Code, Cursor, Codex, etc.) over a local MCP server.
2. **Figma-Familiar, Zero-Token Direct Editing** — Designers get standard shortcuts, on-canvas handles, and instant in-place edits so small adjustments take <1s and spend zero AI tokens.
3. **Fast Project-Context Design Generation** — Agents read a compact, prompt-cached manifest of the team's design system tokens, components, stories, and platform rules so generated UI matches the real codebase on the first pass.

## Workspace Layout & Crate Dependency DAG

```text
ponte-cli  (binary: `ponte`)
  ├── ponte-mcp     (MCP JSON-RPC 2.0 server: stdio + loopback HTTP)
  │     ├── ponte-render (skia-safe raster renderer, glyph outlines, vector networks, instance overrides)
  │     │     ├── ponte-shader (checks WGSL fills, limits their work, draws them on the GPU)
  │     │     │     └── ponte-core
  │     │     ├── ponte-fig
  │     │     ├── ponte-layout (Figma-Exact and CSS-Native auto-layout solvers, text measuring trait)
  │     │     │     └── ponte-core
  │     │     └── ponte-core
  │     ├── ponte-fig    (streaming .fig ZIP, Kiwi decoder, overrides, vector networks, library linker, SVG, evidence, diff)
  │     │     └── ponte-core
  │     ├── ponte-agent  (an agent's edits: design-system manifest, propose, apply, undo)
  │     │     ├── ponte-doc
  │     │     ├── ponte-git
  │     │     ├── ponte-lint
  │     │     ├── ponte-shader
  │     │     ├── ponte-code
  │     │     └── ponte-core
  │     ├── ponte-doc
  │     ├── ponte-sync   (takes values of a design to source code: plan, write, undo)
  │     │     ├── ponte-code
  │     │     ├── ponte-git
  │     │     └── ponte-core
  │     └── ponte-code   (DS adapters, Open Code Connect, OXC parser, CIEDE2000 matcher, baseline-safe codegen)
  │           └── ponte-core
  ├── ponte-git     (checkpoints of files in a git repository of its own)
  │     └── ponte-core
  ├── ponte-lint    (checks before an edit and on laid-out layers)
  │     ├── ponte-layout
  │     ├── ponte-code
  │     └── ponte-core
  ├── ponte-verify  (runs an installed Chromium browser: pictures, and its boxes compared with the design)
  │     ├── ponte-layout
  │     └── ponte-core
  ├── ponte-live    (Storybook on this machine: finds the story and props of a design component, and takes its picture)
  │     ├── ponte-code
  │     ├── ponte-fig
  │     ├── ponte-verify
  │     └── ponte-core
  ├── ponte-sync
  ├── ponte-plugin  (runs plugins in WebAssembly, which see layers and answer with edits)
  │     └── ponte-core
  ├── ponte-render
  ├── ponte-layout
  ├── ponte-fig
  ├── ponte-code
  └── ponte-core    (zero workspace dependencies: IR types, `Edit`, auto-layout semantics, errors, GUIDs, colors, evidence schema)

ponte-app  (binary: `ponte-app` — native desktop canvas, Dev Inspect Mode, 0-token Edit Mode)
  ├── ponte-doc     (edits, undo, reflow after each edit, `.ponte` files)
  │     ├── ponte-fig
  │     ├── ponte-layout
  │     └── ponte-core
  ├── ponte-live    (the real components on the canvas)
  ├── ponte-sync    (sends edits to source code)
  ├── ponte-plugin  (runs plugins)
  ├── ponte-agent   (checks what a plugin wants to change)
  ├── ponte-lint
  ├── ponte-render
  ├── ponte-fig
  ├── ponte-code
  └── ponte-core
```

Dependency boundaries are enforced automatically by `crates/ponte-core/tests/architecture_gates.rs`.

## Streaming `.fig` Binary Architecture (`ponte-fig`)

Real-world `.fig` archives can reach multiple gigabytes because they bundle embedded videos and high-resolution images (often with many orphaned entries), while `canvas.fig` is typically under 10 MB.

- **O(1) Streaming Archive Open:** `FigArchive` opens `.fig` via `File` + ZIP central directory without buffering the archive into RAM. Only `meta.json` and `canvas.fig` are read on open; `images/*` and `videos/*` are indexed lazily and extracted strictly on demand.
- **Schema-Driven Kiwi Decoder (v106–v110+):**
  - Chunk 0 (schema) and Chunk 1 (message) auto-detect Zstd (`28 B5 2F FD`), raw DEFLATE, or zlib.
  - Implements exact Kiwi primitives including 1-byte zero / 4-byte rotated `varfloat` and **9-byte `varuint64` / `varint64`** (the 9th byte at bit shift 56 carries 8 full bits without a continuation flag).
  - Forward-tolerant enum decoding maps unrecognized tags to `UNKNOWN_<id>` rather than aborting.
  - Decodes rendering metadata (`Paint::Image.transform`, `mask`, `overrideKey`, `vectorData`, `derivedTextData.glyphs`, `symbolData.symbolOverrides`, `derivedSymbolData`, and Component Properties `componentPropRefs`/`componentPropAssignments`/`componentPropDefs` including modern `varValue` `VariableData`) while consuming 100% of message bytes.
  - Fills in the sizes and positions that Figma leaves out inside resized instances (`fitted.rs`), from each layer's constraints, its stored outline and `symbolData.uniformScaleFactor`. Stored values always win. What is known of a component is kept for all its copies, and a copy of the same size only visits the layers it names, so opening a design takes about as long as its layers and changes, not its copies times their layers. Only resized copies visit every layer, because each gets a new size.
  - Treats files as untrusted: caps on the schema and the decompressed sizes, one node per GUID, and no recursion that a file's nesting or cycles control.
- **Offline Instance Expansion & Override Resolution:**
  - Resolves `INSTANCE -> SYMBOL` offline within the file (including cached `Internal Only Canvas` definitions).
  - `InstanceOverrideMap` merges `derivedSymbolData` and explicit `symbolOverrides` keyed by `guidPath` using `overrideKey` (falling back to `guid`), scoping nested instance overrides cleanly so non-instance containers never pollute override paths; `layer_component_props` evaluates Component Properties (visibility, text, and instance swaps) in Figma precedence order (component-set/symbol defaults -> enclosing instance props -> instance assignments -> outer overrides).
  - Supports attaching multiple `.fig` library files via `LibraryIndex`, enriching instances with parent ComponentSet names and variant properties via `componentKey` and `publishID`.
- **Variables, Modes & Vector Export:**
  - Resolves `VARIABLE_SET` modes and `VARIABLE` alias chains with cycle detection.
  - Decodes both binary `commandsBlob` paths and `vectorNetworkBlob` vertex/segment/region/loop graphs into clean standalone SVG paths and Skia paths.
  - SVG output is capped at 32 MiB, and the renderer caps layer memory and path work per frame.
- **Evidence Export:**
  - `ponte fig export-evidence` emits deterministic `schemaVersion: 1` `Evidence` JSON so structured design-system drift pipelines can consume full `.fig` files offline instead of manual samples.

## Untrusted Inputs and Outputs

- **Code scanning** follows no link that leaves the repository root, and refuses sources that are too large or too deeply nested before parsing them. The parser gets a stack for everything in the file that could nest, so nothing in it can hide code from the check. The reader takes values that are more than 2,000 levels deep, such as in endless chains (`a.b.b…`), as unknown. The same value can be used many times without taking more room, so the reader also counts what is in a value: more than 20,000 values in one are unknown, and a component is left out if it has more elements than that in one place or needs more than 10,000 expressions, statements and patterns inside each other. Copying values counts as work. A value at the top of a file has its own limit for work, so it does not matter which component asks for it first; one that is too large, such as a long list of data, is only unknown.
- **Exports and pictures** never replace a file that the command read, under any name, nor any `.fig` or `.ponte` file. A picture only replaces another picture. All commands and MCP tools ask `ponte_core::check_output` before they start.

## Native Rendering Pipeline (`ponte-render`)

`ponte-render` uses `skia-safe` (`0.159`, software rasterization only; Metal is deferred because its setup calls are `unsafe` and will need a small dedicated crate):

- **Zero-Font-Drift Text Rendering:** Prefers pre-shaped `derivedTextData.glyphs[].commandsBlob` outlines rendered in Y-up em-space (`translate(x, y)` + `scale(font_size, -font_size)`), producing pixel-faithful typography even on headless machines without proprietary brand fonts. Edited text falls back to system fonts, with the alignment and letter spacing of the layer. Its letters are drawn from the shapes in the font, as stored ones are, because systems draw them heavier and only at some heights, which does not fit their stroke. Only what has no shape, such as colour emoji, is left to the system. All fills show, the last one on top, and strokes go around, inside or along the letters.
- **Vector Networks & Mask Clipping:** Converts `vectorNetworkBlob` loops with Winding/EvenOdd fill rules and scales from `normalizedSize` to node dimensions; handles sibling `is_mask` layers (solid and outline masks clip, other alpha and luminance masks are drawn over a picture of the masked layers) and container `clips_content` rounded-rect clips.
- **Fills, Gradients, Effects & Lazy Media:** Renders solid fills, linear/radial/angular (conic sweep) gradients using inverted `Paint.transform` matrices, lazy ZIP-extracted raster images via `ImageCache`, the first frame of embedded videos, drop/inner shadows, layer blur, and backdrop blur. Shadows, opacity and blend modes go through a picture of their own that is only as large as what the layer and everything inside it paint (`extent.rs`); what cannot be measured gets one as large as the view.
- **Videos:** the first frame is read by an installed `ffmpeg` (`PONTE_FFMPEG` to choose one); without it, a plain gradient stands in. Only MP4, MOV and WebM reach it, by their content, and it may open nothing but that one temporary file, with the decoders for those formats and at most 8192x8192 pixels. It has 20 seconds per video, and a render that waits for videos has 10 seconds for all of them; the rest are stand-ins, which the render reports. The app reads frames in the background and draws them as they arrive; `ponte fig render` and MCP wait for them. Frames are kept in memory only, within a budget of their own, so images cannot push them out. In the app, a frame that does not fit beside those on screen stays a stand-in and is not read again until there is room.
- **Shader fills (`shader.rs`, `ponte-shader`):** a layer can be painted by `fn fill(at: vec2f, size: vec2f) -> vec4f` in WGSL, which gives the color of a point with straight alpha. Both arguments are in points. Only edits add such a fill, in the app or by an agent (`shader` in `ponte_propose_edits`, which checks it first). `ponte-shader` draws it on the GPU (Metal, Vulkan or Direct3D 12) and Skia paints with the picture, at most 2048 px a side and drawn anew at each doubling of the zoom.
  - *Limits:* designs can come from anyone, so a shader gets no textures, buffers or entry points. Its nesting is checked before it is parsed, because parsers and drivers are recursive, and both run on a thread with a large stack. So is its size with every constant written out (`growth.rs`), because the parser copies them. Each loop is changed to stop when a pixel has used up a budget of 250 000 operations. It does so in a way that the driver cannot work out beforehand, because Mesa otherwise goes through long loops while it compiles. The picture is drawn in squares of 128 px, so that no job holds the GPU for long. A picture has 3 seconds from its turn on the GPU, and a render that waits for shaders has 10 for all of them. A driver cannot be interrupted, so a shader that takes longer is left behind with its connection to the GPU, and the next gets a new one (`turn.rs`). It is not tried again while it is still at work, nor in the minute after that. While eight are stuck, no others are drawn, and the message says to restart Ponte if this stays. When one of them is done after all, the others are tried again.
  - *When it cannot be drawn,* such as without a GPU, the fill is left out and `RenderStats::shader_problem` says why. The app draws shaders in the background. SVG and code exports do not contain them.
- **What is not drawn yet:** visible fills, strokes and effects of other kinds, such as Figma's own shaders (TypeScript programs that would have to be run), noise, patterns, diamond and mesh gradients, grain and glass, are left out of the picture. `RenderStats::not_drawn` counts them by kind, and `ponte fig render`, MCP (`not_drawn`) and the PNG export of the app say so.
- **Boolean shapes (`boolean.rs`):** a union, subtraction, intersection or exclusion is drawn as one outline, and its operands are not drawn. The outline of the file wins. Without one, such as after an edit, Skia combines the operands. How often their segments may be near each other is limited, because each crossing takes time. Shapes that go over the limit, or that contain text or components, show their operands instead and are counted as dropped. `export_svg` does the same for SVG.
- **Viewport Rendering & Hit Testing:** `render_viewport_rgba` culls offscreen page children against `Camera2D` and outputs straight RGBA8888 buffers for `egui::TextureHandle`; `hit_test` supports both top-level frame selection and deep `Cmd/Ctrl+Click` selection.

## Auto-Layout Reflow (`ponte-layout`)

`ponte-layout` depends only on `ponte-core`. A `LayoutTree` borrows a document subtree, `reflow` turns a list of `LayoutEdit`s into the geometry that changed, and nothing is written back to the document. Fonts stay behind the `TextMeasurer` trait; `ponte-render` implements it with the same shaping and line breaking its fallback text renderer uses: HarfBuzz through Skia, with kerning, fallback fonts and no hinting, and letter spacing between letters only.

- **`Figma-Exact`:** starts at each edited node and climbs only while an ancestor's geometry depends on the result. Everything else keeps its stored geometry, and text is measured again only when its content or available width changed. Covers hugging, filling, min/max limits, wrapping, baseline and "Auto" spacing, out-of-flow children, constraints, rotated children, groups and strokes that take space.
- **`CSS-Native`:** solves the whole tree as nested flexboxes with `taffy`. The mapping in `css.rs` is the one generated code is expected to follow.
- **Known differences:** CSS keeps a filling child at least as large as its content, limits a hugging row that wraps to its parent's width, counts the natural width of filling text in a hugging column, collapses a hugging axis when every child fills it, and handles negative spacing next to an empty filling child differently. Outside these cases seeded random documents must agree within 0.5 px.
- **Not covered yet:** grid containers are reported as unsupported and left as stored. Instances are sized from outside; `ponte-doc` reflows their content. Per-side border weights are not decoded.
- **Checking real files:** `ponte fig layout-check <file>` re-solves every visible container and compares it with the stored geometry. It prints GUIDs, layout settings and numbers only, never names or text. When a container has no sizing mode, its main axis hugs and its cross axis is fixed. A real file confirmed this: every such main axis fit its content exactly, and many cross axes did not. A side without a stored padding has none. The report keeps counting both, so other files can be checked too. It also compares text measured on this machine with the sizes Figma stored, separately for fonts that are installed and fonts that are not. Figma rounds auto-width boxes up to whole pixels, and so does `Figma-Exact`. The version of a font matters: Inter 4 is spaced differently from the Inter 3.19 that Figma measured a real file with.

## Editable Documents (`ponte-doc`)

A `Document` wraps a decoded `.fig` and is the only place that changes it. It depends on `ponte-core`, `ponte-fig` and `ponte-layout`; the font measurer is passed in.

- **Edits:** `Edit` describes an outcome (move, resize, reorder, text, visibility, opacity, radius, fills, spacing, padding, boolean operation, and the settings below) and serializes to JSON, so agents propose the same edits. Moving a child that auto-layout places is refused; it is reordered instead. Resizing an axis stops it from hugging or filling.
- **Settings (`ponte-core/src/settings.rs`):** `name`, `auto_layout`, `sizing`, `stroke`, `clip` and `text_style`. What such an edit leaves out stays as it is, and a new layer takes the same settings, so it can be made in one edit. When a layer can take a setting, and what it then gets, is written once and read by the document, the checks and the Edit panel. Turning auto-layout on places the children in their order and keeps the size; turning it off leaves them where they are. A side is fixed, hugs the content, or fills the parent. Nothing can fill what is only as large as its content, so a hugging parent gets a fixed size, unless other children still decide how large it is. A row that becomes a column keeps what each side does. The outline that Figma made of a stroke goes when its weight or side changes, and the glyphs of a text go when its letters change; then Ponte draws them. An icon of which the file only has the finished outline of a stroke cannot get another weight or side.
- **Layers:** `create`, `duplicate`, `delete` and `reparent` add, remove and move whole layers, and `edit_all` makes several edits one undo step. A new layer gets its GUID from `new_guid`, in a random session number per open document, so that programs with the same file do not use the same one. A duplicate is worked out from the layer of the `.fig` it comes from, so it keeps Figma's outlines and glyphs. The corner of a moved layer stays at its place on the page unless auto-layout places it (in a turned parent the layer turns too), and a group or boolean shape goes with its last layer. A deleted main component leaves the page, but stays in the document while a copy shows it, as in Figma. Refused are pages, the inside of copies, structural changes to embedded libraries or variant sets, recursive instances, duplicates of a main component, and what a boolean shape could not be drawn with. Agents and plugins cannot propose these edits yet, see [`docs/milestone-5.md`](docs/milestone-5.md). `Document::copy` takes such layers out of the document as they are, and `paste` adds them as one undo step, also after the originals are gone.
- **Groups:** `group` puts layers into a new group, or with an operation into a new boolean shape, and `ungroup` puts what is inside one in its place. Both are planned as a whole, from the places before anything moves, so every layer looks the same on the page afterwards, also if it has to be turned or mirrored for that. The group takes the place of the topmost layer, in the parent of that one. As in Figma, a shape gets the fills, stroke and effects of its topmost layer, or of the lowest one for **Subtract**, and frames cannot be combined. A group of hidden layers only is hidden too, because it would take room in a row or column. When a group is taken apart, its layers take over its opacity and whether it is hidden; its effects, blend mode and mask are gone.
- **Reflow:** every edit runs the `Figma-Exact` solver from the outermost layer, and the resulting geometry belongs to the same undo step.
- **Undo:** a step is a list of property values that are swapped with the document's, so undo and redo are the same operation. A drag or slider movement (`edit_live`) becomes one step. During a drag of layers (`drag_live`, `drag_into_live`) the edits may change on the way. Layers that go into another parent get their place on the page set once more after all of them moved, because a row they leave closes the gap. All of them are planned together, so the layout is worked out once per step of the drag and not once per layer. History holds 500 steps.
- **Boolean shapes:** `boolean` sets how a shape combines its operands. This edit and those of its operands drop the outline of the file, and the renderer works out a new one; undoing brings Figma's back. If a shape contains text or a component, edits that would change its outline are refused. Resizing a shape scales its operands, turned ones along their own axes. If one would have to be skewed for that, the outline of the file is scaled instead, until an operand is edited; the shape drawn after that is only close. Copies of a component drop their own outline of an edited shape too, but not if the shape was only resized and theirs was not. Three limits: the box of a shape stays as it is when its operands move, although Figma would fit it to the result; the corner radii of operands are scaled in a copy of another size once the shape is edited; and a copy that changes the operands themselves still shows the shape as the component has it.
- **Glyphs and outlines:** Figma's precomputed glyphs and shapes are always derived again from the original layer, never from an earlier edit. Editing a value back restores exactly what Figma drew. The size of a text comes back in the same way: with the letters, style and width it had in the `.fig`, it takes the size from there instead of being measured, because Ponte and Figma never measure text exactly the same. Its first baseline comes from the glyphs as long as the style is the same, also with other letters, so the rest of a row that is aligned on it stays where it is. A measured baseline has half of what the line height leaves over above the letters, as in Figma and browsers, and edited text is drawn on it.
- **Placement:** `place` adds one `INSTANCE` with a fresh GUID and the chosen symbol ID. It starts with the current box, uses the original symbol as the basis for layout differences, and reads children from the same file, including on the internal library page. Live resolves it like an imported instance. Send to code counts and skips it like any new layer.
- **Attached libraries:** `Document::attach_library` mounts the symbols, sets, styles and their descendants under a read-only canvas outside the visible pages. Each export gets a free session below the range reserved for created layers. The sorted source GUIDs determine local IDs before any other references are assigned. Override paths, swaps, property IDs and variable aliases share this mapping. Vector and glyph blobs move once per source index. The archive keeps each ZIP open for lazy media reads. A library prefix separates image and video cache entries even for conflicting hashes.
- **Library links:** Version 6 lists only libraries used by placements. Each link records the relative path, session and CRC-32 of `canvas.fig`. Opening loads those definitions before applying edits, including for canvases without a base file. A missing or changed library fails opening. Reload requires reopening if a new attachment is needed. The checksum identifies the canvas revision and does not authenticate media. Limits across attachments are 16 files, 250,000 definition layers and 512 MiB of decoded design messages. Placed instances consume the usual created-layer budget.
- **Editing a main:** both parents of a moved layer notify their enclosing components. Override paths use the instance chain and the layer’s Figma key or GUID, independent of intermediate frames. Created layers and duplicates use their new GUIDs. A layer entering another main gets a temporary key based on its original slot so shared variant keys cannot transfer overrides. Removing the layer leaves the original overrides dormant until it returns. New children have no Figma geometry in the copy, so their initial geometry comes from the new layout at that copy’s size. Retained mains save their children even after leaving the page.
- **Instances:** a resized instance is expanded into ordinary layers, solved, and written back as overrides. After an edit of a main component, the component is laid out for each instance twice, before and after the edit, and the difference is added to what Figma stored for that instance. Its auto-layout settings, strokes and text styles follow in the same way. The fills, strokes and clipping of the component's own box do not, because an instance has its own. This way an instance of another size, with a text of its own or inside another component follows too, and one that hugs its content changes its size. Texts, sizes, positions and swaps that the design sets for one instance stay. Instances that have the same size and no layout overrides share the two layouts. Every instance keeps its layout from before the edits, which depends on the `.fig` alone, and a step of a drag lays it out only once more. The expanded component is shared by all instances that show the same components inside. An instance of another size does not take over a new size of its component on an axis that is fixed, even if both had the same size on that axis. That stays so if the component comes to have the size of such an instance. The two look alike then, so the document remembers it (`own_sizes`), also when edits are undone or saved, and in duplicates and pasted layers. Giving the instance the size of its component by hand makes it follow again.
- **`.ponte` files:** readable JSON with the changed properties per layer, a relative path to the `.fig`, and the checksum of its design data. If another program changes the file, `reload` follows it. If the file is removed, the edits and their history stay and count as unsaved, so it can be written again; an agent's next apply or undo does that and says so. If the design changed, opening fails until the `.fig` is named with `--fig` (`--accept-new-export` with `ponte mcp --edits`); edits to layers it no longer has are kept. A file with created, moved or deleted layers has version 2, which older versions of Ponte refuse; all others stay version 1. A design that was started in Ponte has no `.fig`: its file has version 3, names no source, and holds every layer itself. With new names, strokes, clipping, text styles or removed auto-layout, a file of either kind has version 4. With a new group or boolean shape, a layer that was turned by ungrouping, or an instance whose own size happens to be that of its component, it has version 5. Placing instances or changing membership inside a main requires version 6. Placed instances record the component GUID. Each created or moved layer is saved with its parent, its position there and the layer below it, so it finds its place among the layers of a new export. Saving writes a temporary file and renames it, never replaces an unrelated file or one that changed since it was read, never writes the `.fig`, and checks that the new text can be opened again. From the check to the rename it holds a lock on the folder, so two programs cannot both replace what they read (not on Windows, nor on drives that cannot lock). A number too large for its field is refused. Every command that reads a design takes a `.ponte` file in place of a `.fig`, and reads it with its edits.

## Checks (`ponte-lint`)

`ponte-lint` depends on `ponte-core`, `ponte-layout` and `ponte-code`. A finding has a rule, a severity, the layer's GUID and a message without layer names or text.

- **Before an edit (`lint_edit`):** the layer exists and can take the edit, values are in range, and the edit would change something. It warns when a resize stops an axis from hugging or filling, when a layer that fills its parent stops that one from hugging, and when a spacing, padding, radius, color, stroke weight, font, font size, weight or line height is not a token. `Edit` lives in `ponte-core` so that this crate does not depend on `ponte-doc`.
- **After layout (`lint_geometry`):** collapsed layers, flow children and text that do not fit, content cut off by a clipping layer, layers that cover each other, and WCAG 2 AA contrast. It takes the result of either layout mode, so it can check what a browser would show.
- **Contrast** is computed against the color really behind the text, with translucent layers mixed in. Text over an image, a gradient, an instance, a special blend mode or the edge of a surface is skipped rather than guessed.
- **Truncated text** ("truncate text" in Figma) is cut to its number of lines with an ellipsis when it is measured and drawn, becomes `text-overflow` or `-webkit-line-clamp` in CSS, and is not reported as too large.
- **Small differences** are not reported: text that is less than half a line too high, or that loses only the empty edge of its box. The command line lists findings that say the same once, with a count.
- **Not covered:** the contents of instances (their main component is checked instead), and text whose font is not installed, for size only.
- **Command line:** `ponte fig lint <file> [--node <guid>] [--css-native]`, or `--edit '<json>'` to check proposed edits.

## Checkpoints (`ponte-git`)

A checkpoint saves the current state of named files before something changes them. It needs the `git` command.

- **Separate store:** one bare repository per project folder, in the user's app data folder (`~/Library/Application Support/Ponte/checkpoints` on macOS, `PONTE_DATA_DIR` to change it), readable by the user only.
- **The user's repository is never involved:** only low-level git commands run, on the store, without a work tree. `GIT_*` variables, user settings, hooks, filters and attributes are ignored. Files are read and written by Ponte itself, byte for byte.
- **Only named files:** never a whole folder. Paths outside the project folder, links, git's own files and files over 32 MB are refused.
- **Restoring** saves the current state first, replaces each file in one step, and removes files that did not exist at the checkpoint. A file that is saved during the restore is kept, and the restore stops there: each file is compared again right before it is replaced, under the folder lock that saving a `.ponte` file holds, too. If it stops halfway, the error names the checkpoint to go back to.
- **Writing with an undo (`changes`, for `ponte code change --write` and `ponte code undo`):** `write` replaces the text of files if they are still as the caller read them, and keeps the old text. The checkpoint exists before the first file changes, so a write that is stopped halfway can be undone too. A write can have a note of its caller, which `notes` returns. `undo` takes the latest write back that was not taken back yet, and `undo_write` one with a given id. What was undone is written down, because the files alone do not tell; other checkpoints cannot have a message that starts like these notes. Nothing is undone if someone changed the files since. Only one process at a time writes, undoes or restores in a folder (a lock file in the store); the others wait, and give up with an error after ten seconds.
- **Command line:** `ponte checkpoint save <files> [-m <message>]`, `list`, `diff <id>`, `restore <id>`.
- Checkpoints are kept until the user deletes the store.

## Checking in a Real Browser (`ponte-verify`)

`ponte fig verify` shows a page in a real browser and compares every box with the design.

- **The page** is either built from Ponte's own CSS snippets (`preview_page` in `ponte-code`) or your own (`--url`), for example a Storybook story. Your own elements name their layers in `data-node-id`; `--attribute` changes that.
- **The browser** is an installed Chrome, Chromium, Edge or Brave (`PONTE_CHROME` to choose), without a window and with an empty temporary profile. It is controlled over a loopback port that it picks itself, and closed afterwards. On macOS and Linux it also ends when Ponte is killed. A profile that is left then is removed when the next browser starts.
- **Only local pages** are opened: `localhost`, loopback addresses and `file:///`. A page may still load what it asks for itself.
- **Compared with** the geometry in the file, or with Ponte's CSS-Native layout (`--css-native`). Each box is compared relative to the nearest layer around it, so a shift is reported once, where it happens.
- **Limits:** contents of instances are not compared. Text needs its font on this machine; the report counts layers without it. Legacy wrapped rows that need an inner element are counted, not built.
- `tungstenite` (WebSocket) and `data-encoding` are only allowed in this crate. Tests that need a browser fail on CI if there is none, and are skipped with a message elsewhere.

## Edits by an Agent (`ponte-agent`)

`ponte mcp --fig design.fig --edits design.ponte` lets Claude Code, Cursor or another MCP client change the design. It needs no API key. Without `--edits`, the server only reads and does not offer the tools below. `--edits design.ponte` is enough alone: the file says which `.fig` it belongs to, or has none. Agents change layers that are there; they cannot add any yet.

- **Read:** `ponte_get_design_system` gives the rules, semantic tokens and components on one page of at most about 25,000 characters. The same design system always gives the same text, so prompt caches keep it.
- **Propose:** `ponte_propose_edits` tries up to 100 edits in order, checks each one and the finished layout, and takes them back. The answer has the problems per edit, the layout problems that are not there now, and the layers that would change. Only a proposal without errors gets an id. Warnings do not block it.
- **Apply:** `ponte_apply_edits` saves a checkpoint of the `.ponte` file, makes the edits, and saves. It refuses a proposal if the design changed since the check. If anything fails, the document and the file stay as they were.
- **Undo:** `ponte_undo_edits` takes back the latest applied proposal, or only the one named, unless someone else changed the file since. Earlier states are in `ponte checkpoint --root <folder> list`.
- **Together with the app:** the server and `ponte-app` can have the same `.ponte` file open. Each follows what the other saves; the app only while it has no unsaved edits. Text or a color typed in the app but not yet applied stays, unless the other program changed that same property.
- If the `.fig` is exported again while the server runs, it refuses further edits until restarted. If the `.ponte` file cannot be read, edits are refused and reading goes on with a warning.
- Over HTTP, a server with `--edits` asks for a key, which it prints at startup: any program on the machine could otherwise edit. `PONTE_HTTP_KEY` keeps it the same between runs.
- In the app, a file saved by another program while there are unsaved edits shows a bar that offers to save a copy or to reload. A `.ponte` whose design was exported again offers to use the new export or to choose the `.fig`.
- The `.fig` is never written. Edits only change existing layers: they cannot add or delete any.

## Plugins (`ponte-plugin`)

`ponte plugin run tidy_text.wasm --fig design.fig --edits design.ponte --node 1:2` shows layers to a program by anyone, and lists what it would change. With `--apply` the changes are saved, after a checkpoint. `examples/plugins/tidy-text` is a plugin in Rust, and the top of `crates/ponte-plugin/src/lib.rs` says how to write one in another language.

- **Input and answer:** JSON. The plugin gets the chosen layers with the layers in them (`Layer` in `input.rs`), at most 5,000, and a text from the user. A copy of a component comes without the layers that it shows. The plugin answers with edits as agents make them, at most 100. They go through the same proposal: rules, layout checks, checkpoint. An edit for a layer that it was not given is refused.
- **In the app:** the "Plugins…" window runs one on the selected layer, or on the whole page, in the background. It lists the edits with what the checks say, and makes them when the user says so, all as one undo step (`Document::edit_all`). It refuses edits for a design that has changed since the plugin saw it.
- **Sandbox (`sandbox.rs`):** a plugin is WebAssembly and runs in `wasmi`, an interpreter. It can import nothing, so it has no files, network, clock or randomness, and a plugin that asks for any is refused before it runs. It has 128 MB of memory of its own, a budget of a billion instructions, and 10 seconds. Ponte itself needs memory for preparing the program (up to 4 MB) and reading the answer (up to 1 MB): a few hundred MB if someone is out to waste it. Each run starts anew. The interpreter uses `unsafe` code of its own, so its extra checks are on.

## Native Desktop Application (`ponte-app`)

`ponte-app` wraps `ponte-doc`, `ponte-fig`, `ponte-code`, `ponte-live`, `ponte-sync`, and `ponte-render` in an `eframe`/`egui` desktop shell with dark Figma-familiar chrome:

- **Top Toolbar:** `Inspect | Edit (0 tokens)` mode toggle, `Design | Live | Compare` (see *Live on the Canvas*), Page selector, Variable Mode selector, Zoom controls (`-`, `%`, `+`, `Fit`), Undo/Redo (`Cmd/Ctrl+Z`, `Cmd/Ctrl+Shift+Z`), Save (`Cmd/Ctrl+S`, asks before closing with unsaved edits), DS `cssBaseline` pill, and live render timing badge.
- **Layers Sidebar:** Searchable collapsible hierarchy tree with click-to-select and double-click zoom-to-fit.
- **Interactive Canvas:** Cached Skia viewport texture (re-rendered only when dirty or resized), pan/zoom, drag to move or reorder in Edit mode, blue `#0D99FF` selection box + `W×H` pill, hover outline, and **`Alt/Option` redline gap lines (`px` / `rem`)**.
- **Right Inspector / Editor Panel:**
  - *Inspect mode:* GUID + Copy, library/code component matches & Storybook stories, geometry + `rem` + `rootScale` viewport notes, DS token matches & CIEDE2000 drift warnings, tabbed `CSS | Tailwind | JSX` snippets with Legacy Baseline badge, and one-click `Export SVG` / `Export PNG 2×`.
  - *Edit mode:* Reversible zero-token edits through `ponte-doc`: the name, `X/Y`, `W/H`, fixed, hugging or filling sides, auto-layout with alignment, wrapping, spacing and padding, clipping, strokes, the font, size, weight, line height and alignment of a text, `Opacity`, uniform `CornerRadius`, visibility, `Text` (with a warning when its font is not installed), primary `Solid` fill hex, a WGSL shader fill, and the operation of a boolean shape.
- **Start screen:** without a file, the window offers **Open project** (a folder, `.fig` or `.ponte`), **New project** (a new folder with its first design), **New canvas** (an empty design that asks where to go when it is saved) and **Clone** (`owner/name` or a git address, with the `git` of the machine and its sign-in). The folder of a project is suggested for its source code, and only for its own designs. Below are the agents and recent designs (`recent.json` in the app data folder). A folder, `.fig` or `.ponte` file can also be dropped. A project's folder is read for its design system; if it holds several designs, the app asks which one. **Home** goes back to this screen, and `Cmd/Ctrl+O` opens another design any time there are no unsaved edits.
- **Agents:** the app looks for Claude Code, Codex (ChatGPT), Cursor and Gemini CLI on the `PATH` and in the usual folders, and asks Claude Code and Codex whether they are signed in. It never reads their credentials. **Connect** shows the commands that install the agent, sign in, and add `ponte mcp` for the `.ponte` file of the open design; the app does not run them. A design without such a file has to be saved first, because the window can only follow a file that it has. Claude Code keeps a list of designs for each folder where it is started, which the window says. There is no chat in the app: the agent runs in its own window, and what it saves shows on the canvas.
- **Components:** Press `I` or click **Components** to search by name, variant, page, library or source GUID. **Attach library** reads a .fig on a worker. Published keys already present in the design take priority. Hover or use the arrow keys to preview the highlighted result. Click it or press Enter, then click to place the copy. Escape cancels. Drawing, dragging and pasting treat local mains and individual variants like frames. The document checks for cycles before adding a copy or moving a subtree.
- **Several layers:** Shift+Click adds a layer to the selection or leaves it out, on the canvas and in the layers list. In Edit mode, a drag that starts on the empty page selects what the rectangle touches, and with Cmd/Ctrl it does so for the layers of the frame where it starts. `Cmd/Ctrl+A` selects the layers next to the selected one. Any layer moves when it is dragged, without being selected first, and all selected ones move with it in one undo step. Those in a row or column change their order in it and stay together. When the pointer gets over another frame, or leaves the one of the dragged layer for the page, all of them go there, still in the same undo step: the frame gets an outline, and in a row or column a line shows where they are. Frames are looked up as they were when the drag started, so that nothing flickers while they shrink or make room. Drops over grids or copies go to the enclosing frame. Escape during a drag puts them back. Space, the middle button and scrolling move the canvas. Several layers are deleted in one undo step, which selects them again when it is undone. `Cmd/Ctrl+G` groups the selected layers and `Cmd/Ctrl+Shift+G` takes groups and boolean shapes apart; buttons in the right panel do that too, and combine several layers into a boolean shape. Fields, plugins and **Send to code** are for one layer.
- **Copy and paste:** `Cmd/Ctrl+D` duplicates the selected layers, each right above its original. `Cmd/Ctrl+C` keeps them as they are at that moment, so they can still be pasted after the originals were changed, cut or deleted, but only in the same design and until it is loaded again. `Cmd/Ctrl+V` puts them into the selected frame, or else right above the selected layer, or else onto the page. A frame that was copied, pasted from the same copy, or duplicated from one of these gets them next to it and not inside, so pasting again and again gives frames next to each other. They go to their old place if that can be seen there, and otherwise in the middle of what is seen. The clipboard of the system only gets a marker without anything from the design; if something else was copied since, the app says so and pastes nothing. Each is one undo step. While a text is typed or marked, these keys are for the text; cutting a marked text of a panel copies it. Main components cannot be copied.
- **Drawing:** frame (F), rectangle (R), ellipse (O) and text (T) are drawn into the frame under the pointer; Delete removes the selected layer. With a window such as **Send to code** or **Plugins** on top, these keys are for what was opened or clicked last, and behind a question nothing changes. A typed text, name or font is applied when another layer is selected or the design is saved.

### macOS App

`packaging/macos/build.sh` builds `target/macos/Ponte.app` and `Ponte.zip` for the kind of Mac it runs on (macOS 11 or later). The app also contains the command line tool, at `Ponte.app/Contents/MacOS/ponte`.

- By default it is signed for the Mac that built it. On other Macs, macOS warns and has to be told to open it.
- For others without a warning: set `PONTE_SIGN_IDENTITY` to a Developer ID certificate and `PONTE_NOTARY_PROFILE` to a stored `notarytool` profile. Both come from an Apple Developer account and stay in the keychain, not in the repository.
- Double-clicking a design in the Finder does not open it: receiving that event takes `unsafe` code, which the workspace forbids.

## Real Components (`ponte-live`)

`ponte live` shows the team's own components from a Storybook on this machine. It only reads code.

- **Where from:** `--from http://localhost:6006` (the default), or the folder that `storybook build` makes, which Ponte serves to its own browser on a loopback port. Storybook 7 or later. Ponte does not start Storybook.
- **`ponte live stories`** lists its components and stories.
- **`ponte live links design.fig`** finds the code for each component of the design with the rules of `ponte-code`, and picks a story and props for each combination of variant properties. Every other component has a reason: no similar name, no story, or stories that do not load. `--repo` or `--storybook` adds what only the source says, such as Figma links. Components with the same last name, such as `Atoms/Button` and `Molecules/Button`, are told apart by their full titles: a design's `Button` is then not linked until the links file says `"codeComponent": "Atoms/Button"`. Two titles with the same component file are one component. Hidden layers do not count. One copy of each component is measured in the browser, and a size far from the design's is reported, because the same name can stand for different components.
- **Suggestions:** `--write-links links.json` writes the most similar name for each component without a link to a new Code Connect file. It never replaces a file. The user corrects it and passes it with `--code-connect`; nothing is linked by likeness alone.
- **Props** come from what Storybook knows about the component: `State=Focused` sets a switch such as `isFocused`, `Size=Large` one of the values of `size`, and a design's text the prop that holds it. A prop that is a choice, such as the `name` of an icon, takes a text only if it is one of its values; if Storybook does not know those, the story's own value shows it. English and Portuguese words are known. What has no counterpart is listed. The icon inside a copy, such as `Navigation / Back`, sets the prop for the icon by its last word. The allowed names often belong to another component: `IconProps["name"]`, or a prop called `iconName` without a known type, takes them from the stories of `Icon`. A prop for an element or a component, such as `icon?: ReactNode`, gets no name. Stories that draw themselves their own way are used last, because they may ignore props.
- **`ponte live picture design.fig --node 12:34 -o button.png`** takes the picture, with the window as large as the design's screen, so breakpoints and `rem` match, and the component as wide as in the design. `--story`, `--prop`, `--window` and `--width` override this.
- **`ponte live variants design.fig --node 12:34 -o variants.png`** compares every variant of the copy's component with its story, side by side at one scale. It lists what only one side has: values of variant properties that no story shows, values of props that no variant uses, and stories that look like no variant. Icons and texts are content, so they are not compared. What does not fit into one picture at full sharpness goes into `variants-page-2.png` and so on.
- **What looks different:** the sheet, the text, and `--json` (`looks_different`, `differing_share`) also compare the pictures themselves (`compare.rs` in `ponte-render`). Both are brought to the same size in the middle of each other, on the colour of the sheet. The share counts the painted pixels without a similar colour within two pixels, so edges, fonts and small differences in size do not count. Lines that are thinner than a pixel at that size are compared by their own colours, however faint they get. From 10% on, the variant is noted as *Looks different*. The pictures include what a component paints up to 32 px outside its box, such as focus rings and shadows, unless a frame clips it or the page ends before that.
- **Still pictures:** endless animations stop at their start and others at their end, intervals of a second or more never run, and fonts and images, also those of the styles, are loaded first. A picture stops waiting when nothing more has loaded for 3 seconds, or after 10, and never waits for images that it does not show. The background is transparent, and a margin leaves room for shadows and focus rings.
- **Bad stories:** no story holds up the others. One that never loads, or keeps its page busy with an endless loop, is reported alone after 30 to 60 seconds. `alert`, `confirm` and `prompt` do nothing, because nobody could answer them. While a file of stories has a mistake, Storybook shows no story at all; Ponte then marks the stories of that file with the mistake, leaves the pictures of the others as they are, and says in the bar why no changes are shown.
- **Large components** get as many pixels as fit in 8,192 on the longest side, whatever scale was asked for. If only a sharper picture fails, the one that is there stays.
- **Limits:** a component that draws outside Storybook's root, such as a dialog, is reported as empty. Props that are objects or functions keep the story's values.

### Live on the Canvas

In `ponte-app`, **Live** draws the real components in place of their copies in the design, and **Compare** shows the design and the real components on two sides of a line that can be dragged. `--live <URL or folder>` starts with it; otherwise the bar under the toolbar has the address, the folder of a built Storybook, and the links file.

- **In place:** a picture is drawn where its copy is in the layer order, clipped by the same frames, at the size it has in the code. The design is never stretched to hide a difference.
- **Marks:** every copy that is not live has an outline and a label: *Not linked*, *Error*, *Other size* (probably not the same component), or *Loading*. The bar counts them, and does not count another size as live. The inspector says why.
- **Props:** the inspector has a field for the story and for each prop of the selected copy that is a switch, a choice, a number or a text. They change only the picture, until the design is closed or the copy is exchanged for one of another component, and never the design or the code. The bar counts the copies that were changed by hand.
- **All variants…** opens the comparison of `ponte live variants` in a window, which follows the design and the code. `ponte-render` draws it for both (`sheet.rs`), here only the rows in view. After an edit inside a component, only the variants that look different are compared again, a few in each frame, and not while a slider is held.
- **Refresh:** a running Storybook tells its pages about each saved file, and one page of Ponte's browser listens. A built folder is read again once `index.json` and `iframe.html` are complete. The last picture stays until the next one is ready, also when the code has a mistake. The links file is read again when it is saved. A component that was renamed or deleted loses its old name, but names from `--repo` and `--storybook` are only read at the start.
- **Smooth canvas:** the browser and the decoding of pictures each have a thread of their own. An edit only matches the copies again whose texts, variants or nested components it changes, and everything is matched again when the links or the stories change. Only what is on or near the screen is asked for, nearest to the middle first, four stories at a time. Copies that look the same share a picture, and zooming in asks for sharper ones.
- **Limits:** the pictures cannot be clicked. A component inside an unlinked one is not shown live, because a design file keeps only the outer copy on the page. If the app is killed rather than closed on Windows, its browser has to be closed by hand.

## Pluggable Design System Providers (`ponte-code`)

Ponte stays general-purpose by composing up to three optional Design System adapters plus optional Open Code Connect mappings into a single `DesignSystemWorkspace`:

1. **Generic Adapter (Default):** Static `oxc_parser` traversal of Tailwind v2/v3 configs (`tailwind.config.{cjs,js,ts}`), CSS custom properties (`--*`), and exported React components/props. A theme section replaces Tailwind's own steps, unless it starts with `...defaultTheme.<section>`. The Tailwind version for the repository as a whole comes from the `package.json` of the configurations closest to the root, or else from the one closest to the root. Tailwind 4 steps count in the `--spacing` of `@theme`.
2. **Storybook Adapter:** Parses `*.stories.{ts,tsx,js,jsx}` via `oxc_parser` to discover component titles, imported component paths, stories, args, and `@storybook/addon-designs` Figma URLs (`node-id=X-Y` -> exact `Guid` link).
3. **Structured DS Studio Adapter (Chroma-compatible):** Reads `brand/chroma.config.json`, `packages/tokens/dist/{tokens,manifest,registry}.json`, and `DESIGN.md` to import semantic/core/component token tiers, `PlatformRules` (`cssBaseline: legacy | modern`, `rootFontSize`, `rootScale`, `modes`, `pictureBackdrop`), component contracts, and `antiPatterns`.
4. **Open Code Connect (`.ponte/code-connect.json` / `--code-connect`):** Explicit JSON rules mapping Figma component names/aliases (case- and diacritic-folded) and variant props onto real codebase components, import paths, and stories. The component is named by its name or by the full title of its stories. Priority order: Storybook Figma URL -> Code Connect rules/aliases -> normalized name match.

### Perceptual Token Matching & Baseline-Safe Codegen

- sRGB -> CIE Lab -> **CIEDE2000** (`delta_e_2000`) classifies observed colors into `ExactSemantic`, `CoreOnly`, `NearDrift` (`ΔE <= 3.0`), or `Untracked`, alongside dimension/opacity drift thresholds (`<= 2px`, `<= 0.05`).
- Snippets follow the mapping that the `CSS-Native` solver assumes. How a layer is sized and placed depends on its parent, so the generator looks up neighboring layers. Sizes that hug or fill are left out, children outside the flow are positioned from their constraints, and components and top-level layers stand on their own. Tailwind classes use the steps that Tailwind 2 has, then the project's own steps, and arbitrary values otherwise. Where the project's Tailwind has no JIT mode, those would do nothing, so they are left out and `layout_notes` names them.
- The size of a `rem`, and how it changes with the window, come from `font-size` rules for the root element in the project's CSS, unless the design system states them.
- Spacing that `gap` cannot express (the legacy baseline, or negative spacing) is a separate rule for the children, `child_css`. Wrapped rows give every child a right and bottom margin and take the same amount from the container's padding. `layout_notes` says when that needs an extra element, or when Tailwind has no matching class.
- Grids are not translated: their children are positioned absolutely.
- Code snippet generation enforces `PlatformRules.css_baseline`: when set to `legacy`, emitted CSS and Tailwind avoid `gap`, `row-gap`, `column-gap`, `inset`, `@layer`, `color-mix()`, and `:has()`, falling back to sibling margins / `space-x-*` / `space-y-*`, and reports clean trailing-zero-stripped `rem` values (e.g. `5.5rem`) with computed px at each `rootScale` viewport breakpoint.

### Finding Values in the Source (`ponte-code/src/source`)

`ponte code places design.fig --repo FOLDER` answers, for every value of the design that can be edited, which file and line sets it. It only reads. An edited layer of a `.ponte` document is searched as it was before, because the code may not have the edit yet. `--node` lists every value of one layer, `--out` draws the layer with its parts marked, and `--json` has everything.

1. `syntax` parses JavaScript and TypeScript with OXC into a small tree with byte ranges. `project` follows imports, `export *` and the packages of a monorepo. Tests, stories, configuration, `node_modules` and build output are skipped.
2. `eval` works out what each component shows without running it: props, defaults, tables of options, templates, `clsx`, conditions, lists and wrappers. Each text keeps the place it was written. It has a limit of steps and depth.
3. `parts` turns this into boxes with their styles from Tailwind classes, inline styles and plain CSS. Everything that sets a property counts, also what is only half understood: `md:p-6`, `!p-2`, `pl-[calc(…)]` or a style from a prop make the value unknown instead of being left out. Stylesheets only count for the files that load them, through imports, or through a `layout`, `template` or `_app` that Next.js puts around a page. The one of a page does not count for other pages in the same layout, unless Next.js can show them together (`@side`). One that nothing imports can still be loaded by an HTML page: its rules count for elements that can be in one with the class that the rule asks for, also if the code only has the start of the class, as in `` `shell-${kind}` `` or `"shell-" + kind`. A rule for the same class that nothing loads makes the value unknown. A class of the project's own that only has a name like one of Tailwind (`.p-card`) is what its rule says. The theme is the one of the nearest `tailwind.config.js`, with the default colors and classes of its version (2 or 3). Tailwind 4 only has the configuration that a stylesheet of its package names with `@config`, and what `@theme` sets makes the classes with that name unknown. A package that gives its classes a prefix, or names a configuration that is not found, only makes those of another package unknown if that one may load its stylesheets. A package with another version than the nearest configuration, or one that cannot be read, does not take that configuration. What an element sets for those in it (`[&>p]:p-2`, `*:p-2`) makes the value unknown there, and so does a rule such as `.page p` in a stylesheet that no file loads, if the element can be in a `.page`. With a preset that cannot be read, another version, or a size of `rem` that cannot be read, the steps that depend on it are unknown.
4. `fit` lays the design over the parts. Both sides may wrap things differently. Texts, sizes, colors and the links of Code Connect give the score. A component only counts with proof, which is an exact text or a link, and each of its elements needs proof in it or enough equal values. Similar looks are not enough, because a wrong place is worse than none. A text or box that differs still belongs together if both sides have only this one left at the same place. Invisible layers are left out.
5. `place` answers for each value:
   - **Found:** file, line, column, byte range and what stands there, whether the code has the design's value, the options of a prop, or the prop to add. If the component is used more than once, its name and number of uses are given.
   - **Not set:** the element is known, but nothing sets this there.
   - **Refused:** with the reason, such as no component, calculated, overruled in a way that is not understood, or more than one place. Ponte does not guess between places.

Limits: values from `calc()`, `@apply` and units other than `px`, `rem` and `%` are not read. It is only known that they set something. A component with more than one possible code match gets the one that fits best.

### Changing the Source

`ponte code change design.fig --repo FOLDER --node ID` shows a diff that could make the code look like the design. The change is one to check: nothing is written without `--write`. `ponte code undo --repo FOLDER` takes the latest write back.

- **What can change:** fixed texts, colors, corner radius and padding. All else is refused with a reason.
- **How (`write`, writes no files):** only the value is replaced, and the formatting stays. A class becomes another one of the design system, or several if the sides differ. An option becomes another option of the same prop. A default becomes a prop on the element that lacks it. A CSS value keeps its unit, and a variable only becomes another variable. Values that the design system does not have are refused, and the nearest ones are named. Transparent colors are written as `rgba()` for old browsers.
- **Check in memory:** each change is applied to a copy, and all components are read again. If any other value is seen to change, the change is refused. What the reader does not know, this check cannot see either.
- **Dark mode:** the colour for dark mode (`dark:bg-black`, `@media (prefers-color-scheme: dark)`, or `.dark .title` if the project turns dark mode on with that class) never changes. A change of the light one says so, in the text and as `dark` in `--json`. If the design shows the dark colour, or an element around has the class `dark`, nothing is suggested.
- **Told with the diff:** how often a shared component is used, values that only count in some states, other tokens with the same value, and layers that would no longer be like the design.

- **Writing (`changes` in `ponte-git`):** nothing is written if a file changed since it was read. Only files in the named folder change. No command of the project is run, and its git repository stays as it is.
- **Browser check:** `--story ID` looks at a story before and after writing, for up to `--wait` seconds after it. Nothing is written if the story does not work before. If the story itself then reports an error, twice in a row and while the Storybook still answers, exactly this write is taken back, whatever was written since. For any other failure, such as a Storybook or browser that ended, or a story that reports an error only sometimes, the change stays, and the command says that it was not checked and fails. It also says if the story looks the same as before, or different every time. A changed story must stay the same for two seconds, because an error can come a moment later. An error that the story does not report, such as one in its play function or behind an error boundary, is not seen. With `--json`, `written` is the id of the checkpoint, `taken_back` tells whether the write was undone, and `story` is what the check found. `--out` saves both pictures next to the design.

What it still cannot see, so check the diff:
- A CSS variable counts with its value in the default theme. In another theme, a change can look different.
- The code is not run. Classes and styles that a script or another package adds while the page runs are not known.
- Classes from CSS modules (`styles.card`), Sass, Less and CSS in JavaScript are not read. Values from them are not found, and they can overrule another value without a note.
- HTML pages are not read. Rules for an `#id` or an attribute in a stylesheet that only an HTML page loads are not seen, and neither is a class such as `dark` that is only there.
- A text with other words is only matched if it stands alone between the same texts and can be seen, but it can still be an unrelated one.

### Sending Edits to Code (`ponte-sync`)

`ponte-sync` holds what the command line, the tools for agents and the app share: which part of the design is compared, the plan, the write and the undo. It gets the layers through a function, so it does not know where they come from.

- **What is sent:** the values of chosen layers, or everything that was edited in a `.ponte` document. An edit that cannot be written, such as an opacity, is listed with its reason. Changes of size, place, layout, strokes, text style, clipping, visibility and boolean operation are never sent. They are only counted, because auto-layout also moves layers that nobody edited.
- **For agents:** `ponte mcp --write-code FOLDER` adds three tools. Without it they do not exist, `--edits` alone does not turn them on, and over HTTP they need the key. `ponte_propose_code_change` only reads, and returns the diff. `ponte_write_code_change` takes the id of a proposal, works it out again, and refuses if the result is not exactly the diff that was shown. A diff over 30,000 characters cannot be written, because nobody has seen all of it. `ponte_undo_code_change` takes back only what the same server wrote.
- **After an edit:** a layer is searched in the code as the code has it, because with its new text or look it can be like another component. That is as it was before the edit, or as it was last written. The new state is only used where nothing in the code is like the old one, such as after someone else wrote its texts. A change is marked as `unsure` then, and also if the code already has the new text somewhere else.
- **What was written (`memory`):** each write keeps the values that the code has after it, as a note in its checkpoint. So the app, the tools for agents and `ponte code change` know it, also after a restart. Other layers with the same place in the code are noted, too. A write that is not in its file any more does not count, whether Ponte took it back or someone else did. A value that was set back in the design after it was written is an edit again, and it is told apart from the edits of this document. If a value would go to another file than the last time, the change is `unsure`. A write that was taken back does not clear that, because it can have been the mistake. Designs are told apart by the key that Figma gave them, or else by their path.
- **In the app:** **Send to code…** compares the edits, or the selected layer, with the code in a folder that the user chose (`--repo` is only suggested), and shows what to look out for, the diff and what is not possible. New layers are left out and counted: the code has no place for them, and a copy of a card that looks like the original must not change the code of that one. `ponte code change` and the tools for agents do the same. It writes only on a click. The code is read again first: if the result is not what was shown, nothing is written, and the new diff is there to check. **Take back** undoes the latest write of this window. All of it runs in the background, and the app does not close in the middle of a write. The window does not look at a story in a browser. `ponte code change --story` does.
- **Never:** a commit, a command of the project, or a file outside the folder.

## Local MCP Server Contract (`ponte-mcp`)

`ponte mcp` speaks MCP JSON-RPC 2.0 (`protocolVersion: "2025-03-26"`) over:
- **stdio** (newline-delimited frames on `stdout`; logs strictly on `stderr`), and
- **Streamable HTTP** (`POST /mcp`, loopback `Host`/`Origin` DNS-rebinding guard, 4 MB body limit).

### Progressive Tools & Token Budgets

| Tool | Purpose | Default Budget |
| --- | --- | --- |
| `ponte_workspace_overview` | Open file stats, attached libraries, media waste, DS rules & counts | compact summary |
| `ponte_get_outline` | Bounded page/subtree hierarchy with GUIDs, sizes, and component tags | < 2,400 chars (~600 tokens) |
| `ponte_find_nodes` | Search nodes by text/name, type, component, or page | bounded limit |
| `ponte_get_node_spec` | Full geometry, styles, bound vars, token matches, drift warnings, snippets | < 10,000 chars (~2,500 tokens) |
| `ponte_measure` | Edge-to-edge redline distances and center deltas between two nodes | compact |
| `ponte_get_tokens` | List/filter Figma variables & DS tokens or resolve nearest token | compact |
| `ponte_resolve_components` | Summarize mapped `.fig` instances -> code components, variants & stories | compact |
| `ponte_export_asset` | Export clean SVG geometry or extract lazy embedded raster media | on-demand |
| `ponte_get_design_diff` | Diff two designs, each a `.fig` or a `.ponte` document with its edits, or two subtrees by GUID/name | compact |
| `ponte_get_design_system` | Rules, tokens and components of the design system, to read once | < 25,000 chars |
| `ponte_propose_edits`, `ponte_apply_edits`, `ponte_undo_edits` | Change the design; only with `--edits` | bounded lists with totals |
| `ponte_propose_code_change`, `ponte_write_code_change`, `ponte_undo_code_change` | Take values of the design to source code; only with `--write-code` | 50 entries per list with totals, diff < 30,000 chars |
| `ponte_render_image` | Render any node GUID to PNG via Skia (`out_path` file and/or base64 MCP image block) | on-demand |

## Roadmap

- **Phase 0 (Complete):** Architecture spec, `ponte-core`, streaming `ponte-fig`, pluggable `ponte-code`, headless `ponte-mcp` + `ponte` CLI, architecture boundary gates.
- **Milestone 1 (Complete):** `ponte-render` (`skia-safe` software raster, glyph outlines, vector networks, instance overrides, gradients, masks), `ponte-app` desktop UI (Inspect/Edit modes, redlines, snippets, exports, undo/redo), Open Code Connect, `ponte fig render`, and MCP tool #10 (`ponte_render_image`).
- **Milestone 2:** `ponte-layout` (`Figma-Exact` vs `CSS-Native`), prompt-cached design-system agent, pre-apply + post-layout geometry linters, shadow-git checkpoints, external Chromium CDP implementation verification.
- **Milestone 3 (In progress):** Live code portals, live real-code variations, AST sync-back to React/CSS. Phase 8 (`ponte live`) takes pictures of real components. Phase 9 shows them on the app's canvas. Phase 10 changes their props and compares all variants. Phase 11 (`ponte code places`) finds the place in the source for each value of the design, and only reads. Phase 12 (`ponte code change`) changes texts, colors, corners and padding there, and can undo it. Phase 13 (`ponte-sync`) sends the edits of a design there, from the app and for agents (`ponte mcp --write-code`).
- **Milestone 4 (In progress):** Vector booleans, procedural WGSL shaders, CRDT multiplayer, sandboxed plugins. So far it reads, draws and edits the boolean shapes that a design has. It also draws fills written in WGSL; they do not move yet. Plugins propose edits, from the command line and in the app.
- **Milestone 5 (In progress):** Creating layers and whole screens, by hand and by agents. So far documents can create, duplicate, delete and move layers, without a way to do it in the app or for agents. The plan is in [`docs/milestone-5.md`](docs/milestone-5.md).
