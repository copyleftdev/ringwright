//! Large sketches: that the limits are where they say, that what bounds the
//! solver's time is the size of what must be solved together and not the
//! number of points, and how long each kind takes as it grows.
//!
//! ```sh
//! cargo test --release -p ringwright-core --test sketch_scale -- --ignored --nocapture
//! ```
// Test code: a failed unwrap is a failed test.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use ringwright_core::doc::{Constraint, Scalar, Sketch};
use ringwright_core::limits;
use ringwright_core::schema::FailureCode;
use ringwright_core::sketch;
use std::collections::BTreeMap;
use std::time::Instant;

fn sketch_of(points: BTreeMap<String, [f64; 2]>, cs: Vec<(Constraint, f64)>) -> (Sketch, Vec<f64>) {
    let (constraints, values) = cs.into_iter().unzip();
    let sketch = Sketch {
        points,
        constraints,
        profiles: BTreeMap::new(),
        point_sets: BTreeMap::new(),
        arcs: vec![],
        on: None,
        plane: None,
        offset: None,
    };
    (sketch, values)
}

/// A count as a float; these are far below 2^53.
#[allow(clippy::cast_precision_loss)]
fn float(n: usize) -> f64 {
    n as f64
}

/// A point's drawn place: where it belongs, pushed off by up to 0.2.
fn drawn(i: usize, at: [f64; 2]) -> [f64; 2] {
    let wobble = |k: usize| (float((i * 37 + k * 11) % 41) / 41.0 - 0.5) * 0.4;
    [at[0] + wobble(0), at[1] + wobble(1)]
}

/// `n` points, each placed from the one before by a distance along x and
/// along y: the outline of a part, as a build script draws it.
fn outline(n: usize) -> (Sketch, Vec<f64>) {
    let name = |i: usize| format!("p{i:05}");
    let place = |i: usize| [float(i % 50) * 3.0, float(i / 50) * 3.0];
    let points = (0..n).map(|i| (name(i), drawn(i, place(i)))).collect();
    let mut cs = vec![(Constraint::Fix { p: name(0), at: [0.0, 0.0] }, 0.0)];
    for i in 1..n {
        let (from, to) = (place(i - 1), place(i));
        let (dx, dy) = (to[0] - from[0], to[1] - from[1]);
        let x = Constraint::DistanceX { a: name(i - 1), b: name(i), value: Scalar::Num(dx) };
        let y = Constraint::DistanceY { a: name(i - 1), b: name(i), value: Scalar::Num(dy) };
        cs.extend([(x, dx), (y, dy)]);
    }
    sketch_of(points, cs)
}

/// `n` points in two rows, held by distances: along each row, between the
/// rows and across each bay. One end is fixed and the other is level with
/// it, so every point depends on every other and nothing comes apart.
fn truss(n: usize) -> (Sketch, Vec<f64>) {
    let bays = n / 2;
    let name = |row: usize, i: usize| format!("r{row}c{i:05}");
    let place = |row: usize, i: usize| [float(i) * 4.0, float(row) * 3.0];
    let mut points = BTreeMap::new();
    for i in 0..bays {
        for row in 0..2 {
            points.insert(name(row, i), drawn(2 * i + row, place(row, i)));
        }
    }
    let dist =
        |a: String, b: String, d: f64| (Constraint::Distance { a, b, value: Scalar::Num(d) }, d);
    let mut cs = vec![
        (Constraint::Fix { p: name(0, 0), at: [0.0, 0.0] }, 0.0),
        // What turns the truss is set at its far end, so no part of it can be placed first.
        (Constraint::Horizontal { a: name(0, 0), b: name(0, bays - 1) }, 0.0),
    ];
    for i in 0..bays {
        cs.push(dist(name(0, i), name(1, i), 3.0));
        if i + 1 < bays {
            cs.push(dist(name(0, i), name(0, i + 1), 4.0));
            cs.push(dist(name(1, i), name(1, i + 1), 4.0));
            cs.push(dist(name(0, i), name(1, i + 1), 5.0));
        }
    }
    sketch_of(points, cs)
}

