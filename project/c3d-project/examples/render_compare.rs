//! Measures the studio renderer for `tools/render-compare/compare.py`.
//!
//! Writes raw little-endian floats: the light of the room as a panorama, a reference
//! picture, and pictures with fewer samples, together with the time each took.

use std::f32::consts::PI;
use std::path::Path;
use std::time::Instant;

use c3d_core::math::Vec3;
use c3d_project::{Project, Stage, View, Viewer};

const PANORAMA: usize = 1024;

fn save(path: &Path, values: impl IntoIterator<Item = f32>) -> std::io::Result<()> {
    let bytes: Vec<u8> = values.into_iter().flat_map(f32::to_le_bytes).collect();
    std::fs::write(path, bytes)
}

fn panorama(stage: &Stage) -> Vec<f32> {
    let height = PANORAMA / 2;
    (0..height * PANORAMA)
        .flat_map(|i| {
            // Rows from below to above; the middle looks along -Z.
            let up = ((i / PANORAMA) as f32 + 0.5) / height as f32 * PI - PI / 2.0;
            let around = ((i % PANORAMA) as f32 + 0.5) / PANORAMA as f32 * 2.0 * PI - PI;
            let direction = Vec3::new(up.cos() * around.sin(), up.sin(), -up.cos() * around.cos());
            let light = stage.room_light(direction);
            [light.x, light.y, light.z, 1.0]
        })
        .collect()
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [project, view, size, reference, samples, output] = args.as_slice() else {
        return Err("usage: PROJECT VIEW SIZE REFERENCE_SAMPLES N,N,... OUTPUT_DIR".into());
    };
    let view = View::parse(view).ok_or("unknown view")?;
    let size: u32 = size.parse()?;
    let output = Path::new(output);
    let viewer = Viewer::new(Project::open(project)?, None)?;

    let start = Instant::now();
    let stage = viewer.stage(view, 0.0, size, false)?;
    let setup = start.elapsed().as_secs_f64();
    save(&output.join("room.bin"), panorama(&stage))?;
    let mut runs = Vec::new();
    for samples in samples.split(',') {
        let samples: u32 = samples.parse()?;
        let start = Instant::now();
        let film = stage.expose(0..samples);
        let traced = start.elapsed().as_secs_f64();
        let start = Instant::now();
        let denoised = stage.light(&film, true);
        let cleaned = start.elapsed().as_secs_f64();
        let raw = stage.light(&film, false);
        save(&output.join(format!("ours-{samples}.bin")), raw.concat())?;
        save(
            &output.join(format!("ours-{samples}-denoised.bin")),
            denoised.concat(),
        )?;
        runs.push(format!(
            "{{\"samples\":{samples},\"seconds\":{:.4},\"denoise\":{cleaned:.4}}}",
            setup + traced
        ));
    }
    // Other samples than any of the runs above.
    let reference: u32 = reference.parse()?;
    if reference > 0 {
        let film = stage.expose(1 << 20..(1 << 20) + reference);
        save(
            &output.join("ours-reference.bin"),
            stage.light(&film, false).concat(),
        )?;
    }
    let camera = stage.camera_axes().map(|v| v.to_array());
    println!(
        "{{\"camera\":{camera:?},\"half\":{},\"runs\":[{}]}}",
        stage.camera_half_width(),
        runs.join(",")
    );
    Ok(())
}
