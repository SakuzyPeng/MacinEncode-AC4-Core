// 从 SIMPLE 动态核心的 audio_data 读出 Ls 的实传 ASF 比例因子与量化整数。
#include "decoder/syntax/channel_elements.hpp"
#include <array>
#include <cstddef>
#include <cstdint>
#include <iostream>
#include <vector>

int main() {
    using namespace iclforge::ac4::detail;
    SubstreamContext ctx;
    ctx.b_iframe = true;
    ctx.coding = AudioCoding::kAjoc;
    ctx.ch_mode = -1;
    ctx.n_fullband_dmx = ctx.n_fullband_umx = 5;
    while (std::cin.peek() != EOF) {
        // 2 字节大端长度，随后是已去除 audio_size 的 audio_data。
        std::array<unsigned char, 2> header{};
        if (!std::cin.read(reinterpret_cast<char*>(header.data()), header.size())) return 1;
        const auto size = header[0] * 256 + header[1];
        if (size == 0 || size > 8192) return 2;
        std::vector<std::byte> payload(size);
        if (!std::cin.read(reinterpret_cast<char*>(payload.data()), size)) return 3;
        std::uint32_t ls_end = 0;
        auto trace = [&](const iclforge::base::SyntaxRecord& field) {
            if (!ls_end && field.name == "b_snf_data_exists") ls_end = field.bit_offset + field.bits;
        };
        iclforge::BitReader reader(payload, 0, trace);
        // TS103190-2:v1.3.1:6.2.3.4、6.2.4.4。活动掩码开关之后是五路 var_channel_element。
        if (reader.read_bit() != 0) return 4;
        ChannelElementState state;
        ChannelElement element;
        const auto parsed = parse_var_channel_element(reader, ctx, 5, false, state, element);
        if (!parsed || element.codec_mode != codec_mode::kSimple || element.tracks.size() != 5) return 5;
        const auto& ls = element.tracks.front().data;
        if (ls.quant_spec.size() > 2048 || ls.b_snf_data_exists || !ls_end) return 6;
        bool first = true;
        for (int b = 0; b < ls.max_sfb[0]; ++b) {
            if (!ls.scale_factor_present[0][b]) continue;
            // TS103190-1:v1.4.1:5.1.3.2。本子集各带的差分为零，码本序号为 60。
            if (!first && ls.dpcm_sf[0][b] != 60) return 7;
            first = false;
        }
        std::cout << ls.reference_scale_factor << ' ' << ls_end;
        for (auto line : ls.quant_spec) std::cout << ' ' << line;
        std::cout << '\n';
    }
    return std::cout ? 0 : 8;
}
