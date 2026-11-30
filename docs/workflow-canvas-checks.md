# Workflow canvas checks

The graph editor's canvas (`apps/desktop/src/workflow-builder/builder.tsx`)
is React Flow. Its interactions come from the library: a React Flow upgrade
can change them without any change in DeckPilot's code. This page says what
is tested automatically and what to check by hand after such an upgrade, or
after a change to how the builder handles the canvas's changes
(`onNodesChange`, `onEdgesChange`, `onConnect`).

## Automated: `workflow-builder/canvas-interactions.test.tsx`

Vitest with jsdom, in the Frontend job of CI. The tests render the real
builder with the real React Flow, send the mouse and key events React Flow
listens to, and read the graph the builder hands on (the engine's
validation, `api.validateWorkflowGraph`), not React Flow's internals:

| Interaction                         | Checked                                                                           |
| ----------------------------------- | --------------------------------------------------------------------------------- |
| Drag a node                         | It follows the pointer over several moves; the others stay; one Undo puts it back |
| Arrow keys on the selected node     | It moves right, then down, and nothing else                                       |
| Delete (⌦) the selected node        | The node and its connections are removed                                          |
| Click a connection, then ⌫          | The connection is selected, then removed; the nodes stay                          |
| Drag from an output to another node | The connection is added (`hello` *Next* → `bye`)                                  |

Each test fails when the builder stops handling that change (checked by
disabling each handler in turn).

jsdom has no layout. The tests give nodes and the canvas a size, and say
which port is under the pointer (`document.elementFromPoint`); everything
else is React Flow's own code. So they prove that the events reach React
Flow and that its changes reach the graph, but not:

- where things are drawn (node and port positions, connection paths, the
  minimap, the background grid);
- hit areas: whether a click on the drawn connection, or a drop near a
  port, is where React Flow expects it;
- the feel of dragging: thresholds, snapping, panning at the edge, zoom.

## By hand

In a development session (`docs/development.md`) or an installed build,
with a workflow of a few nodes open in the graph editor, both at 100 % and
zoomed out:

1. Drag a node: it follows the pointer without a jump and stays where it
   is dropped. Undo puts it back in one step.
2. Click a node, press the arrow keys: it moves a small step each time.
3. Press ⌫ with a node selected: it and its connections disappear.
4. Click on a connection's line (not only its label): it is highlighted;
   ⌫ removes it.
5. Drag from a node's *Next* port to another node: the line follows the
   pointer, snaps to the target port, and the connection is added. A
   connection the engine refuses (into the start node, a cycle) shows as
   refused while dragging and says why when dropped.
6. Drag an existing connection's end to another node (reconnect).
7. Pan and zoom with the mouse and the controls; the minimap follows and
   can be dragged.
8. Light and dark appearance: nodes, connections and the minimap are
   readable in both.
