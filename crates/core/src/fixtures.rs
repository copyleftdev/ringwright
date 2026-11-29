//! Built-in fixture documents.

use crate::doc::*;
use crate::schema::SCHEMA_VERSION;
use std::collections::BTreeMap;

fn s(text: &str) -> String {
    text.to_string()
}

fn driving(value: f64, description: &str) -> Parameter {
    Parameter {
        value: Some(value),
        expr: None,
        unit: s("mm"),
        greater_than: Some(0.0),
        description: s(description),
    }
}

fn expr(text: &str) -> Scalar {
    Scalar::Expr(s(text))
}

fn all(feature: &str, role: &str, expect: usize) -> Reference {
    Reference {
        feature: s(feature),
        role: s(role),
        select: Select::All,
        expect: Expect::Exactly(expect),
    }
}

/// Four points named `{prefix}0..3`, counter-clockwise from the lower left.
fn rectangle_names(prefix: &str) -> Vec<String> {
    (0..4).map(|i| format!("{prefix}{i}")).collect()
}

/// The constraints of a rectangle `width` by `height` centred on point `o`.
fn centred_rectangle(prefix: &str, width: &str, height: &str) -> Vec<Constraint> {
    let p = |i: u8| format!("{prefix}{i}");
    vec![
        Constraint::Horizontal { a: p(0), b: p(1) },
        Constraint::Horizontal { a: p(3), b: p(2) },
        Constraint::Vertical { a: p(0), b: p(3) },
        Constraint::Vertical { a: p(1), b: p(2) },
        Constraint::DistanceX { a: p(0), b: p(1), value: expr(width) },
        Constraint::DistanceY { a: p(0), b: p(3), value: expr(height) },
        Constraint::Midpoint { a: p(0), b: p(2), at: s("o") },
    ]
}

/// The plate outline and the hole centres, both centred on the origin.
fn plate_sketch() -> Sketch {
    let corners = |prefix: &str, w: f64, h: f64| {
        [(-w, -h), (w, -h), (w, h), (-w, h)]
            .into_iter()
            .zip(rectangle_names(prefix))
            .map(|((x, y), name)| (name, [x / 2.0, y / 2.0]))
            .collect::<Vec<_>>()
    };
    let mut points: BTreeMap<String, [f64; 2]> = [(s("o"), [0.0, 0.0])].into();
    points.extend(corners("c", 100.0, 60.0));
    points.extend(corners("h", 80.0, 40.0));
    let mut constraints = vec![Constraint::Fix { p: s("o"), at: [0.0, 0.0] }];
    constraints.extend(centred_rectangle("c", "plate.width", "plate.height"));
    constraints.extend(centred_rectangle("h", "holes.spacing_x", "holes.spacing_y"));
    Sketch {
        points,
        constraints,
        profiles: [(s("outer_profile"), rectangle_names("c"))].into(),
        point_sets: [(s("hole_centers"), rectangle_names("h"))].into(),
        arcs: vec![],
        on: None,
        plane: None,
        offset: None,
    }
}

fn plate_features() -> Vec<Feature> {
    vec![
        Feature { id: s("plate.sketch"), version: 1, def: FeatureDef::Sketch(plate_sketch()) },
        Feature {
            id: s("plate.extrude"),
            version: 1,
            def: FeatureDef::Extrude {
                profile: all("plate.sketch", "outer_profile", 1),
                depth: expr("plate.thickness"),
            },
        },
        Feature {
            id: s("plate.holes"),
            version: 1,
            def: FeatureDef::HolePattern {
                target: all("plate.extrude", "body", 1),
                centers: all("plate.sketch", "hole_centers", 4),
                diameter: expr("holes.diameter"),
                depth: None,
            },
        },
    ]
}

/// RFC 0001 section 3: a 100 x 60 x 8 mm plate with four 6 mm through-holes whose
/// centres form an 80 x 40 mm rectangle constrained about the plate centre.
pub fn plate() -> Document {
    Document {
        schema_version: SCHEMA_VERSION,
        name: s("plate"),
        unit: s("mm"),
        tolerance: Tolerance { linear: 1e-6, angular: 1e-9 },
        parameters: [
            (s("plate.width"), driving(100.0, "Plate width along X")),
            (s("plate.height"), driving(60.0, "Plate height along Y")),
            (s("plate.thickness"), driving(8.0, "Plate thickness along Z")),
            (s("holes.diameter"), driving(6.0, "Through-hole diameter")),
            (s("holes.spacing_x"), driving(80.0, "Hole pattern spacing along X")),
            (s("holes.spacing_y"), driving(40.0, "Hole pattern spacing along Y")),
        ]
        .into(),
        features: plate_features(),
        names: [
            (s("plate.outer_profile"), all("plate.sketch", "outer_profile", 1)),
            (s("plate.body"), all("plate.holes", "body", 1)),
            (s("plate.holes"), all("plate.holes", "holes", 4)),
        ]
        .into(),
        outputs: vec![
            Output { id: s("plate.step"), kind: s("step"), source: s("plate.body") },
            Output { id: s("plate.review_mesh"), kind: s("mesh"), source: s("plate.body") },
        ],
        annotations: vec![],
    }
}

