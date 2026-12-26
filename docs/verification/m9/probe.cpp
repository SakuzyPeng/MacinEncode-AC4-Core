// M9：用 ICLForge 独立解析和解码。不链接编码器，不从编码器取得维度或列序。
// stdin 每帧为入口标志、四字节小端长度、raw_ac4_frame。额外 OAMD 子流可在样本中出现。
#include "iclforge/ac4/core/toc.hpp"
#include "iclforge/ac4/decoder/decoder.hpp"
#include <bit>
#include <cstdint>
#include <fstream>
#include <iomanip>
#include <iostream>
#include <memory>
#include <stdexcept>
#include <string>
#include <tuple>
#include <unordered_set>
#include <vector>

using namespace iclforge::ac4;
using Fields = std::vector<std::tuple<int, std::uint32_t, std::uint16_t, std::uint64_t, std::string>>;

DecoderConfig capture(Fields &fields) {
    DecoderConfig config;
    config.syntax = [&fields](const SyntaxRecord &r) {
        fields.emplace_back(r.substream, r.bit_offset, r.bits, r.value, r.name);
    };
    return config;
}

void parse(Decoder &decoder, const std::vector<std::byte> &data, size_t count) {
    const auto report = decoder.parse(data);
    if (!report || report->substreams.size() != count)
        throw std::runtime_error("substreams");
    for (const auto &sub : report->substreams) {
        if (sub.refused)
            throw std::runtime_error("substream " + std::to_string(sub.index) +
                                     " refused: " + std::string(sub.refused_reason));
    }
}

void decode(Decoder &decoder, const std::vector<std::byte> &raw, int expected, bool lfe,
            std::ofstream &pcm, char mode) {
    const auto result = decoder.decode(raw);
    if (!result || !result->has_value())
        throw std::runtime_error("decoder: " + std::string(decoder.refusal_reason()));
    const auto &frame = result->value();
    if (frame.concealed || frame.sample_rate_hz != 48000 || frame.samples != 2048 ||
        frame.objects.size() != static_cast<size_t>(expected + lfe))
        throw std::runtime_error("decoded shape");
    for (size_t i = 0; i < frame.objects.size(); ++i) {
        const auto &o = frame.objects[i];
        if (o.samples.size() != frame.samples || o.lfe != (lfe && i == 0))
            throw std::runtime_error("incorrect samples or LFE position");
        pcm.write(reinterpret_cast<const char *>(o.samples.data()), o.samples.size() * sizeof(float));
        for (const auto &u : o.updates) {
            const auto &p = u.properties;
            std::cout << mode << ' ' << i << ' ' << u.sample << ' ' << u.ramp_samples << ' '
                      << p.gain_db << ' ' << p.position[0] << ' ' << p.position[1] << ' '
                      << p.position[2] << '\n';
        }
    }
}

int main(int argc, char **argv) {
    static_assert(std::endian::native == std::endian::little && sizeof(float) == 4);
    if (argc > 2)
        return 2;
    std::ios::sync_with_stdio(false);
    std::cout << std::setprecision(12);
    const std::unordered_set<std::string> selected{"b_some_signals_inactive",
                                                   "var_codec_mode",
                                                   "var_coding_config",
                                                   "b_compand_on",
                                                   "sync_flag",
                                                   "b_enable_mdct_stereo_proc",
                                                   "spec_frontend",
                                                   "max_sfb",
                                                   "reference_scale_factor",
                                                   "b_snf_data_exists",
                                                   "aspx_start_freq",
                                                   "aspx_interpolation",
                                                   "aspx_xover_subband_offset",
                                                   "aspx_int_class",
                                                   "aspx_balance",
                                                   "b_dmx_timing",
                                                   "b_oamd_extension_present",
                                                   "b_umx_timing"};
    Fields continuous, restarted;
    Decoder linear(capture(continuous));
    std::unique_ptr<Decoder> seek;
    DecoderConfig config;
    config.decoding = DecodingMode::kCore;
    Decoder core(config), full;
    std::ofstream dmx, umx;
    if (argc == 2) {
        dmx.open(std::string(argv[1]) + ".core", std::ios::binary);
        umx.open(std::string(argv[1]) + ".objects", std::ios::binary);
        if (!dmx || !umx)
            return 3;
    }
    unsigned frame = 0;
    try {
        while (std::cin.peek() != EOF) {
            const int requested = std::cin.get();
            std::uint32_t length = 0;
            if (!std::cin.read(reinterpret_cast<char *>(&length), 4) || length == 0 || length > 16384)
                throw std::runtime_error("bad length");
            std::vector<std::byte> raw(length);
            if (!std::cin.read(reinterpret_cast<char *>(raw.data()), length))
                throw std::runtime_error("short packet");
            const auto index = parse_raw_frame(raw);
            if (!index)
                throw std::runtime_error("TOC refused");
            const auto &toc = index->toc;
            const auto &info = toc.substream_groups.at(0).substreams.at(0).ajoc.value();
            const int sub = info.substream_index.value_or(0);
            const bool entry = toc.b_iframe_global;
            // 2 表示外部样本，只读 TOC 的入口。自产流必须同时检查 stss。
            if ((requested != 2 && requested != int(entry)) || info.b_iframe.at(0) != entry ||
                info.b_static_dmx || toc.frame_rate_index != 13 || toc.sample_rate_hz != 48000 ||
                toc.n_presentations != 1 || !index->substreams.at(sub).is_audio)
                throw std::runtime_error("unexpected topology or access point");
            if (entry)
                seek = std::make_unique<Decoder>(capture(restarted));
            if (!seek)
                throw std::runtime_error("no entry");
            continuous.clear();
            restarted.clear();
            parse(linear, raw, index->substreams.size());
            parse(*seek, raw, index->substreams.size());
            if (continuous.empty() || continuous != restarted)
                throw std::runtime_error("cold syntax differs");
            std::cout << "H " << frame << ' ' << entry << ' ' << info.b_lfe << ' '
                      << info.n_fullband_dmx_signals << ' ' << info.n_fullband_upmix_signals << ' '
                      << toc.presentations_v1.at(0).md_compat.value() << ' ' << index->substreams.size()
                      << ' ' << sub << '\n';
            for (const auto &[s, relative, width, value, name] : continuous) {
                if (s != sub || !selected.contains(name))
                    continue;
                const auto offset = index->substreams.at(sub).offset * 8 + relative;
                std::cout << "F " << offset << ' ' << width << ' ' << value << ' ' << name << '\n';
            }
            if (argc == 2) {
                decode(core, raw, info.n_fullband_dmx_signals, info.b_lfe, dmx, 'C');
                decode(full, raw, info.n_fullband_upmix_signals, info.b_lfe, umx, 'U');
            }
            ++frame;
        }
    } catch (const std::exception &error) {
        std::cerr << "frame " << frame << ": " << error.what() << '\n';
        return 1;
    }
    dmx.flush();
    umx.flush();
    return frame && std::cout && (argc != 2 || (dmx && umx)) ? 0 : 2;
}
