//! Graph image layout: text metrics, the image and graph rectangles, the
//! legend, and the y-axis value range.
//!
//! Written from docs/compatibility/graph.md (GR-60 to GR-73) and black-box
//! runs of RRDtool 1.11.0 with `graphv`. The module knows nothing about how
//! the graph elements were parsed or computed: callers hand it legend
//! entries and per-pixel values.
//!
//! Text is measured with the faces [`Options::faces`] gives each text kind,
//! by default the host's default face ([`crate::font::default_face`]).

pub mod colors;
mod frame;
mod legend;
pub mod markup;
mod range;
mod text;

pub use frame::{Faces, Frame, Options, Placement, Sizes, frame, right_axis_width};
pub use legend::{Align, Entry, Order, Placed};
pub use markup::markup_text;
pub use range::{RangeOptions, Scale, ValueRange, nearly_equal, range_abandons, value_range};
pub use text::{advance, ascent, descent, line_height, width as text_width};
