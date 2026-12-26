//! 只读取已编译库的播放判定，与 targets.py 逐行比对。
#![forbid(unsafe_code)]
use macinencode_ac4_core::{AjocCoreLayout, AjocDownmix, AjocPlayback, PlaybackTarget::*};

fn main() {
    for n in [5, 7, 9, 11] {
        for objects in 0..=21 {
            for md_compat in 0..=7 {
                for aspx in [false, true] {
                    for lfe in [false, true] {
                        let profile = AjocPlayback {
                            downmix: AjocDownmix::Dynamic,
                            layout: AjocCoreLayout::new(n).unwrap(),
                            objects,
                            md_compat,
                            aspx,
                            lfe,
                        };
                        let mode = if aspx { "aspx" } else { "simple" };
                        print!("{n}/{objects}/{md_compat}/{mode}/{}", u8::from(lfe));
                        for target in [
                            Drp43Default,
                            Drp43Core,
                            Drp43Objects,
                            IclForgeCore,
                            IclForgeObjects,
                        ] {
                            print!("\t{}", profile.status(target));
                        }
                        println!();
                    }
                }
            }
        }
    }
}
