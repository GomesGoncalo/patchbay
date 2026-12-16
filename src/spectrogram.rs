//! Turns audio into the columns of a spectrogram: how loud each frequency is,
//! moment by moment. Nothing here draws anything.

use std::collections::VecDeque;
use std::sync::Arc;

use realfft::num_complex::Complex;
use realfft::{RealFftPlanner, RealToComplex};

use crate::buffer::{FRAME_BYTES, SAMPLE_RATE};

/// Frequency bands in a column, spaced logarithmically like pitch.
pub const BANDS: usize = 128;
pub const LOWEST_HZ: f32 = 40.0;
pub const HIGHEST_HZ: f32 = 20_000.0;

/// Frames analysed at once. Longer tells low notes apart better, but smears
/// short sounds.
const WINDOW: usize = 2048;
/// Frames between one column and the next: 20 ms.
const HOP: usize = SAMPLE_RATE as usize / 50;
/// Columns kept, which is ten seconds.
pub const HISTORY: usize = 500;

/// Anything this quiet or quieter, relative to full scale, is shown as silence.
const FLOOR_DB: f32 = -90.0;

/// How loud each band was at one moment, from 0 (silence) to 255 (full scale),
/// lowest frequency first.
pub type Column = [u8; BANDS];

/// Where a frequency falls on the scale of bands, from 0 (lowest) to 1.
pub fn position_of(hz: f32) -> f32 {
    (hz / LOWEST_HZ).ln() / (HIGHEST_HZ / LOWEST_HZ).ln()
}

fn frequency_at(position: f32) -> f32 {
    LOWEST_HZ * (HIGHEST_HZ / LOWEST_HZ).powf(position)
}

/// The last [`HISTORY`] columns of a stream of audio.
pub struct Spectrogram {
    fft: Arc<dyn RealToComplex<f32>>,
    taper: Vec<f32>,
    /// Frames waiting until there are enough for the next column.
    frames: VecDeque<[f32; 2]>,
    samples: Vec<f32>,
    spectrum: Vec<Complex<f32>>,
    scratch: Vec<Complex<f32>>,
    /// Power in each FFT bin, of both channels.
    power: Vec<f32>,
    columns: VecDeque<Column>,
}

impl Default for Spectrogram {
    fn default() -> Self {
        let fft = RealFftPlanner::new().plan_fft_forward(WINDOW);
        let taper = (0..WINDOW)
            .map(|i| {
                let turn = std::f32::consts::TAU * i as f32 / WINDOW as f32;
                0.5 - 0.5 * turn.cos()
            })
            .collect();
        Self {
            samples: fft.make_input_vec(),
            spectrum: fft.make_output_vec(),
            scratch: fft.make_scratch_vec(),
            power: vec![0.0; WINDOW / 2 + 1],
            fft,
            taper,
            frames: VecDeque::with_capacity(WINDOW + HOP),
            columns: VecDeque::with_capacity(HISTORY),
        }
    }
}

impl Spectrogram {
    /// Takes in signed 16 bit stereo audio, in pieces of any number of whole
    /// frames.
    pub fn push(&mut self, audio: &[u8]) {
        for frame in audio.as_chunks::<FRAME_BYTES>().0 {
            let [a, b, c, d] = *frame;
            let scale = |low, high| f32::from(i16::from_le_bytes([low, high])) / 32768.0;
            self.frames.push_back([scale(a, b), scale(c, d)]);
            if self.frames.len() == WINDOW {
                let column = self.analyse();
                if self.columns.len() == HISTORY {
                    self.columns.pop_front();
                }
                self.columns.push_back(column);
                self.frames.drain(..HOP);
            }
        }
    }

    /// Oldest first.
    pub fn columns(&self) -> &VecDeque<Column> {
        &self.columns
    }

    fn analyse(&mut self) -> Column {
        self.power.fill(0.0);
        // Each channel on its own: mixed first, two that are out of phase
        // would cancel out and look silent.
        for channel in 0..2 {
            for ((sample, frame), taper) in
                self.samples.iter_mut().zip(&self.frames).zip(&self.taper)
            {
                *sample = frame[channel] * taper;
            }
            // Only fails for buffers of the wrong length, and these come from
            // the plan itself.
            if self
                .fft
                .process_with_scratch(&mut self.samples, &mut self.spectrum, &mut self.scratch)
                .is_err()
            {
                return [0; BANDS];
            }
            for (power, bin) in self.power.iter_mut().zip(&self.spectrum) {
                *power += bin.norm_sqr() / 2.0;
            }
        }
        std::array::from_fn(|band| intensity(band_power(&self.power, band)))
    }
}

