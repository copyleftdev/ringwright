# The ezpz constraint problems

A differential test of Ringwright's sketch solver against another solver's problems and
answers: the 28 constraint problems of [ezpz](https://github.com/KittyCAD/ezpz), the
open-source solver in Zoo Design Studio (MIT).

The problem files are fetched, not committed. `expected.json` holds two things: the answers
ezpz 0.2.29 gave (commit `915882c`, its command-line tool rebuilt to print twelve decimal
places), and the verdict Ringwright reached on each problem, pinned.

```sh
corpus/ezpz/fetch.sh
cargo test --release -p ringwright-core --test ezpz -- --ignored --nocapture
```

`RINGWRIGHT_CORPUS_BLESS=1` rewrites the pinned verdicts from the current run. The answers
from ezpz are only rewritten by hand, from a new run of its tool.

## How a problem is judged

`crates/core/tests/ezpz.rs` reads each problem, writes it as a Ringwright sketch that starts
from the same guesses, and solves it. The solution is then judged three ways, none of which
trusts the solver under test:

- the problem's own constraints, evaluated on the solution by code in the test, must be met
  to 1e-6. This always holds, or the test fails;
- where the problem is fully constrained, every point must be within 1e-6 of where ezpz put it;
- where ezpz says the constraints cannot all be met, Ringwright must refuse too.

## What it found

| Verdict | Problems |
|---|---|
| Same answer as ezpz | 18 |
| Both valid, and the problem leaves freedom, so the two need not agree | 9 |
| Both refuse an inconsistent problem | 1 |

No problem that Ringwright solved came out wrong, and none that ezpz solved was refused.

- **Agreement.** On the 18 the largest distance between the two solvers' points is 1.4e-8;
  the largest error against the problem itself is 5e-16.
- **Freedom.** Nine problems do not fix every point (an arc whose ends may slide or that
  may turn about its centre, a parallelogram with no width, a point held off a line but
  free to move along it). Both
  solvers meet every constraint; where the free points end up is each solver's own choice.
  Ringwright reports how many degrees of freedom remain.
- **Inconsistent.** A point fixed in two places: ezpz returns a compromise and lists the
  constraints it could not meet; Ringwright refuses with `CONSTRAINT_CONFLICT`.

### Gaps it exposed, since closed

When this corpus was first run, three problems could not be said and one was too big.

- **A signed distance from a point to a line** was a gap when this corpus was first run
  (`point_line_distance`, two problems). The sketcher now
  has that constraint, with the same sign: positive to the left of the line's direction.
- **The length of an arc** was the other (`arc_length`, one problem). The sketcher now has
  that constraint too. Its first version stalled on this very problem, whose arc is drawn
  exactly half a turn from where its length puts it: the equation jumped there, and the
  solver could not tell which way to go. The jump is now a little past half a turn.
- **Size.** The largest problem has 1,200 points, and a sketch was limited to 1,024. The
  limit is now 4,096, and what bounds the solver's time is no longer the number of points
  but how many unknowns must be solved together (2,048). This problem comes apart into
  parts of one unknown each and is solved in a few milliseconds.

### How the translation differs from the original

- ezpz has circles; a Ringwright sketch has points. A circle becomes its centre and one
  made-up point on its rim, which adds a degree of freedom the problem does not have.
- `a.x = 3` becomes a distance along x from a point fixed at the origin.
- `symmetric` becomes three constraints through a made-up midpoint.
- `lines_at_angle(…, 720deg)` is taken as an angle of 0.
- ezpz was not asked which variables it considers under-constrained, so the two solvers'
  counts of freedom are not compared.
