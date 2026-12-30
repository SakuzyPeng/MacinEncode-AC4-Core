# MacinEncode-AC4-Core

English | [中文](README.md)

Experimental AC-4 object audio encoding core · Rust 2024 · MSRV 1.98 · `unsafe` forbidden

## What is this?

AC-4 is Dolby's next-generation audio codec with support for object-based immersive audio. MacinEncode-AC4-Core encodes 48 kHz PCM and object metadata into AC-4 bitstreams, written both as sync frames (`.ac4`) and as MP4. The goal is output that independent reference decoders can read and reconstruct correctly.

The main path is A-JOC object coding: 1–20 full-band objects plus an optional LFE are downmixed to a dynamic core of 5, 7, 9 or 11 channels, and the decoder recovers the individual objects.

> This is a research project. It implements a restricted subset of AC-4, its public API is not stable, and it is not a certified encoder. Quantization loss can be clearly audible at low bit rates. Read the [known limitations](#known-limitations) before relying on the output for playback.

This project does **not** handle object clustering, loudness management, final rendering or Dolby product certification.

This is an independent open-source implementation and is not affiliated with, sponsored by, or endorsed by Dolby Laboratories. Dolby, Dolby Atmos and AC-4 are trademarks of their respective owners and are referenced only to describe compatibility.

## Features

- **A-JOC object coding**: 1–20 full-band objects, dynamic cores of 5, 7, 9 or 11 channels, SIMPLE or a minimal A-SPX, optional independent LFE
- **Rate control**: fixed quantization, or constant bit rate up to 1500 kbps with optional use of leftover frame bytes to refine the core
- **Parameter tools**: band counts, sparse matrices, absent objects, coarse quantization, two data points, decorrelators, band reduction, temporal smoothing, time-differential coding and OAMD reuse
- **Whole-program selection and tuning**: picks the core width and parameters for a program from a built-in quality estimate, with no external decoder at run time
- **Playback targets**: rejects configurations that measured players cannot render audibly
- **Other subsets**: mono, 1–2 directly coded objects, channel-based 5.1, and A-JOC over a static 5.0 core
- **Two containers**: `ac4_syncframe` with CRC, and unfragmented MP4 with `dac4`, an edit list and a sync sample table
- **Bit-exact output**: the same input and settings give the same bytes however the PCM is split, checked on macOS arm64 and Linux x86_64
- **Explicit rejection**: unrepresentable metadata, frames over budget and incompatible options return structured errors, and the example programs leave no partial files
- **Spec traceability**: specification-derived logic cites `TS103190-1:v1.4.1:<clause>` or the matching clause of Part 2 or TS 103 448

## Quick Start

Download a package from a successful [Build](https://github.com/SakuzyPeng/MacinEncode-AC4-Core/actions/workflows/build.yml) run. Packages include four ready-to-use encoders for macOS, Windows and Linux on arm64 and x86_64. See the [CLI guide](docs/CLI_USAGE.md#准备) for setup.

Building from source requires Rust 1.98 ([install](https://rustup.rs/)). The version is pinned in `rust-toolchain.toml`.

### Build & Test

The default build needs no specification files. It covers frame syntax, both containers and the MDCT:

```bash
cargo build --locked --workspace
cargo test --locked --workspace
```

### Generate the specification tables

Building the encoders from source requires tables generated from the ETSI specifications. Git ignores the specifications and generated source files. Packages contain only compiled programs and accompanying documentation. The generator needs Python 3.9 or later and pypdf.

```bash
python3 -m pip install pypdf
```

```bash
python3 -c 'import json; [print(d["file"], d["url"]) for d in json.load(open("spec/MANIFEST.json"))["documents"]]' |
  while read -r file url; do curl -fL -o "spec/$file" "$url"; done
```

```bash
python3 tools/gen_spec_tables.py --tables all
```

The generator checks the size and SHA-256 of every file against `spec/MANIFEST.json`. If you only need some of the features, you can [generate a subset](docs/DEVELOPMENT.md#规范码表).

### Encode a first scene

Take a few 48 kHz mono WAV files with the same number of samples, and write a `scene.txt` next to them:

```text
object vocal.wav                 # front centre
position 0 1 0

object guitar.wav                # jumps from front left to front right
position -1 1 0
gain -3
event 18944 0 position 1 1 0
```

Coordinates lie in `[-1, 1]` with X pointing right, Y forward and Z up. Events use integer sample positions. With a prebuilt package, add the directory containing the executables to `PATH`, create an empty `out` directory and run `ajoc_encode --core-channels 7 --cbr 256 scene.txt out`.

To build from source and encode the same scene with a seven-channel dynamic core at 256 kbps, run the following commands.

```bash
export MACINENCODE_SPEC_TABLES="$(cd "${CARGO_TARGET_DIR:-target}/spec-tables" && pwd)"
cargo build --locked --release --all-features --examples
```

```bash
mkdir -p out
"${CARGO_TARGET_DIR:-target}/release/examples/ajoc_encode" --core-channels 7 --cbr 256 scene.txt out
```

This writes `scene.ac4` and `scene.mp4` to `out/`.

## Basic Usage

The encoders are currently exposed as example programs. There is no separate command-line tool yet. See the [CLI guide](docs/CLI_USAGE.md) for every option. The commands below assume that the `release/examples` directory is on your `PATH`. The programs never overwrite files, so each command uses its own output directory.

| Example | Input | Output |
| --- | --- | --- |
| `ajoc_encode` | Scene with 1–20 objects, optional LFE | A-JOC object stream |
| `object_encode` | Scene with 1–2 objects | Directly coded object stream |
| `five_one_encode` | Six-channel WAV | Channel-based 5.1 stream |
| `mono_encode` | Mono WAV | Mono stream |

**Let the encoder choose the core width.** It protects the worst object, then picks the width with the highest average predicted SNR:

```bash
mkdir -p out/quality
ajoc_encode --core-channels quality --cbr 256 --auto-tune scene.txt out/quality
```

**Restrict the playback target** to configurations measured as audible in the default mode of Dolby Reference Player:

```bash
mkdir -p out/drp
ajoc_encode --core-channels balanced --cbr 768 --playback drp-default scene.txt out/drp
```

**Use it as a library** with the `spec-tables` and `ajoc-tables` features enabled:

```rust
use macinencode_ac4_core::{
    AjocCoreLayout, AjocDownmix, AjocEncoder, AjocParameterCoding, ConstantBitRate, CoreAllocation,
    EditWindow, Error, Event, FrameDependency, GainRamps, AjocConfig, MdCompat, ObjectMetadata,
    RateControl, RoomPosition, Timeline, write_dynamic_ajoc_mp4,
};

/// Encodes two 48 kHz mono signals as a 256 kbps MP4 with a seven-channel dynamic core.
fn encode(vocal: &[f32], guitar: &[f32]) -> Result<Vec<u8>, Error> {
    let at = |x, y, z| RoomPosition { x, y, z };
    let objects = [
        ObjectMetadata {
            position: Timeline::fixed(at(0.0, 1.0, 0.0)),
            gain_db: Timeline::fixed(0.0),
        },
        ObjectMetadata {
            // Jumps from front left to front right at sample 18944.
            position: Timeline {
                initial: at(-1.0, 1.0, 0.0),
                events: vec![Event {
                    sample: 18_944,
                    duration: 0,
                    target: at(1.0, 1.0, 0.0),
                }],
            },
            gain_db: Timeline::fixed(-3.0),
        },
    ];
    let rate = RateControl::Constant(ConstantBitRate::new(256_000)?);
    let config = AjocConfig {
        downmix: AjocDownmix::Dynamic,
        aspx: false,
        lfe: false,
        scale_factor: 160,
        frame_limit_bytes: 16_384,
        gain_ramps: GainRamps::Reject,
        rate,
        allocation: CoreAllocation::Uniform,
        parameters: AjocParameterCoding::DENSE,
        dependency: FrameDependency::NONE,
        md_compat: MdCompat::Minimum,
    };
    let mut encoder = AjocEncoder::<7>::new(config, &objects)?;
    // PCM may be pushed in chunks of any length. The bitstream does not depend on the split.
    let mut frames = encoder.push(&[vocal, guitar])?;
    let record = encoder.finish_into(&mut frames)?;
    let edit = EditWindow {
        delay: record.delay,
        samples: record.input_samples,
    };
    write_dynamic_ajoc_mp4(
        &frames,
        edit,
        AjocCoreLayout::Seven,
        objects.len(),
        false,
        rate,
    )
}
```

The crate is not published on crates.io.

## Data Flow

```text
Object PCM + metadata timeline (optional: upstream clustering)
    → program analysis and core selection (optional)
    → core downmix using the panner
    → MDCT → scale factors and rate allocation → ASF coding (optional A-SPX)
    → QMF second moments → dry / wet parameter estimation → A-JOC coding
    → event scheduling → core and upmix OAMD
    → raw_ac4_frame (TOC, presentation, substreams)
    → sync frames / MP4
```

Module responsibilities, the time model and dependency boundaries are described in the [architecture document](docs/ARCHITECTURE.md).

## Status

| Milestone | Status | Summary |
| --- | --- | --- |
| Mono | ✅ Accepted | ASF long frames in both containers, 11 standard signals pass in DRP and Librempeg |
| Directly coded objects | ✅ Accepted (restricted) | 1–2 objects with OAMD |
| Channel-based 5.1 | ✅ Accepted (restricted) | All five full-band channels pass, boundary frames near the LFE limit are judged separately |
| Static-core A-JOC | ✅ Checked by decoding (restricted) | 1–15 objects over a static 5.0 core, kept as a regression baseline |
| Dynamic core and A-SPX | ✅ Checked by decoding (restricted) | Five-channel dynamic downmix and minimal long-frame A-SPX |
| Independent LFE | ✅ Accepted | One LFE alongside the dynamic core |
| Constant bit rate | ✅ Accepted | Per-frame budgets, a uniform offset and `fill_area` |
| Parameter side rate | ✅ Accepted | Band counts, sparse and absent rows, entry interval, time differences, OAMD reuse |
| Parameter tools, 20 objects | ✅ Accepted (playback limits) | Coarse quantization, two data points, decorrelators, band reduction, smoothing, refinement |
| Wider cores, program selection | ✅ Accepted (playback limits) | 5, 7, 9 and 11 channels, adaptive routing, built-in scoring, selection and tuning |

"Accepted" means that a milestone met the conditions set in its decision record, not that it covers the whole specification. Results, records and open questions are in the [roadmap](docs/ROADMAP.md).

## Known Limitations

- **Distortion at low bit rates.** Among the configurations selected in the program selection acceptance runs, the worst single object measured only 0.479 dB SNR, with 15 objects at 128 kbps. Scenes with 18 and 20 objects exceed the budget at 128 kbps even with tuning, and encoding fails.
- **Level 7 is silent.** Eleven-channel cores and scenes with 18–20 objects must be signalled as `md_compat = 7`. Dolby Reference Player 4.3.0.19350 with 5.1 output was silent for them in all three modes tested. `--playback` excludes these configurations.
- **Crosstalk with few bands.** With 7 parameter bands, crowded objects on one plane still leak into each other, and a wider core does not necessarily help.
- **Restricted input.** Only 48 kHz is accepted. Positions can only jump, gain ramps follow a chosen step convention, and object size and diffuse are not supported. Beds must be converted to objects upstream.
- **No perceptual model.** Quantization and selection use signal-domain metrics, which do not describe audible quality.

The full list is in the [roadmap](docs/ROADMAP.md#已知限制).

## Scope and Design Principles

1. Object clustering belongs upstream. The encoder handles downmixing, parameter estimation and bitstream writing. Scenes over budget are rejected, never merged automatically.
2. The project defines its own input types, PCM form and integer-sample timeline. It does not borrow a decoder's views.
3. Timing uses integer samples. Delay is reported with the result, and verification aligns on known values instead of searching by cross-correlation.
4. Every subset is verified by independent decoders or mathematical evidence. An encode-decode round trip through related code does not prove correctness.
5. Specification clauses, engineering choices and open questions are labelled as such.
6. The repository contains no specification files, derived tables, proprietary binaries, customer media or generated audio.

The target budgets follow common A-JOC main-program configurations: 15 full-band signals plus an optional LFE for L3, and 20 plus an optional LFE for L4. Full-band bed channels count towards the budget. These are product budgets, checked separately from the `md_compat` level.

## Documentation

The detailed documents are in Chinese.

| Document | Contents |
| --- | --- |
| [CLI guide](docs/CLI_USAGE.md) | Options, scene format and examples for every program |
| [Architecture](docs/ARCHITECTURE.md) | Boundaries, modules, time model, determinism and error handling |
| [Roadmap](docs/ROADMAP.md) | Milestone results, known limitations and open questions |
| [Verification](docs/VERIFICATION.md) | Verification levels, reference tools and an index of records |
| [Development](docs/DEVELOPMENT.md) | Specification tables, tests, CI and commit conventions |
| [Decision records](docs/decisions/) | 24 ADRs with the syntax basis, trade-offs and acceptance conditions of each subset |

## Related Projects

| Project | Relationship |
| --- | --- |
| [MacinCluster Audio Core](https://github.com/SakuzyPeng/MacinCluster-Audio-Core) | Optional upstream. It merges dozens of objects into a given budget and can bring large scenes within this encoder's 20-object limit. The projects share no code dependency and there is no ready-made converter yet. Its [codec integration notes](https://github.com/SakuzyPeng/MacinCluster-Audio-Core/blob/main/docs/CODEC_INTEGRATION.md) cover the constraints |
| [MacinDecode-AC4-Core](https://github.com/SakuzyPeng/MacinDecode-AC4-Core) | Independent AC-4 decoding core, used for cross-checks. There is no source, Git path or crate dependency, and the two roadmaps are separate |

## License

[MIT](LICENSE). The license does not cover the ETSI specifications. Obtain them from ETSI and follow their terms.
