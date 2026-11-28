//! `BARRO_BENCH=<level>`: sculpts scripted strokes on a sphere of that detail through the real
//! input path, then prints what the frames cost and closes. Vsync is off while it runs, so
//! frame times are throughput. Compare runs taken back to back on an idle GPU.

use std::time::Instant;

use egui::{Event, Modifiers, PointerButton, Pos2, Rect};

pub struct FrameStats {
    pub brush_ms: f32,
    pub finish_ms: f32,
    pub upload_bytes: usize,
    /// How long the card took to draw the view, waited for.
    pub draw_ms: f32,
}

pub struct Bench {
    pub level: u32,
    /// Input for the next frame, handed to egui by the app's raw input hook.
    pub events: Vec<Event>,
    frame: u32,
    last: Option<Instant>,
    frames: Vec<f32>,
    brush: Vec<f32>,
    finish: Vec<f32>,
    upload: Vec<usize>,
    draw: Vec<f32>,
    /// Brush plus normals time of the frame each stroke's first dab lands in.
    starts: Vec<f32>,
}

const WARM_UP: u32 = 30;
const STROKE_FRAMES: u32 = 60;
const STROKES: u32 = 5;

impl Bench {
    pub fn from_env() -> Option<Bench> {
        let level = std::env::var("BARRO_BENCH").ok()?.parse().unwrap_or(8);
        Some(Bench { level, events: Vec::new(), frame: 0, last: None, frames: Vec::new(), brush: Vec::new(), finish: Vec::new(), upload: Vec::new(), draw: Vec::new(), starts: Vec::new() })
    }

    /// Called once a frame with the view's rectangle. False when it's done.
    pub fn tick(&mut self, rect: Rect, s: FrameStats) -> bool {
        let now = Instant::now();
        let f = self.frame;
        self.frame += 1;
        if f > WARM_UP {
            if let Some(last) = self.last {
                self.frames.push((now - last).as_secs_f32() * 1000.0);
            }
            if (f - WARM_UP) % STROKE_FRAMES == 1 {
                self.starts.push(s.brush_ms + s.finish_ms);
            }
            self.brush.push(s.brush_ms);
            self.finish.push(s.finish_ms);
            self.upload.push(s.upload_bytes);
            self.draw.push(s.draw_ms);
        }
        self.last = Some(now);
        if f < WARM_UP {
            return true;
        }
        let k = f - WARM_UP;
        let stroke = k / STROKE_FRAMES;
        if stroke >= STROKES {
            self.report();
            return false;
        }
        // Each stroke a wavy line across the middle of the sphere, a little lower each time.
        let t = (k % STROKE_FRAMES) as f32 / (STROKE_FRAMES - 1) as f32;
        let c = rect.center();
        // Inside the sphere as the starting view frames it (about a quarter of the height across).
        let w = rect.height() * 0.17;
        let p = Pos2::new(c.x - w + 2.0 * w * t, c.y - w * 0.5 + stroke as f32 * w * 0.25 + (t * 12.0).sin() * 12.0);
        let mods = Modifiers::NONE;
        self.events.push(Event::PointerMoved(p));
        if k % STROKE_FRAMES == 0 {
            self.events.push(Event::PointerButton { pos: p, button: PointerButton::Primary, pressed: true, modifiers: mods });
        } else if k % STROKE_FRAMES == STROKE_FRAMES - 1 {
            self.events.push(Event::PointerButton { pos: p, button: PointerButton::Primary, pressed: false, modifiers: mods });
        }
        true
    }

    fn report(&self) {
        let stat = |v: &[f32]| {
            let mut v = v.to_vec();
            v.sort_by(f32::total_cmp);
            let at = |q: f32| v.get(((v.len() as f32 - 1.0) * q) as usize).copied().unwrap_or(0.0);
            format!("median {:6.2}  p95 {:6.2}  max {:6.2}", at(0.5), at(0.95), at(1.0))
        };
        let sent: usize = self.upload.iter().sum();
        println!("bench: level {} ({} triangles)", self.level, 20 * 4usize.pow(self.level));
        println!("  frame ms    {}", stat(&self.frames));
        println!("  brush ms    {}", stat(&self.brush));
        println!("  normals ms  {}", stat(&self.finish));
        println!("  draw ms     {}", stat(&self.draw));
        println!("  stroke starts ms {}", self.starts.iter().map(|v| format!("{v:.1}")).collect::<Vec<_>>().join(" "));
        println!("  sent        {:.1} MB over {} frames", sent as f64 / 1e6, self.upload.len());
    }
}