/// Face-split fixture (RFC 0001 section 4 and gate A): the plate with a
/// relief cut into its top face, and two consumers of that face.
///
/// The relief is a box 10 wide (X), `relief.length` long (Y) and 3 deep,
/// centred on the plate. At the initial length of 40 it is a pocket and the
/// top stays one face. Lengthen it past the plate height and it becomes a slot
/// that splits the top in two: the mounting datum, which means exactly one
/// face, must then be reported as ambiguous, while the coating, which means
/// every face descended from the top, keeps resolving.
pub fn relief() -> Document {
    let mut d = plate();
    d.name = s("relief");
    d.parameters.insert(s("relief.width"), driving(10.0, "Relief cut width along X"));
    d.parameters.insert(s("relief.length"), driving(40.0, "Relief cut length along Y"));
    d.parameters.insert(s("relief.depth"), driving(3.0, "Relief cut depth below the top face"));
    d.features.push(Feature {
        id: s("plate.relief"),
        version: 1,
        def: FeatureDef::BoxCut {
            target: all("plate.holes", "body", 1),
            min: [
                expr("-relief.width / 2"),
                expr("-relief.length / 2"),
                expr("plate.thickness - relief.depth"),
            ],
            // The tool overshoots the top so the cut has no coincident faces.
            max: [expr("relief.width / 2"), expr("relief.length / 2"), expr("plate.thickness + 1")],
        },
    });
    d.names.insert(s("plate.body"), all("plate.relief", "body", 1));
    let top = |expect| Reference {
        feature: s("plate.extrude"),
        role: s("end_cap"),
        select: Select::All,
        expect,
    };
    d.annotations = vec![
        Annotation {
            id: s("coating.top"),
            kind: s("coating"),
            face: top(Expect::AtLeast { at_least: 1 }),
        },
        Annotation {
            id: s("mount.datum"),
            kind: s("mounting_datum"),
            face: top(Expect::Exactly(1)),
        },
    ];
    d
}

/// A right triangle whose hypotenuse, from `w1` to `w2`, is centred on the origin.
fn window_sketch() -> Sketch {
    let p = |i: u8| format!("w{i}");
    Sketch {
        points: [
            (s("o"), [0.0, 0.0]),
            (p(0), [-10.0, -8.0]),
            (p(1), [10.0, -8.0]),
            (p(2), [-10.0, 8.0]),
        ]
        .into(),
        constraints: vec![
            Constraint::Fix { p: s("o"), at: [0.0, 0.0] },
            Constraint::Horizontal { a: p(0), b: p(1) },
            Constraint::Vertical { a: p(0), b: p(2) },
            Constraint::DistanceX { a: p(0), b: p(1), value: expr("window.width") },
            Constraint::DistanceY { a: p(0), b: p(2), value: expr("window.height") },
            Constraint::Midpoint { a: p(1), b: p(2), at: s("o") },
        ],
        profiles: [(s("window"), vec![p(0), p(1), p(2)])].into(),
        point_sets: BTreeMap::new(),
        arcs: vec![],
        on: None,
        plane: None,
        offset: None,
    }
}

/// Gate A modelling fixture: the plate with a triangular window cut through
/// it by a sketched profile, and its four outer corners rounded.
///
/// The window is a right triangle `window.width` by `window.height` whose
/// hypotenuse is centred on the plate. Both features need a kernel with a
/// boolean and a blend.
pub fn bracket() -> Document {
    let mut d = plate();
    d.name = s("bracket");
    d.parameters.insert(s("window.width"), driving(20.0, "Window extent along X"));
    d.parameters.insert(s("window.height"), driving(16.0, "Window extent along Y"));
    d.parameters.insert(s("corner.radius"), driving(5.0, "Radius of the four outer corners"));
    d.features.extend([
        Feature { id: s("window.sketch"), version: 1, def: FeatureDef::Sketch(window_sketch()) },
        Feature {
            id: s("window.cut"),
            version: 1,
            def: FeatureDef::Cut {
                target: all("plate.holes", "body", 1),
                profile: all("window.sketch", "window", 1),
                // The tool overshoots both caps so the cut has no coincident faces.
                z_min: expr("-1"),
                z_max: expr("plate.thickness + 1"),
            },
        },
        Feature {
            id: s("plate.fillet"),
            version: 1,
            def: FeatureDef::Fillet {
                target: all("window.cut", "body", 1),
                corners: all("plate.extrude", "corner", 4),
                radius: expr("corner.radius"),
            },
        },
    ]);
    d.names.insert(s("plate.body"), all("plate.fillet", "body", 1));
    d.annotations = vec![
        Annotation {
            id: s("blend.finish"),
            kind: s("surface_finish"),
            face: Reference {
                feature: s("plate.fillet"),
                role: s("fillet"),
                select: Select::All,
                expect: Expect::AtLeast { at_least: 4 },
            },
        },
        Annotation {
            id: s("window.datum"),
            kind: s("datum"),
            // Edge 1 of the window profile, from w1 to w2, is its hypotenuse.
            face: Reference {
                feature: s("window.cut"),
                role: s("wall"),
                select: Select::Index(1),
                expect: Expect::Exactly(1),
            },
        },
    ];
    d
}

