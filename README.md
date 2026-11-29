# Ringwright

**Build a part. Check the fit. Keep the design editable.**

Ringwright gives you and your AI tools a way to design 3D parts with code. Describe the dimensions and features in JSON, preview a change, and check the result before saving it. When you’re ready, export a STEP file to open in other CAD tools.

Think of a mounting plate that needs to be a little wider. You change its width, Ringwright rebuilds the part, and your checks decide whether that edit can be saved. Each saved revision keeps a record of what changed.

[Explore the 3D showcase](https://copyleftdev.github.io/ringwright/) · [Try your first edit](#try-your-first-edit) · [Connect an AI assistant](docs/usage.md#mcp)

## What can you make?

Start with a bracket, a flange, a heat sink, or a funnel—the showcase includes models you can rotate and download. For your own parts, you can:

- **Build up a shape.** Draw a sketch, add dimensions and relationships, then give it depth or revolve it around an axis.
- **Add the details.** Create holes, pockets, rounded edges, and repeated features. Available operations depend on the geometry backend you choose.
- **Check your work.** Measure dimensions, volume, and clearances before saving a change. Failed checks block that edit.
- **Take it into other tools.** Export STEP models, view parts in the optional desktop viewer, or create drawing sheets with the Open CASCADE backend.

Use Ringwright directly from your terminal, in a script, or through an AI assistant that supports MCP (Model Context Protocol). You provide the design instructions; Ringwright builds and checks the geometry.

## Try your first edit

You’ll need Rust and a native linker installed. Clone the repository and install the command-line tool:

```sh
git clone https://github.com/copyleftdev/ringwright.git
cd ringwright
cargo install --path crates/cli --locked
```

This installs the Rust-only geometry backend. Now create the example plate and preview an edit that sets its width to 120 mm:

```sh
ringwright init plate --revision 1
ringwright inspect plate
ringwright dry-run examples/widen-plate.json
```

`dry-run` builds a preview and runs the checks without changing your saved part. Its JSON response includes `result.candidate_digest`, an identifier for that exact preview.

Copy that identifier in place of `DIGEST` below to save the edit. Then export the new revision:

```sh
ringwright commit --document plate --candidate DIGEST --base r1 --key widen-plate-1
ringwright export --document plate --revision r2
ringwright history plate
```

The export response tells you where to find the STEP file. By default, Ringwright keeps your parts, revisions, and exports in `.ringwright/`. Use `--store DIR` to keep them somewhere else.

## Ready for more?

For the Open CASCADE geometry backend, install CMake and a C++ compiler, then reinstall with the `occt` feature. This adds STEP import, face history, and drawing sheets, alongside more modeling operations:

```sh
cargo install --path crates/cli --locked --features occt
```

To open your parts in a desktop window, install the optional viewer:

```sh
cargo install --path crates/viewer --locked
ringwright view --document plate
```

`ringwright backends` lists the backends in your installation. `ringwright schema` describes the available commands and JSON format.

## A few things to know

Ringwright is still experimental. The showcase models use chosen dimensions; the photographs are references, and Ringwright does not automatically recover accurate dimensions from them.

Some checks—including wall thickness, overhangs, and assembly clearances—sample the geometry. Their reports include sampling limits, so you can judge what was checked. Passing a check is useful evidence, not a guarantee that a part is suitable for manufacture.

## Keep exploring

- [Using Ringwright](docs/usage.md): transactions, storage, viewing, and MCP setup.
- [Building and testing](docs/testing.md): work on the engine and run its checks.
- [Running the showcase](site/README.md): explore the website and its example models.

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
