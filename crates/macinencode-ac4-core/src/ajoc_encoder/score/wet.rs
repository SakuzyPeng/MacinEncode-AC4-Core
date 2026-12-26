//! 候选评分用的去相关器。表 198–201 由现有生成器读入。
//! TS103190-1:v1.4.1:5.7.7.4.2、5.7.7.4.3 和 TS103190-2:v1.3.1:5.7.3.5。

use super::{Slot, scaled};
use crate::ajoc::{DECORRELATOR_COEFFICIENTS, DECORRELATOR_REGIONS};
use crate::frame::AjocBands;
use crate::mdct::Complex;
use crate::qmf::QMF_SUBBANDS;
use crate::wet_matrix::{DECORRELATOR_CYCLE, subband_region};

#[derive(Debug)]
struct Filter {
    coefficients: &'static [f64],
    delay: usize,
    input: Vec<Complex>,
    output: Vec<Complex>,
}

impl Filter {
    fn new(sb: usize, which: usize) -> Self {
        let region = subband_region(sb);
        let &(_, delay, length) = DECORRELATOR_REGIONS.get(region).expect("表 198");
        let length = usize::from(length);
        let delay = usize::from(delay);
        let coefficients = DECORRELATOR_COEFFICIENTS
            .get(region)
            .and_then(|f| f.get(which))
            .and_then(|coeff| coeff.get(..=length))
            .expect("生成器核对系数和阶数");
        Self {
            coefficients,
            delay,
            input: vec![Complex::ZERO; delay.saturating_add(length).saturating_add(1)],
            output: vec![Complex::ZERO; length],
        }
    }

    fn push(&mut self, sample: Complex) -> Complex {
        self.input.rotate_right(1);
        *self.input.first_mut().expect("延迟线") = sample;
        let a = self.coefficients;
        let mut value = Complex::ZERO;
        // a[0] = 1 已由生成器核对。按逆序系数前馈，再减去历史输出的反馈项。
        for (&x, &c) in self.input.iter().skip(self.delay).zip(a.iter().rev()) {
            value = value.plus(scaled(x, c));
        }
        for (&y, &c) in self.output.iter().zip(a.iter().skip(1)) {
            value = value.plus(scaled(y, -c));
        }
        self.output.rotate_right(1);
        *self.output.first_mut().expect("阶数至少为 2") = value;
        value
    }
}

#[derive(Debug, Default, Clone, Copy)]
struct Ducker {
    peak: f64,
    power: f64,
    delta: f64,
}

impl Ducker {
    fn gain(&mut self, energy: f64) -> f64 {
        self.peak = (self.peak * 0.765_928_338_364_65).max(energy);
        self.power = 0.75 * self.power + 0.25 * energy;
        self.delta = 0.75 * self.delta + 0.25 * (self.peak - energy);
        if 1.5 * self.delta > self.power {
            self.power / (1.5 * (self.delta + 1e-9))
        } else {
            1.0
        }
    }
}

#[derive(Debug)]
pub(super) struct Decorrelator {
    filters: Vec<Filter>,
    bands: [u8; QMF_SUBBANDS],
    ducker: [Ducker; 15],
}

impl Decorrelator {
    pub(super) fn new(index: usize) -> Self {
        let filter = *DECORRELATOR_CYCLE.get(index).expect("去相关器个数已验证");
        Self {
            filters: (0..QMF_SUBBANDS)
                .map(|sb| Filter::new(sb, filter))
                .collect(),
            // Part 1 表 197 的 15 带列与 Part 2 表 28 的同列相同。
            bands: AjocBands::new(15).expect("表 78").subband_bands(),
            ducker: [Ducker::default(); 15],
        }
    }

    pub(super) fn slot(&mut self, input: &Slot) -> Slot {
        // 伪代码 113 的 x 取瞬态抑制器的输入，即全通滤波后的信号。
        let mut output = [Complex::ZERO; QMF_SUBBANDS];
        for ((filter, &x), out) in self.filters.iter_mut().zip(input).zip(&mut output) {
            *out = filter.push(x);
        }
        let mut energy = [0.0; 15];
        for (sample, &b) in output.iter().zip(&self.bands) {
            *energy.get_mut(usize::from(b)).expect("15 带") +=
                sample.re * sample.re + sample.im * sample.im;
        }
        let mut gains = [0.0; 15];
        for ((out, d), e) in gains.iter_mut().zip(&mut self.ducker).zip(energy) {
            *out = d.gain(e);
        }
        for (out, &b) in output.iter_mut().zip(&self.bands) {
            *out = scaled(*out, *gains.get(usize::from(b)).expect("15 带"));
        }
        output
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn each_filter_preserves_impulse_energy_after_its_delay() {
        for sb in [0, 6, 7, 22, 23, 63] {
            for which in 0..3 {
                let mut filter = Filter::new(sb, which);
                let mut sum = 0.0;
                for k in 0..2048 {
                    let y = filter.push(Complex {
                        re: f64::from(k == 0),
                        im: 0.0,
                    });
                    if k < filter.delay {
                        assert_eq!(y, Complex::ZERO);
                    }
                    sum += y.re * y.re;
                }
                assert!((sum - 1.0).abs() < 1e-10);
            }
        }
    }
}
