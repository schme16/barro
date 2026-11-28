//! Tests that draw, on whatever card there is: a real one on a developer's machine, Mesa's software Vulkan
//! (lavapipe) on GitHub (see `.github/workflows/test.yml`). They are slow next to the others and a busy card
//! makes them flaky, so they all take `GPU`'s lock (one at a time inside this program), and CI runs them
//! alone with `--test-threads=1`: `cargo test --release gpu_ -- --test-threads=1`.
//!
//! With no card at all they say so and pass, so `cargo test` still works on a machine without one; set
//! `BARRO_GPU_TESTS=required` (CI does) and a missing card fails them instead.

use crate::brush::{Before, Dab, Dirty, Stroke, Tool};
use crate::camera::OrbitCamera;
use crate::mesh::SculptMesh;
use crate::renderer::{Globals, Renderer};
use crate::view::View;
use eframe::egui_wgpu::{RenderState, RendererOptions, WgpuConfiguration};
use std::sync::Mutex;

/// Held for the length of a test: two draws at once on a busy card fail in dozens.
static GPU: Mutex<()> = Mutex::new(());

const SIZE: [u32; 2] = [256, 256];
/// The colour the view is cleared to, as the 0 to 1 numbers the pass takes; it reads back as the same sRGB bytes below.
const GROUND: [f64; 3] = [0.1, 0.2, 0.3];

/// A card to draw on, or None (and a note why) when there isn't one and that is allowed.
fn card() -> Option<RenderState> {
    let instance = eframe::wgpu::Instance::new(eframe::wgpu::InstanceDescriptor::new_without_display_handle_from_env());
    match pollster::block_on(RenderState::create(&WgpuConfiguration::default(), &instance, None, RendererOptions::default())) {
        Ok(rs) => {
            eprintln!("GPU test card: {:?}", rs.adapter.get_info());
            Some(rs)
        }
        Err(e) if std::env::var("BARRO_GPU_TESTS").is_ok_and(|v| v == "required") => panic!("no card to draw on, and BARRO_GPU_TESTS=required: {e:?}"),
        Err(e) => {
            eprintln!("no card to draw on, skipping: {e}");
            None
        }
    }
}

/// The default camera, framed on the mesh as it is now (taken once, so a dab's bulge doesn't move the camera).
fn framed(mesh: &SculptMesh) -> OrbitCamera {
    let mut cam = OrbitCamera::default();
    let b = mesh.bounds();
    cam.frame(b.centre(), mesh.fit_radius(b.centre()));
    cam
}

/// The mesh seen through `cam`, read back as RGBA bytes.
fn draw_sphere(rs: &RenderState, cam: &OrbitCamera, r: &mut Renderer) -> Vec<u8> {
    let view = cam.view();
    let globals = Globals::new(cam.projection(SIZE[0] as f32 / SIZE[1] as f32) * view, view, [0.50, 0.40, 0.33], 0.8, &View::default());
    r.render(rs, SIZE, &globals, GROUND, false);
    r.read_view(rs)
}

fn pixel(img: &[u8], x: u32, y: u32) -> [u8; 4] {
    let i = ((y * SIZE[0] + x) * 4) as usize;
    [img[i], img[i + 1], img[i + 2], img[i + 3]]
}

/// How many pixels of the picture differ from the ground.
fn not_ground(img: &[u8]) -> usize {
    let ground = pixel(img, 0, 0);
    img.chunks_exact(4).filter(|p| **p != ground).count()
}

