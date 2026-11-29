//! `ringwright-view`: shows one body. It opens a scene file written by
//! `ringwright view`, or a Wavefront OBJ mesh, and redraws when the file
//! changes.

mod camera;
mod edit;
mod gpu;
mod model;
mod ui;
mod window;

use camera::{Camera, Look};
use std::path::{Path, PathBuf};
use std::time::Instant;

const USAGE: &str = "\
ringwright-view <file> [--look iso|front|top|right] [--no-edges] [--parallel]
                       [--image OUT.png [--size WxH]]

ringwright-view --edit CLI STORE DOCUMENT BASE BACKEND PARAMETER CHECKS.json
                 preview and apply one named dimension in a local document

  <file>          a scene written by `ringwright view`, or a Wavefront OBJ mesh
  --image OUT     draw one picture to a PNG file and exit; no window is opened
  --size WxH      size of that picture in pixels, default 1280x960

The window shows four views, lettered A to D. In a view: drag to turn (or to
slide, in a view from straight on), right-drag to slide, scroll to zoom. Click
a face to pick it: its name is shown, `c` copies it, and `ringwright picked`
reports it. Click a view's letter to show it alone, and the rest of its strip to step through
shaded, hidden line and wireframe. Keys act on the view under the pointer:
  f frame    a frame all    space one view    0 user  1 front  2 top  3 right
  e edges    g grid    p parallel    q quit
The window follows the file: when it is rewritten, the new body is shown.";

struct Options {
    file: PathBuf,
    look: Look,
    edges: bool,
    parallel: bool,
    image: Option<PathBuf>,
    size: (u32, u32),
}

fn size_of_picture(text: &str) -> Result<(u32, u32), String> {
    let parsed = text.split_once('x').and_then(|(w, h)| Some((w.parse().ok()?, h.parse().ok()?)));
    parsed.ok_or_else(|| format!("--size {text:?} is not WIDTHxHEIGHT"))
}

fn options(argv: &[String]) -> Result<Options, String> {
    let mut o = Options {
        file: PathBuf::new(),
        look: Look::Iso,
        edges: true,
        parallel: false,
        image: None,
        size: (1280, 960),
    };
    let mut file = None;
    let mut rest = argv.iter();
    while let Some(arg) = rest.next() {
        let mut value = || rest.next().ok_or_else(|| format!("{arg} needs a value"));
        match arg.as_str() {
            "--look" => {
                let name = value()?;
                o.look = Look::by_name(name).ok_or_else(|| format!("unknown view {name:?}"))?;
            }
            "--image" => o.image = Some(PathBuf::from(value()?)),
            "--size" => o.size = size_of_picture(value()?)?,
            "--no-edges" => o.edges = false,
            "--parallel" => o.parallel = true,
            flag if flag.starts_with("--") => return Err(format!("unknown option {flag}")),
            path if file.is_none() => file = Some(PathBuf::from(path)),
            extra => return Err(format!("unexpected argument {extra:?}")),
        }
    }
    o.file = file.ok_or_else(|| "which file?".to_string())?;
    Ok(o)
}

/// Draws one picture of the model and writes it as a PNG file.
fn write_image(model: &model::Model, o: &Options, to: &Path) -> Result<(), String> {
    let mut camera = Camera::new();
    camera.look(o.look);
    camera.parallel = o.parallel;
    camera.fit(model.center, model.radius, o.size.0 as f32 / o.size.1.max(1) as f32);
    let pane = gpu::Pane {
        camera: &camera,
        rect: [0, 0, o.size.0, o.size.1],
        shade: gpu::Shade::Shaded,
        edges: o.edges,
        grid: Some(o.look.plane()),
        picked: None,
    };
    let shot = gpu::Shot { size: o.size, scale: 1.0, panes: &[pane] };
    let pixels = gpu::picture(model, &shot)?;
    let fault = |e: &dyn std::fmt::Display| format!("cannot write {}: {e}", to.display());
    let file = std::fs::File::create(to).map_err(|e| fault(&e))?;
    let mut encoder = png::Encoder::new(std::io::BufWriter::new(file), o.size.0, o.size.1);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    encoder.set_source_srgb(png::SrgbRenderingIntent::Perceptual);
    let mut writer = encoder.write_header().map_err(|e| fault(&e))?;
    writer.write_image_data(&pixels).map_err(|e| fault(&e))?;
    writer.finish().map_err(|e| fault(&e))
}

fn run(argv: &[String]) -> Result<(), String> {
    if let [flag, args @ ..] = argv {
        if flag == "--edit" {
            let session = edit::Session::open(args)?;
            let editor = ui::Editor::new(
                model::Model { radius: 1.0, ..model::Model::default() },
                "Pinned preview".into(),
                Look::Iso,
                true,
                false,
            );
            return window::run(window::App::editing(editor, session));
        }
    }
    let o = options(argv)?;
    let started = Instant::now();
    let model = model::load(&o.file)?;
    let ms = started.elapsed().as_secs_f64() * 1e3;
    eprintln!("ringwright-view: {} triangles ready in {ms:.1} ms", model.triangles);
    match &o.image {
        Some(to) => write_image(&model, &o, to),
        None => {
            // The last few parts of the path say which document this is.
            let parts: Vec<_> = o.file.iter().map(|p| p.to_string_lossy()).collect();
            let file = parts[parts.len().saturating_sub(3)..].join("/");
            let editor = ui::Editor::new(model, file, o.look, o.edges, o.parallel);
            let app = window::App::new(o.file.clone(), editor);
            window::run(app)
        }
    }
}

fn main() {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    if argv.is_empty() || argv.iter().any(|a| a == "--help" || a == "-h") {
        println!("{USAGE}");
        return;
    }
    if let Err(e) = run(&argv) {
        eprintln!("ringwright-view: {e}");
        std::process::exit(1);
    }
}
