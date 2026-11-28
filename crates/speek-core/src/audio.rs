pub const TARGET_RATE: u32 = 16_000;

/// Zero crossings of the sinc kernel on each side of an output sample.
const LOBES: f64 = 8.0;

/// Streaming resampler, mono f32 in, mono f32 out at `TARGET_RATE`. A
/// windowed-sinc low-pass cuts everything above ~0.9 of the output Nyquist
/// before decimating; plain interpolation would fold that band back into the
/// speech band as aliasing, which hurts recognisers. Keeps state across calls
/// and delays the output by `LOBES * step` input samples (a fraction of a ms).
pub struct Resampler {
    step: f64,
    /// Kernel half-width, in input samples.
    half: usize,
    /// Position of the next output sample, in input samples from `buf[0]`.
    pos: f64,
    buf: Vec<f32>,
}

impl Resampler {
    pub fn new(in_rate: u32) -> Self {
        let step = in_rate as f64 / TARGET_RATE as f64;
        let half = (LOBES * step.max(1.0)).ceil() as usize;
        Resampler { step, half, pos: 0.0, buf: Vec::new() }
    }

    pub fn process(&mut self, input: &[f32], out: &mut Vec<f32>) {
        if (self.step - 1.0).abs() < 1e-9 {
            out.extend_from_slice(input);
            return;
        }
        if input.is_empty() {
            return;
        }
        if self.buf.is_empty() {
            // Before the first sample, hold its value (no start-up click).
            self.buf.resize(self.half, input[0]);
            self.pos = self.half as f64;
        }
        self.buf.extend_from_slice(input);
        let cutoff = 0.45 / self.step; // cycles per input sample
        let half = self.half as isize;
        while (self.pos.floor() as isize) + half < self.buf.len() as isize {
            let i = self.pos.floor() as isize;
            let (mut acc, mut norm) = (0.0f64, 0.0f64);
            for k in (i - half + 1)..=(i + half) {
                let t = k as f64 - self.pos;
                let x = 2.0 * std::f64::consts::PI * cutoff * t;
                let sinc = if x.abs() < 1e-12 { 1.0 } else { x.sin() / x };
                let w = 0.5 + 0.5 * (std::f64::consts::PI * t / self.half as f64).cos(); // Hann
                let h = sinc * w;
                acc += h * self.buf[k as usize] as f64;
                norm += h;
            }
            out.push((acc / norm) as f32);
            self.pos += self.step;
        }
        // Drop what no later output can reach.
        let keep_from = ((self.pos.floor() as isize) - half + 1).max(0) as usize;
        self.buf.drain(..keep_from);
        self.pos -= keep_from as f64;
    }
}

/// Average interleaved channels down to mono.
pub fn downmix(data: &[f32], channels: usize, out: &mut Vec<f32>) {
    if channels <= 1 {
        out.extend_from_slice(data);
    } else {
        out.extend(data.chunks_exact(channels).map(|f| f.iter().sum::<f32>() / channels as f32));
    }
}

pub fn to_i16(x: f32) -> i16 {
    (x.clamp(-1.0, 1.0) * i16::MAX as f32) as i16
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn passthrough_rate_keeps_length() {
        let mut r = Resampler::new(16_000);
        let mut out = Vec::new();
        r.process(&vec![0.5; 1600], &mut out);
        r.process(&vec![0.5; 1600], &mut out);
        assert!((out.len() as i64 - 3200).abs() <= 1, "{}", out.len());
        assert!(out.iter().all(|x| (x - 0.5).abs() < 1e-6));
    }

    #[test]
    fn downsamples_48k_across_chunk_boundaries() {
        let mut r = Resampler::new(48_000);
        let mut out = Vec::new();
        for _ in 0..10 {
            r.process(&vec![0.25; 4801], &mut out); // odd sizes on purpose
        }
        let want = 48_010.0 / 3.0;
        // The filter delays the output by LOBES output samples.
        assert!((out.len() as f64 - want).abs() <= 10.0, "{}", out.len());
        assert!(out.iter().all(|x| (x - 0.25).abs() < 1e-4), "DC must pass unchanged");
    }

    #[test]
    fn upsamples_44k1() {
        let mut r = Resampler::new(44_100);
        let mut out = Vec::new();
        r.process(&vec![0.1; 44_100], &mut out);
        assert!((out.len() as i64 - 16_000).abs() <= 10, "{}", out.len());
    }

    fn tone_rms(in_rate: u32, hz: f64) -> f64 {
        let mut r = Resampler::new(in_rate);
        let n = in_rate as usize; // one second
        let x: Vec<f32> =
            (0..n).map(|i| (2.0 * std::f64::consts::PI * hz * i as f64 / in_rate as f64).sin() as f32).collect();
        let mut out = Vec::new();
        for c in x.chunks(1234) {
            r.process(c, &mut out);
        }
        let mid = &out[2000..out.len() - 2000]; // skip the edges
        (mid.iter().map(|v| (*v as f64).powi(2)).sum::<f64>() / mid.len() as f64).sqrt()
    }

    #[test]
    fn keeps_speech_band_and_removes_what_would_alias() {
        // A sine has RMS 0.707. 1 kHz is speech and must survive; 14 kHz is
        // above the output Nyquist and would alias to 2 kHz if not filtered.
        assert!((tone_rms(48_000, 1_000.0) - 0.707).abs() < 0.02);
        assert!(tone_rms(48_000, 14_000.0) < 0.707 * 0.02, "aliasing: {}", tone_rms(48_000, 14_000.0));
        assert!((tone_rms(44_100, 1_000.0) - 0.707).abs() < 0.02);
    }

    #[test]
    fn stereo_downmix() {
        let mut o = Vec::new();
        downmix(&[1.0, 0.0, 0.5, 0.5], 2, &mut o);
        assert_eq!(o, [0.5, 0.5]);
    }
}
