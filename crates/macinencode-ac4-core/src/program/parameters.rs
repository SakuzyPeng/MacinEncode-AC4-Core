//! 手动路数和自动选路共用的有限参数组。码率、布局、入口日程、OAMD 复用和 LFE 不在调参范围内。

use crate::ajoc_encoder::written_bands_for;
use crate::{
    AjocBandSelection, AjocBands, AjocConfig, AjocCoreLayout, AjocDataPoints, AjocParameterCoding,
    AjocQuantization, CoreAllocation, RateControl,
};

/// 开启自动调参时，`true` 表示保留显式设置，即使该值恰好等于默认值。
/// 传入的非默认值也会自动保留。未请求调参时，所有参数均保持不变。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ParameterLocks {
    pub bands: bool,
    pub sparse: bool,
    pub absent_objects: bool,
    pub quantization: bool,
    pub data_points: bool,
    pub decorrelators: bool,
    pub reduce_bands: bool,
    pub smoothing: bool,
    pub allocation: bool,
}

impl ParameterLocks {
    fn apply(self, requested: AjocConfig, trial: &mut AjocConfig) {
        let given = requested.parameters;
        let default = AjocParameterCoding::DENSE;
        let p = &mut trial.parameters;
        if self.bands || given.bands != default.bands {
            p.bands = given.bands;
        }
        if self.sparse || given.sparse != default.sparse {
            p.sparse = given.sparse;
        }
        if self.absent_objects || given.absent_objects != default.absent_objects {
            p.absent_objects = given.absent_objects;
        }
        if self.quantization || given.quantization != default.quantization {
            p.quantization = given.quantization;
        }
        if self.data_points || given.data_points != default.data_points {
            p.data_points = given.data_points;
        }
        if self.decorrelators || given.decorrelators != default.decorrelators {
            p.decorrelators = given.decorrelators;
        }
        if self.smoothing || given.smoothing != default.smoothing {
            p.smoothing = given.smoothing;
        }
        if self.reduce_bands || given.reduce_bands != default.reduce_bands {
            p.reduce_bands = given.reduce_bands;
        }
        if self.allocation || requested.allocation != CoreAllocation::Uniform {
            trial.allocation = requested.allocation;
        }
    }
}

fn band(count: usize) -> AjocBandSelection {
    AjocBands::new(count).expect("候选带数取自表 78").into()
}

/// 先保留原配置，再分别试省位、精度、时间分辨率和去相关。试编成本与组合数成正比。
pub(super) fn candidates(
    base: AjocConfig,
    layout: AjocCoreLayout,
    objects: usize,
    tuning: Option<ParameterLocks>,
) -> Vec<AjocConfig> {
    let mut out = vec![base];
    let Some(locks) = tuning else {
        return out;
    };
    let original_bands = written_bands_for(&base, objects, layout);
    let compact = AjocParameterCoding {
        sparse: true,
        absent_objects: true,
        reduce_bands: base.parameters.decorrelators == 0,
        ..base.parameters
    };
    let seven = AjocParameterCoding {
        bands: band(7),
        ..compact
    };
    let twelve = AjocParameterCoding {
        bands: band(12),
        ..compact
    };
    let allocation = if matches!(base.rate, RateControl::Constant(_)) {
        CoreAllocation::RefineWithFill
    } else {
        base.allocation
    };
    let mut add = |parameters| {
        let mut trial = AjocConfig {
            parameters,
            allocation,
            ..base
        };
        locks.apply(base, &mut trial);
        if trial.parameters.reduce_bands && trial.parameters.decorrelators != 0 {
            return;
        }
        // 旧 --bands auto 的结果取决于其余参数。不能因为改变稀疏等选项而绕开用户的选带策略。
        if base.parameters.bands == AjocBandSelection::Automatic
            && written_bands_for(&trial, objects, layout) != original_bands
        {
            return;
        }
        if !out.contains(&trial) {
            out.push(trial);
        }
    };
    for p in [compact, seven, twelve] {
        add(p);
    }
    add(AjocParameterCoding {
        quantization: AjocQuantization::Coarse,
        ..seven
    });
    for p in [seven, compact] {
        add(AjocParameterCoding {
            data_points: AjocDataPoints::Two,
            ..p
        });
    }
    add(AjocParameterCoding {
        smoothing: 3,
        ..twelve
    });
    add(AjocParameterCoding {
        decorrelators: 1,
        reduce_bands: false,
        ..seven
    });
    out
}
