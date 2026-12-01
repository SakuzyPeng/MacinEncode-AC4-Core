// ICLForge 对象 0 的本体和指定布局的扬声器 PCM，每帧依次输出各路 float32。
#include "ac4_object_render.hpp"
#include "iclforge/ac4/decoder/decoder.hpp"

#include <bit>
#include <cstdint>
#include <iostream>
#include <map>
#include <string>
#include <vector>

int main(int argc, char** argv) {
    using iclforge::ac4::DownmixTarget;
    const std::map<std::string, DownmixTarget> layouts{
        {"1.0", DownmixTarget::kMono}, {"2.0", DownmixTarget::kStereo},
        {"5.1", DownmixTarget::k5X}, {"7.1", DownmixTarget::k7X0},
        {"7.1.4", DownmixTarget::k7X4},
    };
    static_assert(std::endian::native == std::endian::little && sizeof(float) == 4);
    if (argc != 3 || !layouts.contains(argv[1])) return 1;
    const auto count = std::stoul(argv[2]);
    iclforge::ac4::Decoder decoder;
    iclforge::apps::Ac4ObjectRenderer renderer(layouts.at(argv[1]));
    std::size_t frames = 0;
    while (std::cin.peek() != std::char_traits<char>::eof()) {
        std::uint32_t size = 0;
        std::cin.read(reinterpret_cast<char*>(&size), sizeof(size));
        if (!std::cin || size == 0 || size > 16384) return 2;
        std::vector<std::byte> raw(size);
        std::cin.read(reinterpret_cast<char*>(raw.data()), size);
        if (!std::cin) return 3;
        auto result = decoder.decode(raw);
        if (!result || !result->has_value()) {
            std::cerr << frames << " " << decoder.refusal_reason() << "\n";
            return 4;
        }
        const auto& frame = result->value();
        if (frame.concealed || frame.sample_rate_hz != 48000 || frame.samples != 2048 ||
            frame.objects.empty() || frame.objects.size() != count || !frame.channels.empty()) return 5;
        for (std::size_t i = 0; i < count; ++i) {
            if (frame.objects[i].lfe != (i == 0) || frame.objects[i].samples.size() != 2048) return 6;
        }
        std::vector<std::vector<float>> speakers;
        renderer.render(frame, speakers);
        const auto write = [](const std::vector<float>& values) {
            std::cout.write(reinterpret_cast<const char*>(values.data()), values.size() * sizeof(float));
        };
        write(frame.objects.front().samples);
        for (const auto& speaker : speakers) {
            if (speaker.size() != 2048) return 7;
            write(speaker);
        }
        ++frames;
    }
    return frames && std::cout ? 0 : 8;
}
