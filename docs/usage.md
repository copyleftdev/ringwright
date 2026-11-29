# Using Ringwright

## Make a change, then save it

Start with `init plate --revision 1` to explore a ready-made part, or use `create NAME` to begin an empty document at revision r1. Run `schema` when you need the supported features, checks, and JSON format.

A transaction is a JSON description of the change you want to make. It names your part, the revision you are editing, the operations to apply, and the checks to run.

`dry-run FILE` lets you try that change before saving it. Read the check results, then pass the preview’s identifier (its candidate digest) to `commit`. The base revision prevents you from accidentally applying an edit to an out-of-date part. The commit key lets you safely retry the same request without saving the change twice. Use `export` to create a file; its JSON response tells you where that file was written.

The root README walks through [a complete transaction](../examples/widen-plate.json). The showcase has larger creation transactions under `site/public/downloads/`. For example:

```sh
ringwright --backend occt create hero-flange
ringwright --backend occt dry-run site/public/downloads/flange.json
```

Commit the returned candidate against r1 before exporting r2. These showcase models use assumed dimensions for demonstration.

## Backend and storage

Global options precede the command: `--store DIR`, `--backend truck|occt`, and `--timeout-ms N`. OCCT must be enabled when compiling to select it. The default is the most capable compiled backend. `backends` lists those available.

Each command prints one JSON document: `{ "ok": true, "result": ... }` or `{ "ok": false, "failure": ... }`. Exit codes are 0 for success, 1 for a failure, 3 for completed checks that failed, and 101 for an internal invariant failure.

## Viewer and drawings

With `ringwright-view` installed on PATH or beside the CLI:

```sh
ringwright view --document plate
ringwright view --document plate --image plate.png --look top
ringwright --backend occt drawing --document plate --out plate.pdf
```

Image rendering still requires a compatible graphics environment. `RINGWRIGHT_VIEWER` can name a different viewer executable. Drawing output also supports `.svg` and `.dxf`.

## MCP

MCP (Model Context Protocol) lets a compatible AI assistant call Ringwright’s tools. Start the server with `ringwright mcp`, or let your client start it for you. For a client using an `mcpServers` configuration, replace the example paths below with your installed binary and the folder where you want to keep your parts:

```json
{
  "mcpServers": {
    "ringwright": {
      "command": "/path/to/ringwright",
      "args": ["--store", "/path/to/cad-store", "mcp"]
    }
  }
}
```

Use absolute paths so the client's working directory does not change where documents are stored. The tools use the same transaction and check semantics as the CLI.

## Shared workers (Unix)

```sh
ringwright serve --socket /tmp/ringwright.sock &
export RINGWRIGHT_SERVER=/tmp/ringwright.sock
ringwright inspect plate
ringwright serve --stats
ringwright serve --stop
```

The server bounds concurrent geometry workers and caches builds. Document stores remain the record of committed revisions.

## Edit one dimension in the viewer

File and OBJ viewing stay read-only. Open a separate local edit window with an
explicit CLI, store, document, base, backend, driving parameter, and nonempty
JSON array of checks. For example, with the default Truck build:

```sh
cargo build -p ringwright -p ringwright-view
target/debug/ringwright --store ./.ringwright --backend truck init plate --revision 17
cat > plate-checks.json <<'JSON'
[
  {"kind":"valid_solid","body":"plate.body"},
  {"kind":"min_hole_edge_clearance","pattern":"plate.holes",
   "boundary":"plate.outer_profile","at_least":5,"unit":"mm"}
]
JSON
target/debug/ringwright-view --edit target/debug/ringwright ./.ringwright \
    plate r17 truck plate.width plate-checks.json
```

Try **140 mm**, then select **Preview**. The window draws the candidate mesh,
shows the change and check evidence, and enables **Apply** only once a passing
candidate is displayed. At **94 mm** the clearance check fails and Apply stays
disabled. Editing the value or cancelling discards the reviewed candidate.
A simultaneous edit can make the candidate stale; **Reload HEAD** then
**Preview** again. If a commit is unconfirmed, **Retry Apply** repeats only the
same request. Closing before Apply does not write a revision. Once Apply has
started, the window waits for its result before closing.

This mode sends transactions to the local CLI, does not follow the document's
shared scene file, and does not edit from face picks. The preview is a review
mesh; check evidence comes from the engine, not the viewport.
