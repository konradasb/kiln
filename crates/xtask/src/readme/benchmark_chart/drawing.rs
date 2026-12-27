//! The SVG elements of the benchmark chart.
//!
//! GitHub shows the chart as an image, which cannot follow the colours of the page. Two images for
//! the light and the dark mode are not reliable either: the choice can follow the setting of the
//! system instead of that of GitHub. All colours are therefore legible on white and on black.

use std::fmt::Write;

/// The fonts, in order of preference. An SVG image cannot load a font of its own.
const FONTS: &str = "-apple-system,BlinkMacSystemFont,'Segoe UI',Helvetica,Arial,sans-serif";

/// The radius of the corners of a bar.
const CORNER_RADIUS: f64 = 3.0;

/// What a colour stands for.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Colour {
    /// Text.
    Text,
    /// Kiln.
    Kiln,
    /// Another VMM.
    Other,
}

impl Colour {
    /// Returns the colour in the notation of CSS. The contrast with the backgrounds of GitHub,
    /// #ffffff and #0d1117, is at least 4 to 1 for text and 2.5 to 1 for bars.
    fn code(self) -> &'static str {
        match self {
            Self::Text => "#737e8a",
            Self::Kiln => "#db5518",
            Self::Other => "#8c959f",
        }
    }
}

/// The appearance of a line of text.
#[derive(Clone, Copy)]
pub(crate) struct TextStyle {
    /// The font size in pixels.
    pub(crate) size: f64,
    /// The font weight, which is 400 for normal text.
    pub(crate) weight: u16,
    /// The colour.
    pub(crate) colour: Colour,
    /// The part of the line that is at the given position.
    pub(crate) anchor: Anchor,
}

/// The part of a line of text that is at its position.
#[derive(Clone, Copy)]
pub(crate) enum Anchor {
    /// The left end.
    Start,
    /// The right end.
    End,
}

/// The rectangle of a bar.
pub(crate) struct Bar {
    /// The left edge.
    pub(crate) left: f64,
    /// The upper edge.
    pub(crate) top: f64,
    /// The width.
    pub(crate) width: f64,
    /// The height.
    pub(crate) height: f64,
}

/// An unfinished SVG image.
#[derive(Default)]
pub(crate) struct Drawing {
    /// The elements so far.
    elements: String,
}

impl Drawing {
    /// Adds a line of text with its baseline at `y`.
    pub(crate) fn text(&mut self, x: f64, y: f64, style: TextStyle, content: &str) {
        let anchor = match style.anchor {
            Anchor::Start => "start",
            Anchor::End => "end",
        };
        let fill = style.colour.code();
        self.add(format_args!(
            "<text x='{x:.1}' y='{y:.1}' font-size='{}' font-weight='{}' text-anchor='{anchor}' \
             fill='{fill}'>{content}</text>",
            style.size, style.weight,
        ));
    }

    /// Adds a bar. A browser shows the label when the pointer is over the bar.
    pub(crate) fn bar(&mut self, bar: &Bar, colour: Colour, label: &str) {
        let radius = CORNER_RADIUS.min(bar.width / 2.0);
        let fill = colour.code();
        self.add(format_args!(
            "<rect x='{:.1}' y='{:.1}' width='{:.1}' height='{:.1}' rx='{radius:.1}' \
             fill='{fill}'><title>{label}</title></rect>",
            bar.left, bar.top, bar.width, bar.height,
        ));
    }

    /// Returns the finished image, with a description for screen readers.
    pub(crate) fn finish(self, width: f64, height: f64, description: &str) -> String {
        format!(
            "<svg xmlns='http://www.w3.org/2000/svg' width='{width}' height='{height}' \
             viewBox='0 0 {width} {height}' font-family=\"{FONTS}\" role='img' \
             aria-label='{description}'>{}</svg>\n",
            self.elements
        )
    }

    /// Adds an element.
    fn add(&mut self, element: std::fmt::Arguments<'_>) {
        // Writing to a String cannot fail.
        let _ = self.elements.write_fmt(element);
    }
}
