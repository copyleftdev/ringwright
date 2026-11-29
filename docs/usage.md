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
