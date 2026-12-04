//! Drawing keys for DeckPilot: [`KeyFace`](deckpilot_core::KeyFace)s to
//! device-independent frames, and processing of imported key icons.
//!
//! Shared by the agent (device images) and the configuration app
//! (previews), so both draw exactly the same.

pub mod effect_preview;
pub mod effects;
mod face;
mod gradient;
pub mod icons;
mod library;
mod marks;
mod marquee;
mod text;
mod vector;

pub use effects::{compose, effect_frames};
pub use face::labels::{Canvas, LabelBox, label_layout, label_layout_for};
pub use face::{
    FrameCache, KeyColors, TextReport, background_preview, key_colors, marquee, render, render_for,
    render_scrolled, render_with, text_report,
};
pub use icons::{IconError, Icons, LibraryAsset, SCALED_IMAGES, ScaledImageCache};
pub use library::{
    LibraryIcon, icon_thumbnail_png, library_categories, library_icon, library_icons, search_icons,
};
pub use marquee::{MARQUEE_FPS, Marquee, frame_interval, marquee_timeline, next_frame};
pub use text::{FALLBACK_ICON, has_icon, has_title_font, icon_names};

/// Encodes a frame as PNG, e.g. for a preview in the app.
pub fn frame_png(frame: &deckpilot_device::Frame) -> Option<Vec<u8>> {
    let image = image::RgbImage::from_raw(frame.width(), frame.height(), frame.rgb().to_vec())?;
    let mut png = Vec::new();
    image
        .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
        .ok()?;
    Some(png)
}

#[cfg(test)]
mod tests {
    #[test]
    fn frames_encode_as_png() {
        let frame = deckpilot_device::Frame::filled(4, 3, [1, 2, 3]);
        let png = super::frame_png(&frame).unwrap();
        assert!(png.starts_with(b"\x89PNG"));
        assert_eq!(
            deckpilot_core::appearance::png_dimensions(&png),
            Some((4, 3))
        );
    }
}
