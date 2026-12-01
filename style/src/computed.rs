//! The computed style this crate hands out: plain data, no Stylo types.

/// A colour as sRGB red, green, blue and alpha bytes.
pub type Rgba = [u8; 4];

/// How an element takes part in layout.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Display {
    /// No box, and none for anything below it.
    None,
    /// Part of the text flow of its nearest block ancestor.
    Inline,
    /// A box of its own. [`ComputedStyle::layout`] says how its children are laid out
    /// (block, flex, grid).
    Block,
}

/// The height of a line of text.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum LineHeight {
    /// What the font says.
    Normal,
    /// A multiple of the font size.
    Number(f32),
    /// CSS pixels.
    Px(f32),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextAlign {
    Start,
    Center,
    End,
}

/// A box's outer shadow (`box-shadow`, the first one that is not inset), in CSS pixels.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Shadow {
    pub x: f32,
    pub y: f32,
    pub blur: f32,
    pub spread: f32,
    pub color: Rgba,
}

/// What box layout, painting and text shaping need to know about one element.
#[derive(Debug, Clone, PartialEq)]
pub struct ComputedStyle {
    pub display: Display,
    /// Sizes, margins, padding, border widths, flex and position properties, as Taffy takes
    /// them. Grid line names and areas are not carried over.
    pub layout: taffy::Style,
    /// Text colour.
    pub color: Rgba,
    pub background: Rgba,
    /// Border colours: top, right, bottom, left. The widths are in `layout`.
    pub border_color: [Rgba; 4],
    /// Radius of the top-left corner in CSS pixels, used for all four.
    pub border_radius: f32,
    /// In CSS pixels.
    pub font_size: f32,
    /// The font family list as CSS (`Menlo, "SF Mono", monospace`).
    pub font_family: String,
    /// 400 is normal, 700 bold.
    pub font_weight: f32,
    pub italic: bool,
    pub underline: bool,
    pub line_height: LineHeight,
    pub text_align: TextAlign,
    /// Whether runs of white space collapse to one space (`white-space: normal`, `nowrap`).
    pub collapse_white_space: bool,
    /// Whether text wraps at the box's width.
    pub wrap: bool,
    /// Whether content outside the box is clipped (`overflow` other than `visible`).
    pub clip: bool,
    /// The colour of the text insertion caret (`caret-color`; `auto` is the text colour).
    pub caret_color: Rgba,
    /// Its shadow, if it casts one.
    pub shadow: Option<Shadow>,
}

impl Default for ComputedStyle {
    fn default() -> ComputedStyle {
        ComputedStyle {
            display: Display::Inline,
            layout: taffy::Style::default(),
            color: [0, 0, 0, 0xff],
            background: [0; 4],
            border_color: [[0, 0, 0, 0xff]; 4],
            border_radius: 0.0,
            font_size: 16.0,
            font_family: String::new(),
            font_weight: 400.0,
            italic: false,
            underline: false,
            line_height: LineHeight::Normal,
            text_align: TextAlign::Start,
            collapse_white_space: true,
            wrap: true,
            clip: false,
            caret_color: [0, 0, 0, 0xff],
            shadow: None,
        }
    }
}
