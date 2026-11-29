//! Extra values on every point that ride along with the points: a colour (three channels), a weight, anything a later brush paints.
//!
//! Dynamic topology makes and takes away points, so each such layer has to say what a new point holds (the mean of the edge's two ends)
//! and what a join leaves (the mean, or the kept point's own when it doesn't move). `Layers` is that, for any number of channels of any
//! width, so a layer added later needs no change in `topo.rs`: it is a channel here and its values follow, are kept in the stroke's undo
//! step (as a row a point, all channels side by side) and come back with it.

/// One layer: `stride` numbers a point, a point after another.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Channel {
    pub name: String,
    pub stride: usize,
    pub values: Vec<f32>,
}

/// A number no other channel has had, so a save's copy of a channel can tell the channel it copied from one put in its place.
fn fresh_id() -> u64 {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

#[derive(Clone, Debug, Default)]
pub struct Layers {
    list: Vec<Channel>,
    /// One for each channel, new whenever the channel is added, put back or replaced whole (see [`Layers::id`]).
    ids: Vec<u64>,
    /// The sculpt layers these channels hold (`sculptlayers.rs`): which channel is the base and which is each layer, with the strengths.
    /// `None` until the first layer is made.
    pub stack: Option<crate::sculptlayers::Stack>,
}

impl Layers {
    pub fn is_empty(&self) -> bool {
        self.list.is_empty()
    }

    /// How many numbers a point holds over all the channels (the length of a row).
    pub fn width(&self) -> usize {
        self.list.iter().map(|c| c.stride).sum()
    }

    /// Adds a channel of `stride` numbers a point for `n` points, all `fill`. Returns its place.
    pub fn add(&mut self, name: &str, stride: usize, n: usize, fill: f32) -> usize {
        self.list.push(Channel { name: name.to_string(), stride, values: vec![fill; n * stride] });
        self.ids.push(fresh_id());
        self.list.len() - 1
    }

    /// What the channels weigh, in bytes.
    pub fn bytes(&self) -> usize {
        self.list.iter().map(|c| c.values.len() * 4).sum()
    }

    /// How many channels there are.
    pub fn len(&self) -> usize {
        self.list.len()
    }

    pub fn channel(&self, i: usize) -> &Channel {
        &self.list[i]
    }

    /// Puts a channel in at `at`, the ones from there on moving along.
    pub fn insert(&mut self, at: usize, channel: Channel) {
        self.list.insert(at, channel);
        self.ids.insert(at, fresh_id());
    }

    /// Swaps channel `at` for another, whole. Returns the old one.
    pub fn replace(&mut self, at: usize, channel: Channel) -> Channel {
        self.ids[at] = fresh_id();
        std::mem::replace(&mut self.list[at], channel)
    }

    /// Which channel `i` is, for as long as only its rows change: the save keeps its copy of a channel by this, and copies
    /// again only the pages the brushes touched. Adding, putting back or replacing a channel gives it a new one, so its first copy is whole.
    pub fn id(&self, i: usize) -> u64 {
        self.ids[i]
    }

    /// Says channel `i` was rewritten in place all over (its next save copy is whole).
    #[allow(dead_code)] // the bench fills channels this way
    pub fn renew(&mut self, i: usize) {
        self.ids[i] = fresh_id();
    }

    /// Takes channel `at` out, the ones after it closing up.
    pub fn remove(&mut self, at: usize) -> Channel {
        self.ids.remove(at);
        self.list.remove(at)
    }

    #[allow(dead_code)] // a colour brush writes through it
    pub fn channel_mut(&mut self, i: usize) -> &mut Channel {
        &mut self.list[i]
    }

    /// Room for `n` points (new ones start at zero).
    pub fn grow(&mut self, n: usize) {
        for c in &mut self.list {
            c.values.resize(n * c.stride, 0.0);
        }
    }

    /// Appends point `v`'s numbers, every channel's, to `out`.
    pub fn read_row(&self, v: usize, out: &mut Vec<f32>) {
        for c in &self.list {
            out.extend_from_slice(&c.values[v * c.stride..(v + 1) * c.stride]);
        }
    }

    /// Puts a row (as `read_row` made it) into point `v`.
    pub fn write_row(&mut self, v: usize, row: &[f32]) {
        let mut at = 0;
        for c in &mut self.list {
            c.values[v * c.stride..(v + 1) * c.stride].copy_from_slice(&row[at..at + c.stride]);
            at += c.stride;
        }
    }

    /// Point `dst` takes the mean of points `a` and `b`, in every channel.
    pub fn mix(&mut self, dst: usize, a: usize, b: usize) {
        for c in &mut self.list {
            for k in 0..c.stride {
                c.values[dst * c.stride + k] = (c.values[a * c.stride + k] + c.values[b * c.stride + k]) * 0.5;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn channels_of_any_width_mix_and_keep_their_rows() {
        let mut l = Layers::default();
        l.add("colour", 3, 4, 0.0);
        l.add("weight", 1, 4, 0.0);
        assert_eq!(l.width(), 4);
        l.write_row(0, &[1.0, 0.0, 0.5, 2.0]);
        l.write_row(1, &[0.0, 1.0, 0.5, 4.0]);
        l.mix(2, 0, 1);
        let mut row = Vec::new();
        l.read_row(2, &mut row);
        assert_eq!(row, [0.5, 0.5, 0.5, 3.0]);
        l.grow(8);
        assert_eq!(l.channel(0).values.len(), 24);
        assert_eq!(l.channel(1).values.len(), 8);
    }
}
