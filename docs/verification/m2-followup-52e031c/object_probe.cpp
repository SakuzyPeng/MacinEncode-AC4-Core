// ICLForge 5b4d9cd。生成直接对象的 LFE 参照，或从解码对象接口读回空间属性。
#include "iclforge/ac4/decoder/decoder.hpp"
#include "iclforge/ac4/encoder/encoder.hpp"

#include <cstdint>
#include <cstdlib>
#include <fstream>
#include <iomanip>
#include <iostream>
#include <span>
#include <string_view>
#include <vector>

using namespace iclforge::ac4;

float marker(int index, int period) {
    const int distance = std::abs(index % period - period / 2);
    return static_cast<float>(4 * distance - period) / static_cast<float>(8 * period);
}

int encode(std::string_view mode, const char* path) {
    if (mode != "mono" && mode != "full" && mode != "low" && mode != "both") return 1;
    const bool with_lfe = mode != "mono";
    ObjectsConfig group;
    group.coding = ObjectCoding::kDirect;
    ObjectConfig full;
    full.properties.position = {0.5, 0.0, 0.0};
    group.objects.push_back(full);
    if (with_lfe) {
        ObjectConfig low;
        low.lfe = true;
        group.objects.push_back(low);
    }
    SubstreamConfig stream;
    stream.objects = group;
    stream.codec_mode = CodecMode::kSimple;
    EncoderConfig config;
    config.channels = with_lfe ? 2 : 1;
    config.sample_rate_hz = 48000;
    config.frame_rate_index = 13;
    config.iframe_interval = 1;
    config.bitrate_kbps = 384;
    config.dialnorm_db = -31;
    config.experimental.objects = true;
    config.substreams = {stream};
    auto encoder = Encoder::create(config);
    if (!encoder) {
        std::cerr << Encoder::refusal_reason(config) << '\n';
        return 2;
    }
    std::vector<float> centre(12 * 2048), lfe(centre.size());
    for (int i = 0; i < static_cast<int>(centre.size()); ++i) {
        centre[i] = mode == "low" ? 0.0F : marker(i, 64);
        lfe[i] = mode == "full" ? 0.0F : marker(i, 512);
    }
    std::vector<std::span<const float>> channels{centre};
    if (with_lfe) channels.emplace_back(lfe);
    auto first = encoder->encode(channels);
    auto tail = encoder->flush();
    if (!first || !tail) return 3;
    std::ofstream file(path, std::ios::binary);
    for (const auto* batch : {&*first, &*tail}) {
        for (const auto& frame : *batch) {
            if (!frame.iframe || frame.samples != 2048) return 4;
            auto wrapped = sync_frame(frame.raw_ac4_frame, true);
            file.write(reinterpret_cast<const char*>(wrapped.data()), wrapped.size());
        }
    }
    file.close();
    return file ? 0 : 5;
}

int inspect(const char* packet_file) {
    std::ifstream in(packet_file, std::ios::binary);
    if (!in) return 6;
    Decoder decoder;
    std::cout << std::setprecision(16);
    while (in.peek() != EOF) {
        std::uint32_t size = 0;
        if (!in.read(reinterpret_cast<char*>(&size), 4) || size == 0 || size > 16384) return 7;
        std::vector<std::byte> raw(size);
        if (!in.read(reinterpret_cast<char*>(raw.data()), size)) return 7;
        auto frame = decoder.decode(raw);
        if (!frame || !*frame || (*frame)->concealed || (*frame)->objects.size() != 2) return 8;
        const auto& obj = (*frame)->objects.front();
        for (const auto& update : obj.updates) {
            const auto& width = update.properties.width;
            std::cout << (obj.speaker ? static_cast<int>(*obj.speaker) : -1) << ' '
                      << width[0] << ' ' << width[1] << ' ' << width[2] << '\n';
        }
    }
    return 0;
}

int main(int argc, char** argv) {
    if (argc != 3) return 1;
    const std::string_view mode(argv[1]);
    return mode == "inspect" ? inspect(argv[2]) : encode(mode, argv[2]);
}