/// The link's outline: a stadium with an arc on each end.
fn link_sketch() -> Sketch {
    let p = |n: &str| s(n);
    let points: BTreeMap<String, [f64; 2]> = [
        ("o", [0.0, 0.0]),
        ("a", [-30.0, -10.0]),
        ("b", [30.0, -10.0]),
        ("c", [30.0, 10.0]),
        ("d", [-30.0, 10.0]),
        ("e", [30.0, 0.0]),
        ("f", [-30.0, 0.0]),
    ]
    .into_iter()
    .map(|(n, at)| (s(n), at))
    .collect();
    Sketch {
        points,
        constraints: vec![
            Constraint::Fix { p: p("o"), at: [0.0, 0.0] },
            Constraint::Horizontal { a: p("a"), b: p("b") },
            Constraint::Horizontal { a: p("d"), b: p("c") },
            Constraint::Vertical { a: p("a"), b: p("d") },
            Constraint::Vertical { a: p("b"), b: p("c") },
            Constraint::DistanceX { a: p("a"), b: p("b"), value: expr("link.length") },
            Constraint::DistanceY { a: p("a"), b: p("d"), value: expr("link.width") },
            Constraint::Midpoint { a: p("a"), b: p("c"), at: p("o") },
            // Each arc's centre is the middle of the end it rounds, which
            // makes it a semicircle that meets both straight edges tangentially.
            Constraint::Midpoint { a: p("b"), b: p("c"), at: p("e") },
            Constraint::Midpoint { a: p("a"), b: p("d"), at: p("f") },
        ],
        profiles: [(s("outline"), vec![p("a"), p("b"), p("c"), p("d")])].into(),
        point_sets: [(s("eyes"), vec![p("e"), p("f")])].into(),
        arcs: vec![
            SketchArc { from: p("b"), to: p("c"), center: p("e"), clockwise: false },
            SketchArc { from: p("d"), to: p("a"), center: p("f"), clockwise: false },
        ],
        on: None,
        plane: None,
        offset: None,
    }
}

/// A link: a stadium-shaped plate with a hole at the centre of each rounded
/// end. Its outline has two straight edges and two semicircular arcs, so it
/// exercises arcs in a profile and the constraints that place them.
pub fn link() -> Document {
    let mut d = Document::empty("link", "mm");
    d.parameters = [
        (s("link.length"), driving(60.0, "Distance between the centres of the two ends")),
        (s("link.width"), driving(20.0, "Width of the link, and diameter of its ends")),
        (s("link.thickness"), driving(5.0, "Thickness along Z")),
        (s("eye.diameter"), driving(8.0, "Diameter of the hole in each end")),
    ]
    .into();
    d.features = vec![
        Feature { id: s("link.sketch"), version: 1, def: FeatureDef::Sketch(link_sketch()) },
        Feature {
            id: s("link.extrude"),
            version: 1,
            def: FeatureDef::Extrude {
                profile: all("link.sketch", "outline", 1),
                depth: expr("link.thickness"),
            },
        },
        Feature {
            id: s("link.eyes"),
            version: 1,
            def: FeatureDef::HolePattern {
                target: all("link.extrude", "body", 1),
                centers: all("link.sketch", "eyes", 2),
                diameter: expr("eye.diameter"),
                depth: None,
            },
        },
    ];
    d.names = [
        (s("link.body"), all("link.eyes", "body", 1)),
        (s("link.outline"), all("link.sketch", "outline", 1)),
    ]
    .into();
    d.outputs = vec![Output { id: s("link.step"), kind: s("step"), source: s("link.body") }];
    d
}

pub const NAMES: &[&str] = &["plate", "relief", "bracket", "link"];

pub fn by_name(name: &str) -> Option<Document> {
    match name {
        "plate" => Some(plate()),
        "relief" => Some(relief()),
        "bracket" => Some(bracket()),
        "link" => Some(link()),
        _ => None,
    }
}
