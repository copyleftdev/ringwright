# NIST MBE PMI test cases

33 STEP files for 11 machined parts from the NIST MBE PMI Validation and Conformance
Testing project: Combined Test Cases CTC 1 to 5 and Fully-Toleranced Test Cases FTC 6 to
11, with Simplified Test Cases STC 6 to 10 that share the FTC geometry. Each part comes
as AP203 geometry only, AP203 with graphical PMI, and AP242 with semantic PMI, exported
by different CAD systems. FTC 8 also has a tessellated variant with no exact B-rep.

Source: <https://www.nist.gov/el/systems-integration-division-73400/mbe-pmi-validation-and-conformance-testing/download-free-cad>

NIST states that "the test cases, CAD models, and STEP files can be used without any
restrictions", asks for acknowledgement, and does not allow its logo in promotional
material. Its use here does not imply a recommendation or endorsement by NIST. The
archive's own README notes that these "are NOT reference STEP files without any errors".

The files are not in this repository. `fetch.sh` downloads the archive (14 MB), checks
it against a pinned SHA-256 and unpacks it into `files/`.

```sh
corpus/nist/fetch.sh
cargo test --release -p ringwright --features occt --test corpus -- --ignored --nocapture
```

The run takes about three minutes in a release build. Each file goes through `ringwright probe-step`, which
reports what the parser finds in it, what the kernel makes of it, whether the kernel's
own export reads back as the same body, and whether Ringwright's independent reader
agrees, both on the file and on the kernel's export of it.

## What is checked

For every file:

- the Part 21 parser reads it;
- if the kernel imports it: at least one solid, valid by the kernel's checker, a closed
  tessellation, mesh volume within 1% of the exact volume;
- the round trip keeps the solid and face counts, and moves volume and area by at most
  1e-5 relative;
- where the independent reader can read the file, it agrees with the kernel's volume
  within 1e-5 relative.

Across files: exports of one part by different CAD systems agree in volume within 2e-3.

Against `expected.json`: source digest, instance and PMI counts, solids, faces, surface
kinds, volume and area to 1e-9, whether the round trip was exact, and what the
independent reader said. `RINGWRIGHT_CORPUS_BLESS=1` rewrites that file from a run; do
that only after reading what changed.

## What it found (2026-11-17, OCCT 7.8.1)

- All 33 files parse. 32 import as one valid solid of 6 to 663 faces. The tessellated
  FTC 8 variant is refused: it holds no exact B-rep.
- The round trip through OCCT's own STEP writer and reader is exact (below 1e-9) on 20
  files. On 12 it moves the volume, by more than 1e-6 on three (CTC 2 twice, FTC 7),
  worst 6e-6. Face counts never change.
- Ringwright's independent reader reads all 32 imported parts and agrees with the
  kernel on every one: within 1e-6 on 26, and between 1.3e-6 and 5.0e-6 on six. Those
  six are exports of CTC 2, CTC 5, FTC 7 and FTC 11.
- The largest gap, 5.0e-6 on one export of CTC 2 (663 faces, 34 of them trimmed
  splines), is not a sampling error: four times the sampling moves the reader's volume
  by 5e-8. On the same file OCCT's two integration modes differ from each other by
  1.5e-6 and its round trip moves the volume by 6.2e-6. The readers disagree by about
  as much as the kernel disagrees with itself, and nothing here says which is right.
- Three things were needed to read the last seven files. None of them gives its edges
  in the parameter plane of their surfaces, so edge samples are projected onto spline
  surfaces by marching, across the seam where a surface closes on itself. One file's
  vertices sit 2.5 micrometres off their edge curve; the file declares an uncertainty
  of 5, and the reader now honours each file's declared uncertainty.
- On OCCT's exports of the same parts the reader reads 31 of 32, using the
  parameter-space curves OCCT writes. The one it refuses is that same off-curve vertex:
  OCCT's export keeps the gap but declares an uncertainty of 1e-7.
- Recognising B-splines that are exactly a plane, cylinder, cone, sphere or torus was
  added and tested, and helped with none of these files: their spline faces are
  freeform.
- The exports of one part are not identical solids. Volume spread ranges from 3e-9
  (FTC 9) to 1.1e-3 (FTC 11); face counts differ between exports of most parts. Both
  readers see the same differences, so they are in the files.
- The files carry up to 63 tolerances, 39 dimensions and 91 graphical annotations each.
  Ringwright counts them and reads none of them; that is gate C.
