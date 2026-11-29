# Ringwright

Headless parametric CAD for engineering agents. Create geometry with JSON transactions, inspect measured checks, commit revisions, and export STEP through a CLI or MCP server.

Ringwright is experimental. The showcase uses explicitly dimensioned models; it does not reconstruct accurate dimensions automatically from a photograph.

## Install from source

Requires a Rust toolchain and a native linker. Build the Rust-only backend:

```sh
cargo install --path crates/cli --locked
ringwright backends
ringwright schema
```

For Open CASCADE modeling, STEP import, face history, and drawing sheets, install CMake and a C++ compiler, then build with OCCT:

```sh
cargo install --path crates/cli --locked --features occt
```

The optional native viewer is a separate binary:

```sh
cargo install --path crates/viewer --locked
```

## Make a checked edit

From the repository root, create a plate fixture and evaluate the supplied transaction:

```sh
ringwright init plate --revision 1
ringwright inspect plate
ringwright dry-run examples/widen-plate.json
```

Copy `result.candidate_digest` from the successful dry-run response. Commit that candidate, replacing `DIGEST` below, and export the new revision:

```sh
ringwright commit --document plate --candidate DIGEST --base r1 --key widen-plate-1
ringwright export --document plate --revision r2
ringwright history plate
```

Commands print JSON. Document revisions and exports live in `.ringwright/` by default; use `--store DIR` to choose another location. A failed check prevents committing the candidate.

## Capabilities

- Parametric sketches, constraints, extrusions, revolutions, lofts, sweeps, patterns, booleans, fillets, chamfers, and shells, with support depending on the backend.
- Dry-run candidates, revision checks, idempotent commits, and measured geometry evidence.
- STEP export, a separate STEP reader, and OCCT STEP import.
- Native model viewing, image rendering, and OCCT SVG/PDF/DXF drawing sheets.
- CLI, stdio MCP tools, and a shared worker server on Unix.

Use `ringwright schema` and `ringwright inspect DOCUMENT` for supported operations and checks. Thickness, overhang, and assembly checks use sampling; inspect their evidence and sampling limits before relying on a result.

## Documentation

- [Usage and MCP setup](docs/usage.md)
- [Development and testing](docs/testing.md)
- [Three.js showcase](site/README.md), including downloadable example transactions and STEP models

## Source layout

| Directory | Purpose |
| --- | --- |
| `crates/core` | Documents, schema, constraints, transactions, measurements, and revision storage |
| `crates/geom` | Truck and OCCT geometry backends |
| `crates/occt-bridge` | Native OCCT bridge |
| `crates/stepcheck` | Independent STEP reader |
| `crates/cli` | CLI, MCP, worker server, and integration tests |
| `crates/viewer` | Optional wgpu viewer |
| `site` | Static interactive showcase |
| `corpus` | Optional test-data fetchers and pinned expectations |

## License

Ringwright source is available under either [MIT](LICENSE-MIT) or [Apache-2.0](LICENSE-APACHE), as declared in the Cargo manifests. Third-party dependencies, fonts, and photographs retain their own licenses; see [third-party notices](THIRD_PARTY_NOTICES.md).