#[test]
fn gpu_a_level_5_sphere_draws_something_and_leaves_the_ground_alone() {
    let _one_at_a_time = GPU.lock().unwrap_or_else(|e| e.into_inner());
    let Some(rs) = card() else { return };
    let mesh = SculptMesh::icosphere(5, 1.0);
    let mut r = Renderer::new(&rs.device, &rs.queue);
    r.set_mesh(&rs.device, &rs.queue, &mesh);
    let cam = framed(&mesh);
    let img = draw_sphere(&rs, &cam, &mut r);
    assert_eq!(img.len(), (SIZE[0] * SIZE[1] * 4) as usize);
    // The corner is ground (the clear colour in sRGB bytes: about 89, 124, 149 for 0.1, 0.2, 0.3 as linear numbers).
    let ground = pixel(&img, 0, 0);
    assert_eq!(ground[3], 255);
    assert!(ground[0] > 0 && ground[2] > ground[0], "the ground isn't the clear colour: {ground:?}");
    assert_eq!(pixel(&img, SIZE[0] - 1, SIZE[1] - 1), ground, "the far corner is ground too");
    // A sphere framed to fill most of the view covers about a third of it at least.
    let covered = not_ground(&img);
    assert!(covered > (SIZE[0] * SIZE[1]) as usize / 4, "the sphere covers {covered} of {} pixels", SIZE[0] * SIZE[1]);
    assert!(covered < (SIZE[0] * SIZE[1]) as usize * 9 / 10, "the sphere covers all of the view: {covered}");
    // Shaded, not flat: the middle and the rim differ.
    assert_ne!(pixel(&img, SIZE[0] / 2, SIZE[1] / 2), pixel(&img, SIZE[0] / 2, SIZE[1] / 2 - SIZE[1] * 3 / 8), "the sphere is one flat colour");
}

#[test]
fn gpu_a_dab_changes_the_pixels_it_touched_and_only_those() {
    let _one_at_a_time = GPU.lock().unwrap_or_else(|e| e.into_inner());
    let Some(rs) = card() else { return };
    let mut mesh = SculptMesh::icosphere(5, 1.0);
    let mut r = Renderer::new(&rs.device, &rs.queue);
    r.set_mesh(&rs.device, &rs.queue, &mesh);
    let cam = framed(&mesh);
    let before = draw_sphere(&rs, &cam, &mut r);

    // A Draw dab on the side facing the camera, so it lands in the middle of the picture.
    let mut stroke = Stroke::begin(Tool::Draw, &mesh, Before::default());
    let mut dirty = Dirty::default();
    dirty.begin(mesh.pos.len());
    stroke.dab(&mut mesh, Dab { centre: (cam.eye() - cam.target).normalize(), radius: 0.3, strength: 1.0, invert: false }, &mut dirty);
    dirty.finish(&mut mesh);
    assert!(!dirty.pages.is_empty());
    r.upload_pages(&rs.queue, &mesh, &dirty.pages);
    let after = draw_sphere(&rs, &cam, &mut r);

    let (mut near, mut far) = (0, 0);
    for y in 0..SIZE[1] {
        for x in 0..SIZE[0] {
            if pixel(&before, x, y) != pixel(&after, x, y) {
                // Within a quarter of the picture's width of the middle, or further out.
                if x.abs_diff(SIZE[0] / 2) < SIZE[0] / 4 && y.abs_diff(SIZE[1] / 2) < SIZE[1] / 4 {
                    near += 1;
                } else {
                    far += 1;
                }
            }
        }
    }
    assert!(near > 100, "the dab changed only {near} pixels where it landed");
    assert_eq!(far, 0, "the dab changed {far} pixels far from where it landed");
}

#[test]
fn gpu_the_picture_is_the_same_drawn_twice() {
    let _one_at_a_time = GPU.lock().unwrap_or_else(|e| e.into_inner());
    let Some(rs) = card() else { return };
    let mesh = SculptMesh::icosphere(5, 1.0);
    let mut r = Renderer::new(&rs.device, &rs.queue);
    r.set_mesh(&rs.device, &rs.queue, &mesh);
    let cam = framed(&mesh);
    let a = draw_sphere(&rs, &cam, &mut r);
    let b = draw_sphere(&rs, &cam, &mut r);
    assert!(not_ground(&a) > 0 && a == b, "two draws of the same model differ");
}