/// The power of the loudest thing in a band.
fn band_power(power: &[f32], band: usize) -> f32 {
    let bin_at =
        |edge: usize| frequency_at(edge as f32 / BANDS as f32) * WINDOW as f32 / SAMPLE_RATE as f32;
    let (from, to) = (bin_at(band), bin_at(band + 1));
    let (first, last) = (from.ceil() as usize, to.floor() as usize);
    if first <= last {
        return power[first..=last].iter().copied().fold(0.0, f32::max);
    }
    // Low bands are narrower than a bin, so read between the two around them.
    let middle = (from + to) / 2.0;
    let below = middle.floor() as usize;
    let part = middle.fract();
    power[below] * (1.0 - part) + power[below + 1] * part
}

fn intensity(power: f32) -> u8 {
    // A full scale sine reaches this, because of the taper and because half of
    // it is at the negative frequency.
    let full_scale = (WINDOW as f32 / 4.0).powi(2);
    let decibels = 10.0 * (power / full_scale).log10();
    // The conversion saturates, which also takes care of silence (-inf).
    ((1.0 - decibels / FLOOR_DB) * 255.0).round() as u8
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(hz: f32, amplitude: f32, frames: usize, right: f32) -> Vec<u8> {
        (0..frames)
            .flat_map(|i| {
                let phase = std::f32::consts::TAU * hz * i as f32 / SAMPLE_RATE as f32;
                let left = phase.sin() * amplitude * f32::from(i16::MAX);
                let [a, b] = (left as i16).to_le_bytes();
                let [c, d] = ((left * right) as i16).to_le_bytes();
                [a, b, c, d]
            })
            .collect()
    }

    fn column_of(audio: &[u8]) -> Column {
        let mut spectrogram = Spectrogram::default();
        spectrogram.push(audio);
        spectrogram.columns().back().copied().unwrap_or([0; BANDS])
    }

    fn loudest(column: &Column) -> u8 {
        column.iter().copied().fold(0, u8::max)
    }

    fn loudest_band(column: &Column) -> usize {
        let peak = loudest(column);
        column.iter().take_while(|&&value| value != peak).count()
    }

    #[test]
    fn a_tone_lights_up_the_band_of_its_frequency() {
        for hz in [200.0, 1000.0, 8000.0] {
            let column = column_of(&tone(hz, 0.5, WINDOW, 1.0));
            let expected = (position_of(hz) * BANDS as f32) as usize;
            let band = loudest_band(&column);
            assert!(band.abs_diff(expected) <= 2, "{hz} Hz: {band}");
        }
    }

    #[test]
    fn frequencies_far_from_a_tone_stay_dark() {
        let column = column_of(&tone(1000.0, 0.5, WINDOW, 1.0));
        let far = (position_of(10_000.0) * BANDS as f32) as usize;
        assert!(column[far] < 40, "{}", column[far]);
    }

    #[test]
    fn silence_is_dark() {
        assert_eq!(column_of(&vec![0; WINDOW * FRAME_BYTES]), [0; BANDS]);
    }

    #[test]
    fn louder_is_brighter() {
        let peak = |amplitude| loudest(&column_of(&tone(1000.0, amplitude, WINDOW, 1.0)));
        assert!(peak(1.0) > 240);
        assert!(peak(1.0) > peak(0.1));
        assert!(peak(0.1) > peak(0.01));
    }

    #[test]
    fn channels_out_of_phase_do_not_cancel() {
        assert!(loudest(&column_of(&tone(1000.0, 0.5, WINDOW, -1.0))) > 200);
    }

    #[test]
    fn a_tone_in_one_channel_is_shown() {
        assert!(loudest(&column_of(&tone(1000.0, 0.5, WINDOW, 0.0))) > 200);
    }

    #[test]
    fn a_column_is_made_every_hop_however_the_audio_is_split() {
        let audio = tone(440.0, 0.5, WINDOW + 3 * HOP, 1.0);
        let mut whole = Spectrogram::default();
        whole.push(&audio);
        let mut pieces = Spectrogram::default();
        for piece in audio.chunks(37 * FRAME_BYTES) {
            pieces.push(piece);
        }
        assert_eq!(whole.columns().len(), 4);
        assert_eq!(whole.columns(), pieces.columns());
    }

    #[test]
    fn only_the_recent_past_is_kept() {
        let mut spectrogram = Spectrogram::default();
        spectrogram.push(&vec![0; (WINDOW + (HISTORY + 5) * HOP) * FRAME_BYTES]);
        assert_eq!(spectrogram.columns().len(), HISTORY);
    }

    #[test]
    fn the_scale_runs_from_the_lowest_frequency_to_the_highest() {
        assert!(position_of(LOWEST_HZ).abs() < 1e-6);
        assert!((position_of(HIGHEST_HZ) - 1.0).abs() < 1e-6);
    }
}