#[test]
fn a_sketch_at_the_point_limit_is_solved_and_one_over_it_is_refused() {
    let (sk, values) = outline(limits::SKETCH_POINTS_MAX);
    let began = Instant::now();
    let solved = sketch::solve("s", &sk, &values, 1e-9).unwrap();
    assert_eq!(solved.degrees_of_freedom, 0);
    assert!(solved.max_residual < 1e-9 && solved.decomposition.largest_part <= 2);
    // Every point is where the dimensions put it, not where it was drawn.
    let last = solved.points[&format!("p{:05}", limits::SKETCH_POINTS_MAX - 1)];
    let n = limits::SKETCH_POINTS_MAX - 1;
    assert!(
        (last[0] - float(n % 50) * 3.0).abs() < 1e-9
            && (last[1] - float(n / 50) * 3.0).abs() < 1e-9
    );
    assert!(began.elapsed().as_secs() < 30, "took {:?}", began.elapsed());

    let (sk, values) = outline(limits::SKETCH_POINTS_MAX + 1);
    let err = sketch::solve("s", &sk, &values, 1e-9).unwrap_err();
    assert_eq!(err.code, FailureCode::LimitExceeded);
    assert_eq!(err.details["limit"], "sketch points");
}

#[test]
fn too_much_to_solve_together_is_refused_before_it_is_tried() {
    // Within the limit on points, but every point depends on every other.
    let points = limits::SKETCH_COUPLED_UNKNOWNS_MAX / 2 + 100;
    assert!(points < limits::SKETCH_POINTS_MAX);
    let (sk, values) = truss(points);
    let began = Instant::now();
    let err = sketch::solve("s", &sk, &values, 1e-9).unwrap_err();
    assert_eq!(err.code, FailureCode::LimitExceeded, "{err:?}");
    assert_eq!(err.details["limit"], "sketch unknowns that must be solved together");
    assert_eq!(err.details["max"], limits::SKETCH_COUPLED_UNKNOWNS_MAX);
    // Refused on its size, not after minutes of trying.
    assert!(began.elapsed().as_secs() < 20, "took {:?}", began.elapsed());
}

#[test]
fn a_conflict_in_a_large_sketch_names_the_constraints_at_fault() {
    // Three thousand points, and one dimension stated twice with two values.
    let (mut sk, mut values) = outline(3000);
    let twice =
        Constraint::DistanceX { a: "p00100".into(), b: "p00101".into(), value: Scalar::Num(7.0) };
    sk.constraints.push(twice);
    values.push(7.0);
    let err = sketch::solve("s", &sk, &values, 1e-9).unwrap_err();
    assert_eq!(err.code, FailureCode::ConstraintConflict, "{err:?}");
    let named: Vec<u64> = err.details["conflicting"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["index"].as_u64().unwrap())
        .collect();
    // After the fix, point i brings constraints 2i - 1 (along x) and 2i: the dimension
    // from p00100 to p00101 along x is 201. The second statement of it is the last.
    assert_eq!(named, vec![201, 5999], "{:#}", err.details);
}

#[test]
#[ignore = "a timing run, not a check"]
fn how_long_a_sketch_takes_as_it_grows() {
    for (what, make, sizes) in [
        ("comes apart", outline as fn(usize) -> (Sketch, Vec<f64>), &[1024, 2048, 4096][..]),
        ("all coupled", truss, &[64, 128, 256, 512][..]),
    ] {
        for &n in sizes {
            let (sk, values) = make(n);
            let began = Instant::now();
            let solved = sketch::solve("s", &sk, &values, 1e-9);
            let took = began.elapsed().as_secs_f64();
            match solved {
                Ok(s) => println!(
                    "{what:12} {n:5} points {:6} constraints: {took:8.3} s, {} part(s), largest {}, \
                     freedom {}, residual {:.1e}",
                    sk.constraints.len(),
                    s.decomposition.parts,
                    s.decomposition.largest_part,
                    s.degrees_of_freedom,
                    s.max_residual
                ),
                Err(f) => println!("{what:12} {n:5} points: {took:8.3} s, {:?} {}", f.code, f.message),
            }
        }
    }
}
