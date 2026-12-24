# Milestone 4: multiplayer

Status: proposed. Nothing is built.

Several people edit one design at the same time, each in their own Ponte, and end up with the same
design. It needs no account and no server of ours. Someone who loses the connection keeps working, and
their changes are merged when they are back.

## How it works for people

1. Ana opens a design and chooses **Share**. She gets an invitation, a text to paste into any chat.
2. Ben chooses **Join** and pastes it. Ponte checks that he has the same `.fig`, or offers to get it.
3. Both see each other's changes, pointers and selections. Undo takes back only one's own changes.
4. When Ana stops sharing, everyone keeps the design as it is and can save it as a `.ponte` file.

## The main idea: share the edits, not the result

Every change in Ponte is already an `Edit` that can be written as JSON. Each person keeps the list of
all edits, and all lists are sorted in the same way, by a counter and then by person. The design is
the starting point plus the list. Two people with the same edits then have the same design, in
whatever order the edits arrived. That makes the list a CRDT.

If an edit arrives that belongs earlier in the list, Ponte takes back the ones after it, applies it,
and applies them again.

Why not the other ways:

| Option | Why not |
|---|---|
| Share values, the last one wins | Auto-layout computes many values from one edit. If two people each widen a button in a row, the last position of the third button fits neither |
| A CRDT library (`loro`, `yrs`, `automerge`) | It would hold a second copy of the design and knows no layout rules, so its merged result could be one that Ponte refuses |
| One computer decides the order | Simpler, but nobody can work while it is away |

### What happens when two people change the same thing

| Case | Result |
|---|---|
| Different properties, or different layers | Both stay |
| The same property | The later one in the list wins, for everyone |
| The same text | The later text wins as a whole. Letters are not merged |
| One deletes a layer, another edits it | It is deleted. If the deletion is undone, the other's edits are there again |
| Two moves that would put layers inside each other | The second one is left out |
| An edit no longer fits | The whole step is left out, and its author is told which layer it was |

### Undo

Undo adds a note to the list that one step does not count, and redo takes the note back. The others
apply their list without that step. So nobody undoes the work of someone else.

## Risks

| Risk | What the plan does |
|---|---|
| **Applying edits again is slow** in large designs or after a long time offline | Measured first, in step 1. Target: 500 edits in a second on a large real design. If it is much slower, the plan changes before anything is built on it |
| **Fonts differ between computers**, so the same text has another size | Values that people set stay the same for all, but positions that follow from a text can differ. Ponte names the missing fonts when someone joins |
| **Two copies drift apart** through a bug, or an edit that only fits on one computer | Copies compare a checksum of what people set. If it differs, one takes the state of the person who shares, and keeps its own in a file first |
| **The list grows without end** | Edits that everyone has become part of the starting point. Who comes back later has their own edits added at the end |
| **Undo only goes back 500 steps** (`MAX_UNDO_STEPS`), and only from the end | The list needs a history of its own in `ponte-doc` |
| **Strangers** | The connection is encrypted with a key from the invitation. Edits from others pass the same checks and limits as a `.ponte` file by anyone. Sharing is off until someone chooses it |

## Steps

Each step is a pull request of its own.

### 1. The shared list (`ponte-doc`)

Order, merging, undo per person, and the checksum. No network and nothing in the app.

Done when several copies of a design get random edits, in random order, with some arriving late or
twice, and all are equal at the end. Also with fonts of different sizes, where only computed positions
may differ. The time for 500 edits is measured on a real design.

### 2. The connection (a new crate, `ponte-share`)

- The person who shares listens on their computer. The others connect to it, and it passes edits on.
- Encryption with `snow` (the Noise protocol). Only this crate may use it, and the network;
  `architecture_gates.rs` checks the crates.
- Limits for message size, speed, number of edits and people (8 to begin with).
- `ponte share` and `ponte join` on the command line, which also serve the tests.

Done when two processes stay equal although the connection is cut, slow, or sends garbage.

### 3. Sharing in the app

- **Share**, **Join**, who is there, and a clear sign while a design is shared.
- Changes by others wait while one's own drag goes on. What is typed but not applied stays.
- A preview by a plugin or an agent stays valid if others only changed other layers. Today any edit
  makes it outdated.

Done when the window tests do this with two apps, and a try on two computers finds nothing lost.

### 4. Seeing each other

Pointers, selections with names and colours, and drags while they happen. None of it is saved. After
that, sending the `.fig` to someone who does not have it, and guests who can only look.

### 5. Agents

`ponte mcp --join` makes an agent one of the people, with its own undo. Until then, a shared design does
not follow a `.ponte` file that an agent changes; the app shows the bar for a changed file that it has.

## Not in this milestone

- Merging letters within one text, comments, voice, and a history of versions.
- Changes to the `.fig`: as today, it is never written.
- Accounts, and a server run by us.

## What it needs from Milestone 5

Step 1 has to know the edits that create, delete and move layers (phase 5.1, pull request 62), because
these are the hard ones to merge. Their GUIDs are already random per open document, so two people can
create layers at the same time. Later edits, such as those of 5.2, need no work here if the same edits
on the same design always give the same result.

`create` and `reparent` name a place by its number. The list has to name the sibling below instead, as
`.ponte` files do, or a layer lands one off when someone else added one.

## Decisions

1. **Where can people connect from?** Proposed: the same network or a VPN first. Working over the
   internet needs a computer in between that everyone can reach. That can be added later as a small
   program that a team runs itself, and it could not read the design. The steps above stay the same.
2. **Who can edit?** Proposed: everyone with the invitation, until step 4 adds guests who only look.
3. **What if two people change the same text?** Proposed: the later one wins as a whole.
