//! The viewer, run the way `ringwright view --image` runs it: a scene file
//! in, a PNG file out, no window.
// Test code: a failed unwrap is a failed test.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use ringwright_core::view::{encode, Scene};
use std::path::{Path, PathBuf};
use std::process::Command;

const BIN: &str = env!("CARGO_BIN_EXE_ringwright-view");

/// A box from the origin to (4, 2, 1), with its twelve edges.
fn block() -> Scene {
    let corner = |i: u32| {
        let side = |bit: u32, size: f32| if i & bit == 0 { 0.0 } else { size };
        [side(1, 4.0), side(2, 2.0), side(4, 1.0)]
    };
    let faces: [[u32; 4]; 6] =
        [[0, 2, 3, 1], [4, 5, 7, 6], [0, 1, 5, 4], [2, 6, 7, 3], [0, 4, 6, 2], [1, 3, 7, 5]];
    let mut scene = Scene { title: "block".into(), ..Scene::default() };
    scene.positions = (0..8).map(corner).collect();
    for f in faces {
        scene.triangles.extend([[f[0], f[1], f[2]], [f[0], f[2], f[3]]]);
        for k in 0..4 {
            scene.edges.push(vec![corner(f[k]), corner(f[(k + 1) % 4])]);
        }
    }
    scene
}

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("ringwright-view-{}-{name}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// Runs the viewer. `None` when this machine has nothing to draw with.
fn draw(scene: &Path, image: &Path, extra: &[&str]) -> Option<Vec<[u8; 4]>> {
    let out = Command::new(BIN)
        .arg(scene)
        .args(["--image", image.to_str().unwrap(), "--size", "320x240"])
        .args(extra)
        .output()
        .unwrap();
    let said = String::from_utf8_lossy(&out.stderr);
    if said.contains("no graphics adapter") {
        eprintln!("skipped: no graphics adapter on this machine");
        return None;
    }
    assert!(out.status.success(), "viewer failed: {said}");
    let decoder = png::Decoder::new(std::fs::File::open(image).unwrap());
    let mut reader = decoder.read_info().unwrap();
    let mut pixels = vec![0; reader.output_buffer_size()];
    let info = reader.next_frame(&mut pixels).unwrap();
    assert_eq!((info.width, info.height, info.color_type), (320, 240, png::ColorType::Rgba));
    Some(pixels.as_chunks::<4>().0.to_vec())
}

/// Brighter than this is a lit face; the dark ground and its grid are not.
const LIT: u32 = 450;

fn brightness(p: [u8; 4]) -> u32 {
    u32::from(p[0]) + u32::from(p[1]) + u32::from(p[2])
}

#[test]
fn a_block_is_drawn_lit_on_a_grey_ground_with_edges_along_its_outline() {
    let dir = scratch("block");
    let scene = dir.join("block.rwv");
    std::fs::write(&scene, encode(&block()).unwrap()).unwrap();
    let Some(with_edges) = draw(&scene, &dir.join("edges.png"), &["--look", "top"]) else {
        return;
    };
    let at = |pixels: &[[u8; 4]], x: usize, y: usize| pixels[y * 320 + x];
    let ground = at(&with_edges, 4, 4);
    let middle = at(&with_edges, 160, 120);
    assert!((150..300).contains(&brightness(ground)), "the ground is dark grey: {ground:?}");
    assert!(brightness(middle) > LIT, "the top face is lit: {middle:?}");
    // Seen from above the box is twice as wide as tall, centred, and its
    // outline is drawn darker than its face.
    let lit: Vec<usize> = (0..320).filter(|x| brightness(at(&with_edges, *x, 120)) > LIT).collect();
    let (left, right) = (*lit.first().unwrap(), *lit.last().unwrap());
    assert!((left + right).abs_diff(320) <= 2, "centred: {left}..{right}");
    let tall = (0..240).filter(|y| brightness(at(&with_edges, 160, *y)) > LIT).count();
    let wide = right - left + 1;
    assert!(wide.abs_diff(2 * tall) <= 6, "{wide} wide, {tall} tall");
    // Edges change the picture only along the outline, in a thin line.
    let without = draw(&scene, &dir.join("plain.png"), &["--look", "top", "--no-edges"]).unwrap();
    let lit_rows: Vec<usize> =
        (0..240).filter(|y| brightness(at(&without, 160, *y)) > LIT).collect();
    let (top, bottom) = (*lit_rows.first().unwrap(), *lit_rows.last().unwrap());
    let near = |v: usize, line: usize| v.abs_diff(line) <= 3;
    let mut changed = 0;
    for y in 0..240 {
        for x in 0..320 {
            if at(&with_edges, x, y) == at(&without, x, y) {
                continue;
            }
            changed += 1;
            let on_outline = near(x, left) || near(x, right) || near(y, top) || near(y, bottom);
            assert!(on_outline, "edges changed ({x}, {y}), away from the outline");
        }
    }
    let around = 2 * (wide + tall);
    assert!(changed > around && changed < 5 * around, "{changed} pixels changed, {around} around");
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_file_that_is_not_a_scene_is_refused_with_a_reason() {
    let dir = scratch("bad");
    let file = dir.join("bad.rwv");
    std::fs::write(&file, b"not a scene").unwrap();
    let out = Command::new(BIN).arg(&file).args(["--image", "unused.png"]).output().unwrap();
    assert_eq!(out.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&out.stderr).contains("not a Ringwright scene file"));
    let out = Command::new(BIN).arg(dir.join("missing.rwv")).output().unwrap();
    assert_eq!(out.status.code(), Some(1));
    std::fs::remove_dir_all(dir).unwrap();
}
