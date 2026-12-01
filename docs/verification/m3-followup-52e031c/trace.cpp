// 用 ICLForge 读静态核心的 TOC、ASF、A-JOC 和上混 OAMD 边界。偏移相对音频子流，以位计。
#include "iclforge/ac4/core/toc.hpp"
#include "iclforge/ac4/decoder/decoder.hpp"
#include <cstdint>
#include <iostream>
#include <vector>

using namespace iclforge::ac4;

int main() {
    DecoderConfig config;
    config.syntax = [](const SyntaxRecord& r) {
        if (r.substream != 0) return;
        if (r.name == "ajoc_num_decorr" || r.name == "b_dmx_de_cfg" || r.name == "b_umx_timing" ||
            r.name == "num_obj_info_blocks" || r.name == "add_table_data" ||
            r.name == "b_long_frame" || r.name == "b_snf_data_exists") {
            std::cout << r.name << ' ' << r.bit_offset << ' ' << r.bits << ' ' << r.value << '\n';
        }
    };
    Decoder decoder(config);
    while (std::cin.peek() != EOF) {
        std::uint32_t size = 0;
        if (!std::cin.read(reinterpret_cast<char*>(&size), 4) || !size || size > 16384) return 1;
        std::vector<std::byte> raw(size);
        if (!std::cin.read(reinterpret_cast<char*>(raw.data()), size)) return 1;
        const auto parsed = parse_raw_frame(raw);
        if (!parsed || parsed->substreams.size() != 2 || parsed->toc.substream_groups.size() != 1) return 2;
        const auto& group = parsed->toc.substream_groups.front();
        if (group.b_channel_coded || group.oamd || group.substreams.size() != 1) return 2;
        const auto& a = group.substreams.front().ajoc;
        if (!a || !a->b_static_dmx || a->b_lfe || a->n_fullband_dmx_signals != 5 ||
            !a->oamd_common_data || a->substream_index != 0 || a->b_iframe.size() != 1 ||
            a->b_iframe.front() != parsed->toc.b_iframe_global) return 2;
        const auto& sub = parsed->substreams.front();
        if (!sub.is_audio || !sub.audio_size) return 2;
        std::cout << "frame " << parsed->toc.sequence_counter << ' ' << parsed->toc.b_iframe_global
                  << ' ' << a->n_fullband_upmix_signals << ' ' << sub.offset << ' ' << sub.size
                  << ' ' << *sub.audio_size << '\n';
        const auto report = decoder.parse(raw);
        if (!report || report->substreams.size() != 2) return 3;
        for (const auto& s : report->substreams) {
            if (s.refused) {
                std::cerr << s.refused_reason << '\n';
                return 3;
            }
        }
    }
    return std::cout ? 0 : 4;
}
