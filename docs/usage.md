# Using Ringwright

## Transactions

`init plate --revision 1` creates a built-in example. `create NAME` starts an empty document at r1. Run `schema` to discover the JSON feature and check vocabulary.

A transaction names a document and base revision, operations, and checks. `dry-run FILE` evaluates it without changing the head. Review the returned evidence before passing its candidate digest to `commit`. The base revision protects against stale edits; the key makes a repeated commit idempotent. `export` returns the artifact location in JSON.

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

Start the stdio server with `ringwright mcp`. For a client using an `mcpServers` configuration, adapt this example to your installation:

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
