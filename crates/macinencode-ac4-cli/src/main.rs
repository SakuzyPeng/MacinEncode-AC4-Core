//! 面向文件的 AC-4 编码入口。ADM 映射和聚类只在命令行程序中进行。
#![forbid(unsafe_code)]

mod adm;
mod ajoc;
mod five_one;
mod mono;
mod object;
mod outputs;
mod scene_file;
mod wav;

use std::ffi::OsString;
use std::process::ExitCode;

const HELP: &str = "\
macinencode — experimental AC-4 encoder, 48 kHz

  macinencode [adm] INPUT.adm.wav [--level 3|4] [--bitrate KBPS] -o OUTPUT
  macinencode ajoc [OPTIONS] SCENE.txt OUT_DIR [SCALE_FACTOR]
  macinencode object SCENE.txt OUT_DIR [SCALE_FACTOR]
  macinencode mono INPUT.wav OUT_DIR [--adaptive|--refine] [SCALE_FACTOR]
  macinencode five-one INPUT.wav OUT_DIR [SCALE_FACTOR]

ADM is the default. Level 3 allows 15 full-band signals and level 4 allows 20
(default). Active bed channels count towards the budget. Excess sources are
clustered automatically. LFE is separate. Positions use a point-source grid.
The default ADM rate is 1500 kbps. --level and --md-compat are independent.
With 18-20 objects or 11 core channels the standard minimum is md_compat 7.
DRP 4.3 renders that value silently. Reserved value 4 is experimental and
requires an explicit core or object playback mode in that player.
Output extensions: .m4a or .mp4 (MP4), .ac4 (sync frames).
Other modes also accept -o OUTPUT instead of OUT_DIR.
Use macinencode adm --help or macinencode ajoc --help for A-JOC options.";

fn run(args: impl Iterator<Item = OsString>) -> Result<String, String> {
    let mut args = args.peekable();
    let first = args.next().ok_or(HELP)?;
    let help = args.peek().is_some_and(|s| s == "-h" || s == "--help");
    match first.to_str() {
        Some("--version" | "-V") => Ok(format!("macinencode {}", env!("CARGO_PKG_VERSION"))),
        Some("--help" | "-h" | "help") => Ok(HELP.into()),
        Some("mono") if help => Ok(mono::USAGE.into()),
        Some("object") if help => Ok(object::USAGE.into()),
        Some("five-one") if help => Ok(five_one::USAGE.into()),
        Some("adm" | "ajoc") if help => Ok(format!("{HELP}\n\n{}", ajoc::USAGE)),
        Some("mono") => mono::run(args),
        Some("object") => object::run(args),
        Some("five-one") => five_one::run(args),
        Some("ajoc") => ajoc::run(args),
        Some("adm") => ajoc::encode_adm(args),
        _ => ajoc::encode_adm(std::iter::once(first).chain(args)),
    }
}

fn main() -> ExitCode {
    match run(std::env::args_os().skip(1)) {
        Ok(message) => {
            println!("{message}");
            ExitCode::SUCCESS
        }
        Err(message) => {
            eprintln!("macinencode: {message}");
            ExitCode::FAILURE
        }
    }
}
