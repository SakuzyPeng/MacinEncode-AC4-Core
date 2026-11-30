#include "iclforge/ac4/core/toc.hpp"
#include "iclforge/ac4/decoder/decoder.hpp"
#include <algorithm>
#include <cstdint>
#include <iostream>
#include <memory>
#include <stdexcept>
#include <string>
#include <tuple>
#include <vector>

using namespace iclforge::ac4;
using Field = std::tuple<int, std::uint32_t, std::uint16_t, std::uint64_t, std::string>;
using Fields = std::vector<Field>;

DecoderConfig capture(Fields& values) {
    DecoderConfig config;
    config.syntax = [&values](const SyntaxRecord& r) {
        values.emplace_back(r.substream, r.bit_offset, r.bits, r.value, r.name);
    };
    return config;
}

void read_frame(Decoder& decoder, const std::vector<std::byte>& data) {
    const auto report = decoder.parse(data);
    if (!report) throw std::runtime_error("frame syntax refused");
    if (report->substreams.size() != 2) throw std::runtime_error("substream count");
    for (const auto& sub : report->substreams) {
        if (sub.refused) throw std::runtime_error("substream " + std::to_string(sub.index) +
                                                 " refused: " + std::string(sub.refused_reason));
    }
}

int main() {
    std::ios::sync_with_stdio(false);
    const std::vector<std::string> wanted{
        "b_some_signals_inactive", "var_codec_mode", "max_sfb", "reference_scale_factor",
        "b_dmx_timing", "b_oamd_extension_present", "b_umx_timing", "num_obj_info_blocks",
        "b_object_not_active", "b_basic_info_reuse", "b_default_basic_info_md",
        "b_render_info_reuse", "b_obj_trim_disable", "b_ext_prec_pos", "b_add_table_data",
        "b_headphone", "add_table_data_size_minus1"
    };
    Fields continuous, restarted;
    Decoder linear(capture(continuous));
    std::unique_ptr<Decoder> seek;
    unsigned i = 0;
    try {
        while (std::cin.peek() != EOF) {
            const int entry = std::cin.get();
            std::uint32_t length = 0;
            std::cin.read(reinterpret_cast<char*>(&length), 4);
            if (!std::cin || !length || length > 16384 || (entry != 0 && entry != 1))
                throw std::runtime_error("invalid packet envelope");
            std::vector<std::byte> bytes(length);
            if (!std::cin.read(reinterpret_cast<char*>(bytes.data()), length))
                throw std::runtime_error("truncated packet");
            const auto index = parse_raw_frame(bytes);
            if (!index) throw std::runtime_error("TOC refused");
            const auto& toc = index->toc;
            const auto& audio = toc.substream_groups.at(0).substreams.at(0).ajoc.value();
            if (toc.b_iframe_global != static_cast<bool>(entry) ||
                audio.b_iframe.at(0) != static_cast<bool>(entry) ||
                audio.b_static_dmx || audio.n_fullband_dmx_signals != 5)
                throw std::runtime_error("TOC differs from sample table or scene");
            if (entry) seek = std::make_unique<Decoder>(capture(restarted));
            if (!seek) throw std::runtime_error("missing initial access point");
            continuous.clear();
            restarted.clear();
            read_frame(linear, bytes);
            read_frame(*seek, bytes);
            if (continuous.empty() || continuous != restarted)
                throw std::runtime_error("fresh and continuous syntax differ");
            std::cout << "H " << i << ' ' << entry << ' ' << audio.b_lfe << ' '
                      << audio.n_fullband_dmx_signals << ' ' << audio.n_fullband_upmix_signals
                      << ' ' << continuous.size() << '\n';
            for (const auto& [sub, relative, width, value, name] : continuous) {
                if (sub != 0 || std::find(wanted.begin(), wanted.end(), name) == wanted.end())
                    continue;
                const auto offset = index->substreams.at(sub).offset * 8 + relative;
                std::cout << "F " << offset << ' ' << width << ' ' << value << ' ' << name << '\n';
            }
            ++i;
        }
    } catch (const std::exception& error) {
        std::cerr << "frame " << i << ": " << error.what() << '\n';
        return 1;
    }
    return i && std::cout ? 0 : 2;
}
