# Development and testing

Run the default backend suite from the repository root:

```sh
cargo test --workspace --locked
```

To exercise OCCT, install CMake and a C++ compiler, then run:

```sh
cargo test --workspace --locked --features ringwright/occt
```

The suite covers transaction semantics, revision conflicts, constraints, geometry measurements, worker isolation, MCP, and STEP reading. OCCT enables additional geometry and drawing integration tests. Drawing tests cover projection, hidden lines, sheet output, and command validation.

Optional corpus tests fetch external data separately. Follow [NIST](../corpus/nist/README.md) and [ezpz](../corpus/ezpz/README.md); downloaded datasets are ignored by Git. Ignored tests do not run in the default suite.

## Showcase

```sh
cd site
npm ci
npm test
npm run build
```

The automated checks cover asset references, model evidence, mesh parsing, and DOM controls with WebGL unavailable. Live WebGL behavior, responsive framing, and graphics-driver differences also need browser testing.

## Engineering rules

Keep changes focused and include a regression test for behavior changes. The workspace lint configuration disallows unchecked unwraps, unfinished implementations, and unsafe Rust outside the native bridge. Format with `cargo fmt --all`; review lints with `cargo clippy --workspace --all-targets`.

Do not commit credentials, local document stores, downloaded research, dependency caches, compiled binaries, or build output. Site meshes, example STEP files, and credited imagery are intentional user-facing assets.
