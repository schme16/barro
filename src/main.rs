//! Barro: a digital sculpting tool, pen first.

// A release build on Windows opens no console window beside the app.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod adjust;
mod dialog;
mod modal;
mod layout;
mod radial;
mod app;
mod automask;
mod journal;
mod working;
mod geodesic;
mod gizmo;
mod bench;
mod recipe;
mod bridge;
mod boolcdt;
mod blend;
mod blobs;
mod boolean;
mod colour;
mod combine;
mod brush;
mod io;
#[allow(dead_code)]
mod camera;
mod extract;
mod faceset;
mod setborder;
mod frameclock;
mod hide;
mod layerpanel;
mod layers;
mod sculptlayers;
mod gpubrush;
#[cfg(test)]
mod gputests;
mod camviews;
mod corner;
mod cap;
mod cut;
mod curve;
mod curvetool;
mod cutparts;
mod cutspecks;
mod cuttool;
mod decimate;
mod lines;
mod retopo;
mod retopofield;
#[cfg(test)]
mod retopo_eye_tests;
mod history;
#[cfg(test)]
mod skinundo_tests;
#[cfg(test)]
mod stitch_tests;
#[cfg(test)]
mod tipcheck_tests;
#[cfg(test)]
mod testwait;
mod icon;
mod mask;
mod mask_ui;
mod maskops;
mod mesh;
mod numpad;
mod objects;
mod objpanel;
mod multilayers;
mod multires;
#[allow(dead_code)]
mod pen;
mod pencurve;
mod penbuttons;
// Used by the Windows and macOS listeners, and each platform builds the other's mapping for the tests.
#[allow(dead_code)]
mod pennative;
#[cfg(windows)]
mod penwin;
#[cfg(target_os = "macos")]
mod penmac;
mod penprefs;
mod keymap;
mod credits;
mod keysui;
mod navpreset;
mod pills;
mod primitives;
mod lids;
mod recent;
mod pose;
mod rig;
mod rigik;
mod rigpose;
mod skeleton;
mod rebake;
mod uvislands;
#[cfg(test)]
mod uvislands_tests;
mod baking;
#[cfg(test)]
mod baking_tests;
mod smooth;
mod remesh;
mod rings;
mod strokepath;
mod surfacepath;
mod sym_ui;
mod shape;
mod shapefield;
mod tips;
mod tipspanel;
mod vdm;
mod sizemode;
mod splitlink;
mod symmetry;
mod tidy;
mod tube;
mod units;
mod bvh;
mod transfer;
mod umber;
mod printcheck;
mod connectors;
mod printfit;
mod stroketext;
mod printlabel;
mod splitfit;
mod printbase;
mod joints;
mod printkey;
mod printorient;
mod printplate;
mod printdrain;
mod hollow;
mod printfix;
mod figures;
mod lathe;
mod topo;
mod renderer;
mod refpics;
mod refquad;
mod refpanel;
mod picture;
mod raytrace;
mod trace;
mod tracer;
mod stabiliser;
mod starterfile;
mod starters;
mod surfring;
mod seen;
mod skin;
mod skincarry;
mod studio;
#[allow(dead_code)]
mod theme;
mod toolpanel;
mod update;
mod view;
mod winding;

#[cfg(test)]
mod shader_checks;

/// eframe's GPU setup, with Umber's memory and benchmark settings.
fn wgpu_options() -> eframe::egui_wgpu::WgpuConfiguration {
    use eframe::egui_wgpu::{WgpuConfiguration, WgpuSetup};
    let mut options = WgpuConfiguration::default();
    // The benchmark runs flat out, so frame times are throughput and the GPU isn't idling at its
    // lowest clocks between frames.
    // (`BARRO_BENCH_VSYNC=1` keeps it, for the scrub's slices that follow the display's frames.)
    if std::env::var_os("BARRO_BENCH").is_some() && std::env::var_os("BARRO_BENCH_VSYNC").is_none() {
        options.surface.present_mode = eframe::wgpu::PresentMode::AutoNoVsync;
    }
    if let WgpuSetup::CreateNew(setup) = &mut options.wgpu_setup {
        let base = setup.device_descriptor.clone();
        let bench = std::env::var_os("BARRO_BENCH").is_some();
        setup.device_descriptor = std::sync::Arc::new(move |adapter| {
            let mut desc = base(adapter);
            // The bench times the render pass on the card's own clock when it can.
            if bench && adapter.features().contains(eframe::wgpu::Features::TIMESTAMP_QUERY) {
                desc.required_features |= eframe::wgpu::Features::TIMESTAMP_QUERY;
            }
            // Big buffers (a dense mesh) get memory of their own and the many small things share
            // small blocks: wgpu's default 128 to 256 MB blocks wasted about 600 MB in Umber.
            desc.memory_hints = eframe::wgpu::MemoryHints::Manual { suballocated_device_memory_block_size: (4 << 20)..(16 << 20) };
            // A 5-million-triangle mesh needs a vertex buffer past the 256 MB default.
            desc.required_limits.max_buffer_size = adapter.limits().max_buffer_size;
            desc.required_limits.max_storage_buffer_binding_size = adapter.limits().max_storage_buffer_binding_size;
            // The brushes on the card bind a dozen buffers to a pass (`gpubrush.rs`).
            gpubrush::want_limits(&adapter.limits(), &mut desc.required_limits);
            desc
        });
    }
    options
}

/// What `barro --version` prints: the version and the commit it was built from.
fn version_line() -> String {
    format!("Barro {} ({})", env!("CARGO_PKG_VERSION"), env!("BARRO_COMMIT"))
}

fn main() -> eframe::Result {
    // `--version` (or `-V`) prints the version and exits, with no window.
    if std::env::args().skip(1).any(|a| a == "--version" || a == "-V") {
        println!("{}", version_line());
        return Ok(());
    }
    bench::prepare_env();
    // A recipe (`BARRO_RECIPE=<file>` or `--recipe <file>`) is read whole before a window opens, so a mistake in it stops the run at once.
    recipe::prepare_env();
    if let Some(Err(why)) = recipe::load_requested() {
        eprintln!("recipe: {why}");
        std::process::exit(2);
    }
    // Blender's add-on starts Barro with a model; if one is already running it gets the model instead, so there's only the one window.
    if std::env::var_os("BARRO_BENCH").is_none() && recipe::loaded().is_none() && bridge::forward(&bridge::Args::from_env()).unwrap_or(false) {
        return Ok(());
    }
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("barro=info,wgpu=warn")).init();
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default().with_title("Barro").with_app_id("barro").with_icon(icon::window_icon()).with_inner_size([1600.0, 1000.0]).with_min_inner_size([640.0, 420.0]),
        renderer: eframe::Renderer::Wgpu,
        wgpu_options: wgpu_options(),
        ..Default::default()
    };
    // eframe runs on an event loop of Barro's own so the number pad's key presses can be seen on their way to egui (see numpad.rs).
    let event_loop = winit::event_loop::EventLoop::<eframe::UserEvent>::with_user_event().build()?;
    let pad = numpad::Numpad::default();
    let tap = pad.tap();
    let app = eframe::create_native("Barro", options, Box::new(move |cc| Ok(Box::new(app::BarroApp::new(cc, pad)))), &event_loop);
    event_loop.run_app(&mut numpad::Watch { app, tap })?;
    recipe::clean_up();
    Ok(())
}
