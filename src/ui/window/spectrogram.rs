//! Draws the spectrogram of the device being listened to: time runs to the
//! right, pitch upwards, and brighter is louder.

use super::*;
use crate::spectrogram::{BANDS, Column as Moment, HISTORY, position_of};

/// Room on the left for the frequencies.
const AXIS_WIDTH: f64 = 48.0;
const MARKS: [(f32, &str); 3] = [(100.0, "100 Hz"), (1000.0, "1 kHz"), (10_000.0, "10 kHz")];

/// From silence to full scale: black, through purple and orange, to pale
/// yellow. Lightness rises all the way, so louder always looks brighter.
const COLOURS: [[u8; 3]; 5] = [
    [0, 0, 4],
    [87, 16, 110],
    [188, 55, 84],
    [249, 142, 9],
    [252, 255, 164],
];

fn colour(intensity: u8) -> [u8; 3] {
    let steps = COLOURS.len() - 1;
    let scaled = usize::from(intensity) * steps;
    let below = (scaled / 255).min(steps - 1);
    let part = scaled - below * 255;
    std::array::from_fn(|i| {
        let (from, to) = (
            usize::from(COLOURS[below][i]),
            usize::from(COLOURS[below + 1][i]),
        );
        ((from * (255 - part) + to * part) / 255) as u8
    })
}

/// One pixel per band and moment, the newest at the right edge.
fn image<'a>(
    moments: impl ExactSizeIterator<Item = &'a Moment>,
) -> Result<cairo::ImageSurface, cairo::Error> {
    let mut pixels = vec![0; HISTORY * BANDS * 4];
    let blank = HISTORY.saturating_sub(moments.len());
    for pixel in pixels.as_chunks_mut::<4>().0 {
        let [red, green, blue] = colour(0);
        *pixel = u32::from_be_bytes([0, red, green, blue]).to_ne_bytes();
    }
    for (x, moment) in moments.take(HISTORY).enumerate() {
        for (band, &intensity) in moment.iter().enumerate() {
            let at = ((BANDS - 1 - band) * HISTORY + blank + x) * 4;
            let [red, green, blue] = colour(intensity);
            pixels[at..at + 4]
                .copy_from_slice(&u32::from_be_bytes([0, red, green, blue]).to_ne_bytes());
        }
    }
    cairo::ImageSurface::create_for_data(
        pixels,
        cairo::Format::Rgb24,
        HISTORY as i32,
        BANDS as i32,
        HISTORY as i32 * 4,
    )
}

fn draw(
    area: &gtk::DrawingArea,
    cr: &cairo::Context,
    (width, height): (f64, f64),
    surface: &cairo::ImageSurface,
) -> Result<(), cairo::Error> {
    let text = area.color();
    cr.set_source_rgba(
        text.red().into(),
        text.green().into(),
        text.blue().into(),
        0.7,
    );
    cr.set_font_size(10.0);
    for (hz, name) in MARKS {
        let y = height * f64::from(1.0 - position_of(hz));
        cr.move_to(0.0, y + 3.5);
        cr.show_text(name)?;
    }
    cr.translate(AXIS_WIDTH, 0.0);
    cr.scale(
        (width - AXIS_WIDTH).max(1.0) / HISTORY as f64,
        height / BANDS as f64,
    );
    cr.set_source_surface(surface, 0.0, 0.0)?;
    cr.rectangle(0.0, 0.0, HISTORY as f64, BANDS as f64);
    cr.fill()
}

impl App {
    pub(super) fn connect_spectrogram(&self) {
        let area = &self.widgets.bar.spectrogram;
        let app = self.clone();
        area.set_draw_func(move |area, cr, width, height| {
            let surface = {
                let state = app.state.borrow();
                let Some(Preview::Audio(listening)) = &state.preview else {
                    return;
                };
                listening.spectrogram(|moments| image(moments.iter()))
            };
            // Failing to paint a frame is harmless; the next one retries.
            let _ =
                surface.and_then(|surface| draw(area, cr, (width.into(), height.into()), &surface));
        });
        // Only called while the widget is on screen, so it costs nothing until
        // a spectrogram is asked for.
        area.add_tick_callback(|area, _| {
            area.queue_draw();
            glib::ControlFlow::Continue
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colours_run_from_the_first_stop_to_the_last() {
        assert_eq!(colour(0), COLOURS[0]);
        assert_eq!(colour(255), COLOURS[COLOURS.len() - 1]);
    }

    #[test]
    fn louder_is_never_darker() {
        let lightness = |i| colour(i).map(u32::from).iter().sum::<u32>();
        assert!((1..=255).all(|i| lightness(i) >= lightness(i - 1)));
    }
}
