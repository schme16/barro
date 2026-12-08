//! The wireframe of a model that came from a quad retopology (`retopo.rs`): each quad's two triangles share a diagonal, and the wireframe leaves it out, so a quad
//! shows as a quad.
//!
//! The wire pass reads each object's mesh from storage (`vs_wire` in `shaders/clay.wgsl`), so what it needs to know of a triangle, which of its edges is a diagonal,
//! is one more storage buffer: a word a triangle of the card's list, three bits (see `retopo::diagonal_flags`). It is bound as the wire pipeline's third group
//! (the painted look uses groups 2 and 3 for its own, and none of this), and only a model with a pairing has one: every other object is drawn with one shared
//! word, which the shader reads as "no quads here" (a list of flags is always more than one word long), so a model with no quads costs the wireframe a length
//! read a corner and nothing more, and the other passes nothing at all. The flags are made when the wireframe is on and sent again only when the pairing, the
//! hidden triangles or the card's order of triangles change.

use super::*;

/// What one object has of this on the card.
pub struct Flags {
    bind: wgpu::BindGroup,
    /// What the flags were made from (a hash of the pairing and of which triangles were hidden), so the window knows when they are out of date.
    key: u64,
    /// How many words, the one past the triangles included.
    words: usize,
    _buf: wgpu::Buffer,
}

/// The layout of the third group, and the shared one-word stand-in for an object with no quads.
pub struct State {
    pub layout: wgpu::BindGroupLayout,
    none: wgpu::BindGroup,
}

/// The binding the shader declares it at (`quad_flags`); the painted look has group 2's bindings 0 to 2.
const BINDING: u32 = 3;

impl State {
    pub fn new(device: &wgpu::Device) -> State {
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("quad wire layout"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: BINDING,
                visibility: wgpu::ShaderStages::VERTEX,
                ty: wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Storage { read_only: true }, has_dynamic_offset: false, min_binding_size: None },
                count: None,
            }],
        });
        let stand_in = device.create_buffer(&wgpu::BufferDescriptor { label: Some("no quads"), size: 4, usage: wgpu::BufferUsages::STORAGE, mapped_at_creation: false });
        let none = device.create_bind_group(&wgpu::BindGroupDescriptor { label: Some("no quads"), layout: &layout, entries: &[wgpu::BindGroupEntry { binding: BINDING, resource: stand_in.as_entire_binding() }] });
        State { layout, none }
    }
}

impl Flags {
    /// The group a wire draw binds as group 2: this object's flags, or the shared stand-in.
    pub fn group<'a>(state: &'a State, flags: &'a Option<Flags>) -> &'a wgpu::BindGroup {
        flags.as_ref().map_or(&state.none, |f| &f.bind)
    }
}

impl Renderer {
    /// What the flags this object's wireframe has were made from, if it has any.
    pub fn quad_key(&self, id: Option<u64>) -> Option<u64> {
        self.buffers(id).and_then(|b| b.quad.as_ref()).map(|f| f.key)
    }

    /// How many words of flags the object has on the card (none for an object without quads).
    #[allow(dead_code)] // for the tests
    pub fn quad_words(&self, id: Option<u64>) -> usize {
        self.buffers(id).and_then(|b| b.quad.as_ref()).map_or(0, |f| f.words)
    }

    /// Gives the object's wireframe the flags (made from `key`, see `retopo::diagonal_flags`), or takes its quads away. Returns whether anything changed.
    pub fn set_quad_flags(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, id: Option<u64>, flags: Option<(u64, &[u32])>) -> bool {
        let layout = &self.quad.layout;
        let Some(b) = (match id {
            None => Some(&mut self.cur),
            Some(id) => self.parked.iter_mut().find(|(i, _)| *i == id).map(|(_, b)| b),
        }) else {
            return false;
        };
        match flags {
            None => b.quad.take().is_some(),
            Some((key, words)) => {
                if b.quad.as_ref().is_some_and(|f| f.key == key) {
                    return false;
                }
                // A word more than there are triangles, so a list is never one word long (see `retopo::diagonal_flags`); the shader reads one word as no quads.
                debug_assert!(words.len() > 1, "a list of flags is more than one word");
                let buf = device.create_buffer(&wgpu::BufferDescriptor { label: Some("quad flags"), size: (words.len() * 4) as u64, usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST, mapped_at_creation: false });
                queue.write_buffer(&buf, 0, bytemuck::cast_slice(words));
                let bind = device.create_bind_group(&wgpu::BindGroupDescriptor { label: Some("quad flags"), layout, entries: &[wgpu::BindGroupEntry { binding: BINDING, resource: buf.as_entire_binding() }] });
                b.quad = Some(Flags { bind, key, words: words.len(), _buf: buf });
                true
            }
        }
    }
}
