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
use crate::renderer::{Draw, Globals, Renderer};
use crate::view::View;
use eframe::egui_wgpu::{RenderState, RendererOptions, WgpuConfiguration};
use std::sync::Mutex;

/// Held for the length of a test: two draws at once on a busy card fail in dozens.
pub(crate) static GPU: Mutex<()> = Mutex::new(());

const SIZE: [u32; 2] = [256, 256];
/// The colour the view is cleared to, as the 0 to 1 numbers the pass takes; it reads back as the same sRGB bytes below.
const GROUND: [f64; 3] = [0.1, 0.2, 0.3];

/// A card to draw on, or None (and a note why) when there isn't one and that is allowed.
pub(crate) fn card() -> Option<RenderState> {
    let instance = eframe::wgpu::Instance::new(eframe::wgpu::InstanceDescriptor::new_without_display_handle_from_env());
    let mut config = WgpuConfiguration::default();
    // The brushes on the card bind more buffers to a pass than a device gives by default (`gpubrush.rs`).
    if let eframe::egui_wgpu::WgpuSetup::CreateNew(setup) = &mut config.wgpu_setup {
        let base = setup.device_descriptor.clone();
        setup.device_descriptor = std::sync::Arc::new(move |adapter| {
            let mut desc = base(adapter);
            crate::gpubrush::want_limits(&adapter.limits(), &mut desc.required_limits);
            // As the window asks, so a test can hold a dense model (21 million triangles is past the 256 MB default).
            desc.required_limits.max_buffer_size = adapter.limits().max_buffer_size;
            desc.required_limits.max_storage_buffer_binding_size = adapter.limits().max_storage_buffer_binding_size;
            desc
        });
    }
    match pollster::block_on(RenderState::create(&config, &instance, None, RendererOptions::default())) {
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
    draw_objects(rs, cam, r, &[Draw { id: None, ghost: false, model: glam::Mat4::IDENTITY }])
}

/// The same for these objects (the active one is `id: None`).
fn draw_objects(rs: &RenderState, cam: &OrbitCamera, r: &mut Renderer, draws: &[Draw]) -> Vec<u8> {
    let view = cam.view();
    let globals = Globals::new(cam.projection(SIZE[0] as f32 / SIZE[1] as f32) * view, view, [0.50, 0.40, 0.33], 0.8, &View::default());
    r.render(rs, SIZE, &globals, GROUND, false, draws);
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

/// A painted model draws in its colour, the paint dabbed on later shows where it went, and taking the paint away gives the clay back.
#[test]
fn gpu_painted_colour_shows_in_its_colour_and_goes_with_it() {
    let _one_at_a_time = GPU.lock().unwrap_or_else(|e| e.into_inner());
    let Some(rs) = card() else { return };
    let mut mesh = SculptMesh::icosphere(5, 1.0);
    let mut r = Renderer::new(&rs.device, &rs.queue);
    r.set_mesh(&rs.device, &rs.queue, &mesh);
    let cam = framed(&mesh);
    let mid = (SIZE[0] / 2, SIZE[1] / 2);
    let clay = draw_sphere(&rs, &cam, &mut r);
    // All of it blue: drawn blue, where the clay was warm.
    mesh.colour.install(vec![crate::colour::pack([20, 60, 230, 255]); mesh.pos.len()]);
    r.sync_colour(&rs.device, &rs.queue, &mesh, &[]);
    let blue = draw_sphere(&rs, &cam, &mut r);
    let (c, b) = (pixel(&clay, mid.0, mid.1), pixel(&blue, mid.0, mid.1));
    assert!(c[0] > c[2], "the clay is warm: {c:?}");
    assert!(b[2] > b[0] + 40, "painted blue: {b:?}");
    assert_eq!(not_ground(&clay), not_ground(&blue), "paint changes the colour, not the outline");
    // A red dab in the middle, sent as its pages, shows red there and leaves the rim blue.
    let mut stroke = Stroke::begin(Tool::Paint, &mesh, Before::default());
    stroke.paint = [230, 20, 20];
    let mut dirty = Dirty::default();
    dirty.begin(mesh.pos.len());
    for _ in 0..8 {
        stroke.dab(&mut mesh, Dab { centre: (cam.eye() - cam.target).normalize(), radius: 0.3, strength: 1.0, invert: false }, &mut dirty);
    }
    dirty.finish(&mut mesh);
    r.sync_colour(&rs.device, &rs.queue, &mesh, &dirty.pages);
    let dabbed = draw_sphere(&rs, &cam, &mut r);
    let (d, rim) = (pixel(&dabbed, mid.0, mid.1), pixel(&dabbed, mid.0, mid.1 - SIZE[1] * 3 / 8));
    assert!(d[0] > d[2] + 40, "red under the dab: {d:?}");
    assert!(rim[2] > rim[0], "still blue at the rim: {rim:?}");
    // Paint taken away: the clay's own colour again.
    mesh.colour.clear();
    r.sync_colour(&rs.device, &rs.queue, &mesh, &[]);
    assert_eq!(draw_sphere(&rs, &cam, &mut r), clay);
}

/// A painted model that replaces the one on screen comes over a slice a frame (a project opened, a level stepped to, a remesh undone), and
/// draws in its colour once it is whole: the stream once swapped the new buffers in and left the colour behind, so an opened project showed no paint.
#[test]
fn gpu_a_streamed_painted_model_draws_in_its_colour() {
    let _one_at_a_time = GPU.lock().unwrap_or_else(|e| e.into_inner());
    let Some(rs) = card() else { return };
    let plain = SculptMesh::icosphere(5, 1.0);
    let mut r = Renderer::new(&rs.device, &rs.queue);
    r.set_mesh(&rs.device, &rs.queue, &plain);
    let cam = framed(&plain);
    let mid = (SIZE[0] / 2, SIZE[1] / 2);
    let mut painted = SculptMesh::icosphere(5, 1.0);
    painted.colour.install(vec![crate::colour::pack([20, 60, 230, 255]); painted.pos.len()]);
    r.begin_stream(&rs.device, &painted);
    let mut slices = 0;
    while !r.pump_stream(&rs.device, &rs.queue, &painted, 64 * 1024) {
        slices += 1;
        assert!(slices < 10_000, "the stream never finished");
    }
    let b = pixel(&draw_sphere(&rs, &cam, &mut r), mid.0, mid.1);
    assert!(b[2] > b[0] + 40, "streamed in, drawn blue: {b:?}");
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

/// A ball and a second one beside it, as two objects on the card: the first the active one, the second parked.
fn two_balls(rs: &RenderState) -> (Renderer, OrbitCamera, SculptMesh, SculptMesh) {
    let a = SculptMesh::icosphere(4, 1.0);
    let mut b = SculptMesh::icosphere(4, 1.0);
    let moved = b.pos.iter().map(|p| *p + glam::Vec3::new(2.6, 0.0, 0.0)).collect();
    b.set_positions(moved);
    let mut r = Renderer::new(&rs.device, &rs.queue);
    r.set_mesh(&rs.device, &rs.queue, &a);
    r.park_mesh(&rs.device, &rs.queue, 7, &b);
    // Framed on both, so both are in the picture.
    let mut cam = OrbitCamera::default();
    cam.frame(glam::Vec3::new(1.3, 0.0, 0.0), 2.6);
    (r, cam, a, b)
}

#[test]
fn gpu_a_parked_object_is_drawn_beside_the_active_one() {
    let _one_at_a_time = GPU.lock().unwrap_or_else(|e| e.into_inner());
    let Some(rs) = card() else { return };
    let (mut r, cam, _a, _b) = two_balls(&rs);
    let alone = not_ground(&draw_objects(&rs, &cam, &mut r, &[Draw { id: None, ghost: false, model: glam::Mat4::IDENTITY }]));
    let both = not_ground(&draw_objects(&rs, &cam, &mut r, &[Draw { id: None, ghost: false, model: glam::Mat4::IDENTITY }, Draw { id: Some(7), ghost: false, model: glam::Mat4::IDENTITY }]));
    let only_parked = not_ground(&draw_objects(&rs, &cam, &mut r, &[Draw { id: Some(7), ghost: false, model: glam::Mat4::IDENTITY }]));
    assert!(alone > 500 && only_parked > 500, "each ball is on its own: {alone}, {only_parked}");
    assert!(both > alone + only_parked * 9 / 10, "both together cover about the two of them: {both} against {alone} and {only_parked}");
    // Nothing to draw is the ground alone.
    assert_eq!(not_ground(&draw_objects(&rs, &cam, &mut r, &[])), 0);
}

#[test]
fn gpu_switching_the_active_object_keeps_every_object_on_the_card() {
    let _one_at_a_time = GPU.lock().unwrap_or_else(|e| e.into_inner());
    let Some(rs) = card() else { return };
    let (mut r, cam, _a, _b) = two_balls(&rs);
    let before = draw_objects(&rs, &cam, &mut r, &[Draw { id: None, ghost: false, model: glam::Mat4::IDENTITY }, Draw { id: Some(7), ghost: false, model: glam::Mat4::IDENTITY }]);
    // Object 7 becomes the active one and the first (which was the active one, call it 3) is parked: the same picture, drawn the other way round.
    r.switch(3, 7);
    let after = draw_objects(&rs, &cam, &mut r, &[Draw { id: Some(3), ghost: false, model: glam::Mat4::IDENTITY }, Draw { id: None, ghost: false, model: glam::Mat4::IDENTITY }]);
    assert_eq!(before, after, "the same two balls, with no upload between");
    // An object the card has never heard of leaves the active slot empty, for the window to fill.
    r.switch(7, 99);
    assert!(!r.has_mesh());
}

#[test]
fn gpu_a_ghost_covers_the_same_pixels_but_shows_less_of_itself() {
    let _one_at_a_time = GPU.lock().unwrap_or_else(|e| e.into_inner());
    let Some(rs) = card() else { return };
    let (mut r, cam, _a, _b) = two_balls(&rs);
    let solid = draw_objects(&rs, &cam, &mut r, &[Draw { id: Some(7), ghost: false, model: glam::Mat4::IDENTITY }]);
    let ghost = draw_objects(&rs, &cam, &mut r, &[Draw { id: Some(7), ghost: true, model: glam::Mat4::IDENTITY }]);
    let ground = pixel(&solid, 0, 0);
    // The middle of the parked ball, which sits at the right of the picture.
    let (x, y) = (SIZE[0] * 3 / 4, SIZE[1] / 2);
    let (s, g) = (pixel(&solid, x, y), pixel(&ghost, x, y));
    assert_ne!(s, ground, "the solid ball is at that pixel");
    assert_ne!(g, ground, "and so is the ghost");
    let away = |p: [u8; 4]| (0..3).map(|i| (p[i] as i32 - ground[i] as i32).abs()).sum::<i32>();
    assert!(away(g) < away(s), "the ghost is nearer the ground than the solid ball: {g:?}, {s:?}, ground {ground:?}");
    assert!(away(g) > 0);
}

#[test]
fn gpu_the_extract_preview_is_drawn_over_what_covers_it_and_goes_when_unset() {
    let _one_at_a_time = GPU.lock().unwrap_or_else(|e| e.into_inner());
    let Some(rs) = card() else { return };
    let (mut r, cam, _a, _b) = two_balls(&rs);
    let solid = [Draw { id: Some(7), ghost: false, model: glam::Mat4::IDENTITY }];
    let plain = draw_objects(&rs, &cam, &mut r, &solid);
    // The preview is the parked ball again, so it lies exactly on the solid one; a test against depth would hide it, and it shows tinted.
    r.preview = Some((7, glam::Mat4::IDENTITY));
    let over = draw_objects(&rs, &cam, &mut r, &solid);
    let (x, y) = (SIZE[0] * 3 / 4, SIZE[1] / 2);
    assert_ne!(pixel(&plain, x, y), pixel(&over, x, y), "the preview shows over the ball it lies on");
    // On its own it covers the same pixels the solid ball does.
    let alone = draw_objects(&rs, &cam, &mut r, &[]);
    assert!(not_ground(&alone) > 500, "{}", not_ground(&alone));
    // An id the card hasn't got draws nothing, and unset it's the plain picture again.
    r.preview = Some((12345, glam::Mat4::IDENTITY));
    assert_eq!(not_ground(&draw_objects(&rs, &cam, &mut r, &[])), 0);
    r.preview = None;
    assert_eq!(draw_objects(&rs, &cam, &mut r, &solid), plain);
}

#[test]
fn gpu_a_thumbnail_is_drawn_apart_from_the_view_and_comes_back_without_anyone_waiting() {
    let _one_at_a_time = GPU.lock().unwrap_or_else(|e| e.into_inner());
    let Some(rs) = card() else { return };
    let mesh = SculptMesh::icosphere(5, 1.0);
    let mut r = Renderer::new(&rs.device, &rs.queue);
    r.set_mesh(&rs.device, &rs.queue, &mesh);
    let cam = framed(&mesh);
    let view = cam.view();
    let size = [crate::io::THUMB_WIDTH, 192];
    let globals = Globals::new(cam.projection(size[0] as f32 / size[1] as f32) * view, view, [0.50, 0.40, 0.33], 0.8, &View::default());
    assert!(r.thumb_take(&rs.device).is_none(), "nothing was asked for");
    r.render_thumb(&rs, size, &globals, GROUND, &[Draw { id: None, ghost: false, model: glam::Mat4::IDENTITY }]);
    // Asking never waits (a poll that finds nothing ready gives back nothing); then the test waits on the card itself, for as long as it takes, so no
    // clock decides whether the picture came back.
    let asked = r.thumb_take(&rs.device).or_else(|| {
        let _ = rs.device.poll(eframe::wgpu::PollType::Wait { submission_index: None, timeout: None });
        r.thumb_take(&rs.device)
    });
    let (w, h, px) = asked.expect("the thumbnail is there once the card is idle");
    assert_eq!((w, h, px.len()), (size[0], size[1], (size[0] * size[1] * 4) as usize));
    let at = |x: u32, y: u32| [px[((y * w + x) * 4) as usize], px[((y * w + x) * 4 + 1) as usize], px[((y * w + x) * 4 + 2) as usize]];
    let ground = at(0, 0);
    assert!(ground[0] > 0 && ground[2] > ground[0], "the corner isn't the clear colour: {ground:?}");
    assert_ne!(at(w / 2, h / 2), ground, "the sphere is in the middle");
    assert!(r.thumb_take(&rs.device).is_none(), "a picture is taken once");
    // The picture goes through the PNG the project keeps, and comes back the same.
    let png = crate::io::png::encode(w, h, &px).unwrap();
    assert_eq!(crate::io::png::decode(&png, 512).unwrap(), (w, h, px));
    // The view itself wasn't drawn into by this: it has no picture yet.
    assert!(r.texture_id().is_none());
}

#[test]
fn gpu_a_mesh_streamed_a_slice_a_frame_draws_the_same_picture_as_one_sent_whole() {
    let _one_at_a_time = GPU.lock().unwrap_or_else(|e| e.into_inner());
    let Some(rs) = card() else { return };
    // Level 7 is 330 thousand triangles, 7 MB: a few slices through the upload buffers, not one.
    let mesh = SculptMesh::icosphere(7, 1.0);
    let cam = framed(&mesh);
    let mut whole = Renderer::new(&rs.device, &rs.queue);
    whole.set_mesh(&rs.device, &rs.queue, &mesh);
    let a = draw_sphere(&rs, &cam, &mut whole);
    // The same mesh coming over onto a card that already has a different one (as a new level does).
    let mut streamed = Renderer::new(&rs.device, &rs.queue);
    streamed.set_mesh(&rs.device, &rs.queue, &SculptMesh::icosphere(3, 1.0));
    streamed.begin_stream(&rs.device, &mesh);
    let mut frames = 0;
    while !streamed.pump_stream(&rs.device, &rs.queue, &mesh, crate::renderer::STREAM_BYTES) {
        frames += 1;
        assert!(frames < 200, "the stream never finished");
        // A slice a frame: the card gets to say a buffer is free again.
        let _ = rs.device.poll(eframe::wgpu::PollType::wait_indefinitely());
    }
    assert!(frames >= 1, "a mesh this size should come over in more than one slice");
    let b = draw_sphere(&rs, &cam, &mut streamed);
    assert_eq!(a, b, "the streamed mesh draws a different picture");
}

/// A pose the card draws while the pointer is down looks like the same pose in the mesh: the picture of the model posed by the card
/// (the points untouched on it, the weights and the change sent) against the picture of the mesh the pose was put into and sent.
#[test]
fn gpu_a_pose_drawn_by_the_card_is_the_pose_put_in_the_mesh() {
    let _one_at_a_time = GPU.lock().unwrap_or_else(|e| e.into_inner());
    let Some(rs) = card() else { return };
    let mut mesh = SculptMesh::icosphere(5, 1.0);
    mesh.mask.ensure(mesh.pos.len());
    // A soft band across the middle: the lower half held, the upper free.
    for v in 0..mesh.pos.len() {
        mesh.mask.set(v, (0.5 - mesh.pos[v].y * 2.5).clamp(0.0, 1.0));
    }
    let mut r = Renderer::new(&rs.device, &rs.queue);
    r.set_mesh(&rs.device, &rs.queue, &mesh);
    let cam = framed(&mesh);
    let view = cam.view();
    let globals = Globals::new(cam.projection(SIZE[0] as f32 / SIZE[1] as f32) * view, view, [0.50, 0.40, 0.33], 0.8, &View::default());
    let draws = [Draw { id: None, ghost: false, model: glam::Mat4::IDENTITY }];
    let still = draw_sphere(&rs, &cam, &mut r);

    let op = crate::pose::Op { angle: 0.9, axis: glam::Vec3::Z, shift: glam::Vec3::new(0.1, 0.05, 0.0), ..crate::pose::Op::none(glam::Vec3::new(0.0, 0.2, 0.0)) };
    let mut session = crate::pose::Session::begin(&mesh).expect("free clay");
    session.set(op);
    // On the card: the weights and the change, and the mesh as it was.
    r.pose_weights(&rs.device, &rs.queue, Some(session.weights()), &[]);
    let (op, done) = session.on_card();
    r.render(&rs, SIZE, &globals.with_pose(&op, done), GROUND, false, &draws);
    let on_card = r.read_view(&rs);
    assert_ne!(still, on_card, "the pose should show");

    // In the mesh: the same pose put in, and the card sent the pages.
    let mut dirty = Dirty::default();
    dirty.begin(mesh.pos.len());
    session.finish(&mut mesh, &mut dirty);
    r.pose_weights(&rs.device, &rs.queue, None, &[]);
    r.upload_pages(&rs.queue, &mesh, &dirty.pages);
    let in_mesh = draw_sphere(&rs, &cam, &mut r);

    // The same outline, and the same shading give or take the normals of the bend between held and free, which the card guesses until the
    // mesh has them (the worst of it on this band is about a tenth of the range).
    let ground = pixel(&in_mesh, 0, 0);
    let outline = on_card.chunks_exact(4).zip(in_mesh.chunks_exact(4)).filter(|(a, b)| (*a == ground) != (*b == ground)).count();
    let off = on_card.chunks_exact(4).zip(in_mesh.chunks_exact(4)).filter(|(a, b)| a.iter().zip(*b).any(|(x, y)| x.abs_diff(*y) > 40)).count();
    assert!(outline < 20, "{outline} pixels are in the outline of one and not the other");
    assert_eq!(off, 0, "{off} pixels are shaded very differently");
}

/// A bend, a twist and a skeleton's bones, drawn by the card, look like the same change put into the mesh.
#[test]
fn gpu_a_bend_a_twist_and_bones_drawn_by_the_card_are_the_pose_put_in_the_mesh() {
    use crate::pose::{Bend, Deform, Session, Twist};
    use crate::skeleton::{Skeleton, SkinJob, compute_skin};
    use glam::{Quat, Vec3};
    let _one_at_a_time = GPU.lock().unwrap_or_else(|e| e.into_inner());
    let Some(rs) = card() else { return };
    for which in 0..4 {
        let base = SculptMesh::icosphere(5, 1.0);
        let mut mesh = SculptMesh::new(base.pos.iter().map(|p| Vec3::new(p.x * 0.5, p.y * 2.0, p.z * 0.5)).collect(), (*base.tris).clone());
        mesh.mask.ensure(mesh.pos.len());
        for v in 0..mesh.pos.len() {
            mesh.mask.set(v, (0.5 - mesh.pos[v].y * 2.5).clamp(0.0, 1.0));
        }
        let mut skel = Skeleton::default();
        skel.mirror = false;
        let a = skel.add(Vec3::new(0.0, -1.2, 0.0), None, 0.01).unwrap();
        let b = skel.add(Vec3::new(0.0, 0.0, 0.0), Some(a), 0.01).unwrap();
        skel.add(Vec3::new(0.0, 1.2, 0.0), Some(b), 0.01).unwrap();
        let (mut session, deform, bones) = match which {
            0 => (Session::begin(&mesh).unwrap(), Deform::Bend(Bend { pivot: Vec3::new(0.0, 0.2, 0.0), axis: Vec3::Z, limb: Vec3::Y, angle: 1.2, length: 1.8 }), Vec::new()),
            1 => (Session::begin(&mesh).unwrap(), Deform::Twist(Twist { pivot: Vec3::new(0.0, 0.2, 0.0), axis: Vec3::Y, angle: 2.0, length: 1.8 }), Vec::new()),
            // Bones, blended linearly (2) and as dual quaternions (3): the card's maths is `Skin::at`'s.
            _ => {
                let blend = if which == 2 { crate::pose::Blend::Linear } else { crate::pose::Blend::Dual };
                let skin = std::sync::Arc::new(compute_skin(&SkinJob::of(&mesh, skel.segments())));
                let mats = skel.turn_matrices(1, Quat::from_rotation_z(0.9));
                (Session::begin_skin(&mesh, skin).unwrap(), Deform::Skin(mats.clone(), blend), crate::renderer::bone_floats(&mats, blend))
            }
        };
        let mut r = Renderer::new(&rs.device, &rs.queue);
        r.set_mesh(&rs.device, &rs.queue, &mesh);
        let cam = framed(&mesh);
        let view = cam.view();
        let globals = Globals::new(cam.projection(SIZE[0] as f32 / SIZE[1] as f32) * view, view, [0.50, 0.40, 0.33], 0.8, &View::default());
        let draws = [Draw { id: None, ghost: false, model: glam::Mat4::IDENTITY }];
        let still = draw_sphere(&rs, &cam, &mut r);
        session.set(deform);
        let weights_len = session.weights().1.len();
        r.pose_weights(&rs.device, &rs.queue, Some(session.weights()), &bones);
        let (d, done) = session.on_card();
        r.render(&rs, SIZE, &globals.with_pose(&d, done).with_bones_at(weights_len), GROUND, false, &draws);
        let on_card = r.read_view(&rs);
        assert_ne!(still, on_card, "pose {which} should show");
        let mut dirty = Dirty::default();
        dirty.begin(mesh.pos.len());
        session.finish(&mut mesh, &mut dirty);
        r.pose_weights(&rs.device, &rs.queue, None, &[]);
        r.upload_pages(&rs.queue, &mesh, &dirty.pages);
        let in_mesh = draw_sphere(&rs, &cam, &mut r);
        let ground = pixel(&in_mesh, 0, 0);
        let outline = on_card.chunks_exact(4).zip(in_mesh.chunks_exact(4)).filter(|(a, b)| (*a == ground) != (*b == ground)).count();
        let off = on_card.chunks_exact(4).zip(in_mesh.chunks_exact(4)).filter(|(a, b)| a.iter().zip(*b).any(|(x, y)| x.abs_diff(*y) > 60)).count();
        assert!(outline < 30, "pose {which}: {outline} pixels are in the outline of one and not the other");
        assert!(off < 60, "pose {which}: {off} pixels are shaded very differently");
    }
}

/// The skin's weight view tints the clay by one number a point, and a patch of a page of those numbers (what the weight brush sends) shows at once.
#[test]
fn gpu_the_weight_view_tints_by_the_numbers_it_holds_and_a_patched_page_shows() {
    let _one_at_a_time = GPU.lock().unwrap_or_else(|e| e.into_inner());
    let Some(rs) = card() else { return };
    let mesh = SculptMesh::icosphere(5, 1.0);
    let mut r = Renderer::new(&rs.device, &rs.queue);
    r.set_mesh(&rs.device, &rs.queue, &mesh);
    let cam = framed(&mesh);
    let view = cam.view();
    let globals = Globals::new(cam.projection(SIZE[0] as f32 / SIZE[1] as f32) * view, view, [0.50, 0.40, 0.33], 0.8, &View::default()).with_weight_view();
    let draws = [Draw { id: None, ghost: false, model: glam::Mat4::IDENTITY }];
    let still = draw_sphere(&rs, &cam, &mut r);
    let mut data = vec![0.0f32; mesh.pos.len()];
    r.pose_weights(&rs.device, &rs.queue, Some((7, &data)), &[]);
    r.render(&rs, SIZE, &globals, GROUND, false, &draws);
    let none = r.read_view(&rs);
    assert_ne!(still, none, "the view's blue should show");
    // Every point of the first pages now holds all of the bone.
    for v in 0..mesh.pos.len() / 2 {
        data[v] = 1.0;
    }
    let pages = (mesh.pos.len() / 2).div_ceil(crate::mesh::PAGE);
    for p in 0..pages {
        let (a, b) = (p * crate::mesh::PAGE, ((p + 1) * crate::mesh::PAGE).min(data.len()));
        r.patch_pose_weights(&rs.queue, a, &data[a..b]);
    }
    r.render(&rs, SIZE, &globals, GROUND, false, &draws);
    let some = r.read_view(&rs);
    let differs = none.chunks_exact(4).zip(some.chunks_exact(4)).filter(|(a, b)| a.iter().zip(*b).any(|(x, y)| x.abs_diff(*y) > 30)).count();
    assert!(differs > 500, "a patched page should change the picture: {differs} pixels did");
}

/// A picture of the mesh drawn as tiles of at most `max` a side (the way Save a picture does it), as RGBA bytes.
fn drawn_in_tiles(rs: &RenderState, cam: &OrbitCamera, r: &mut Renderer, size: [u32; 2], max: u32) -> Vec<u8> {
    let view = cam.view();
    let globals = Globals::new(cam.projection(size[0] as f32 / size[1] as f32) * view, view, [0.50, 0.40, 0.33], 0.8, &View::default());
    let mut canvas = vec![0u8; (size[0] * size[1] * 4) as usize];
    for tile in crate::picture::tiles(size, max) {
        let spec = crate::renderer::piece::PieceSpec { size, tile, globals, background: [GROUND[0], GROUND[1], GROUND[2], 1.0], wire: false, draws: vec![Draw { id: None, ghost: false, model: glam::Mat4::IDENTITY }] };
        let mut run = r.piece_begin(rs, spec, None);
        let out = loop {
            if let Some(out) = r.piece_step(rs, &mut run) {
                break out;
            }
            let _ = rs.device.poll(eframe::wgpu::PollType::wait_indefinitely());
        };
        out.read_into(&mut canvas, size);
    }
    canvas
}

#[test]
fn gpu_a_picture_drawn_in_tiles_is_the_picture_drawn_whole() {
    let _one_at_a_time = GPU.lock().unwrap_or_else(|e| e.into_inner());
    let Some(rs) = card() else { return };
    let mesh = SculptMesh::icosphere(5, 1.0);
    let mut r = Renderer::new(&rs.device, &rs.queue);
    r.set_mesh(&rs.device, &rs.queue, &mesh);
    let cam = framed(&mesh);
    let size = [300, 200];
    let whole = drawn_in_tiles(&rs, &cam, &mut r, size, 4096);
    let tiled = drawn_in_tiles(&rs, &cam, &mut r, size, 128);
    assert_eq!(whole.len(), tiled.len());
    let off = whole.iter().zip(&tiled).filter(|(a, b)| a.abs_diff(**b) > 2).count();
    assert!(off < whole.len() / 500, "{off} of {} bytes differ between the tiled picture and the whole one", whole.len());
    assert!(whole.chunks_exact(4).any(|p| p[..3] != whole[..3]), "nothing was drawn");
}

#[test]
fn gpu_the_ray_tracer_lights_a_sphere_and_leaves_the_ground_or_nothing_behind_it() {
    let _one_at_a_time = GPU.lock().unwrap_or_else(|e| e.into_inner());
    let Some(rs) = card() else { return };
    let mesh = SculptMesh::icosphere(4, 1.0);
    let cam = framed(&mesh);
    let size = [160, 120];
    let dir = std::env::temp_dir().join(format!("barro-trace-test-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    for transparent in [false, true] {
        let mut part = crate::raytrace::Part::begin(&mesh, glam::Affine3A::IDENTITY);
        part.read(&mesh, usize::MAX);
        let camera = crate::tracer::Camera::of(&cam, size[0] as f32 / size[1] as f32);
        let (key, up) = crate::tracer::Setup::lit_for(&camera);
        let setup = crate::tracer::Setup { size, samples: 16, transparent, ground: [0.1, 0.2, 0.3], camera, material: crate::tracer::Material::of(crate::view::Look::Studio), key, up };
        let shared = std::sync::Arc::new(crate::tracer::Shared::new(16));
        let path = dir.join(format!("t{transparent}.png"));
        crate::tracer::run(rs.device.clone(), rs.queue.clone(), vec![part], setup, shared.clone(), egui::Context::default(), path.clone());
        let result = shared.result.lock().unwrap().take().expect("it finished");
        assert!(result.is_ok(), "{result:?}");
        let (w, h, img) = crate::io::png::decode(&std::fs::read(&path).unwrap(), 4096).unwrap();
        assert_eq!([w, h], size);
        let at = |x: u32, y: u32| {
            let i = ((y * w + x) * 4) as usize;
            [img[i], img[i + 1], img[i + 2], img[i + 3]]
        };
        let (corner, middle) = (at(1, 1), at(w / 2, h / 2));
        if transparent {
            assert_eq!(corner[3], 0, "something behind the model: {corner:?}");
        } else {
            assert!(corner[2] > corner[0] && corner[3] == 255, "the ground isn't the ground: {corner:?}");
        }
        assert_eq!(middle[3], 255);
        assert!(middle[0] > 40 && middle[0] > middle[2], "the clay isn't lit and warm: {middle:?}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// A ball of quads drawn as a wireframe, the shared diagonals of its pairs left out when the card has the flags for them (task 161): the picture changes only where a
/// diagonal ran, a model with the flags and no bits set draws as one without, and taking the flags away draws it as it was.
#[test]
fn gpu_the_wireframe_of_a_quad_model_leaves_out_the_diagonals() {
    let _one_at_a_time = GPU.lock().unwrap_or_else(|e| e.into_inner());
    let Some(rs) = card() else { return };
    let (pos, tris, pair) = crate::retopo::sample_quads();
    let mesh = SculptMesh::from_shared(pos, std::sync::Arc::new(tris));
    let mut r = Renderer::new(&rs.device, &rs.queue);
    r.set_mesh(&rs.device, &rs.queue, &mesh);
    let cam = framed(&mesh);
    let view = cam.view();
    let shown = View { wire: true, ..View::default() };
    let globals = Globals::new(cam.projection(SIZE[0] as f32 / SIZE[1] as f32) * view, view, [0.50, 0.40, 0.33], 0.8, &shown);
    let mut wire = |r: &mut Renderer| {
        r.render(&rs, SIZE, &globals, GROUND, true, &[Draw { id: None, ghost: false, model: glam::Mat4::IDENTITY }]);
        r.read_view(&rs)
    };
    let plain = wire(&mut r);
    assert!(not_ground(&plain) > 0);
    assert_eq!(r.quad_key(None), None);
    // Flags with no bit set: the same picture (the shader reads them and finds nothing to leave out).
    let none = crate::retopo::diagonal_flags(&mesh.tris, &vec![crate::retopo::UNPAIRED; mesh.tris.len()], &|_| false, false);
    assert!(r.set_quad_flags(&rs.device, &rs.queue, None, Some((1, &none))));
    assert!(!r.set_quad_flags(&rs.device, &rs.queue, None, Some((1, &none))), "the same key is not sent again");
    assert_eq!(wire(&mut r), plain, "flags with nothing in them changed the picture");
    // The pairing's flags: lines go, none appear.
    let flags = crate::retopo::diagonal_flags(&mesh.tris, &pair, &|_| false, false);
    assert!(r.set_quad_flags(&rs.device, &rs.queue, None, Some((2, &flags))));
    assert_eq!((r.quad_key(None), r.quad_words(None)), (Some(2), mesh.tris.len() + 1));
    let quads = wire(&mut r);
    let (mut lighter, mut darker) = (0usize, 0usize);
    for (a, b) in plain.chunks_exact(4).zip(quads.chunks_exact(4)) {
        let (sa, sb) = (a[0] as i32 + a[1] as i32 + a[2] as i32, b[0] as i32 + b[1] as i32 + b[2] as i32);
        if sb > sa + 6 {
            lighter += 1;
        } else if sb + 6 < sa {
            darker += 1;
        }
    }
    eprintln!("quad wireframe: {lighter} pixels lighter, {darker} darker, of {}", plain.len() / 4);
    assert!(lighter > 200, "the diagonals are still drawn ({lighter} pixels lighter)");
    assert_eq!(darker, 0, "a line appeared that the plain wireframe hasn't");
    // Taking the quads away gives the plain wireframe back.
    assert!(r.set_quad_flags(&rs.device, &rs.queue, None, None));
    assert_eq!(wire(&mut r), plain);
}
