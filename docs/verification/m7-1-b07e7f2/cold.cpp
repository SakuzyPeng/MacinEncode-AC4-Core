// 对每个 stss 入口重建两台解码器，比较试验流与相同核心的显式稠密对照。
#include "iclforge/ac4/decoder/decoder.hpp"
#include <cstdint>
#include <cstring>
#include <iostream>
#include <memory>
#include <stdexcept>
#include <tuple>
#include <vector>

using namespace iclforge::ac4;

auto fields(const ObjectProperties &p) {
    return std::tie(p.active, p.gain_db, p.priority, p.position, p.zone_mask, p.enable_elevation, p.snap,
                    p.width, p.screen_factor, p.depth_exponent, p.distance, p.divergence, p.trim_disabled,
                    p.headphone_render_mode, p.head_track_disabled);
}

void metadata(const DecodedObject &a, const DecodedObject &b, bool entry = false) {
    // 解码器在输出延迟后应用本入口的采样 0 块。此前连续解码报告的属性属于入口之前。
    size_t first = 0;
    if (entry) {
        if (b.updates.empty())
            throw std::runtime_error("missing absolute entry metadata");
        while (first < a.updates.size() && a.updates[first].sample < b.updates.front().sample)
            ++first;
    }
    if (std::tie(a.kind, a.speaker, a.lfe) != std::tie(b.kind, b.speaker, b.lfe) ||
        (!entry && fields(a.properties) != fields(b.properties)) ||
        a.updates.size() - first != b.updates.size())
        throw std::runtime_error("object properties at frame start");
    for (size_t i = 0; i < b.updates.size(); ++i) {
        const auto &u = a.updates[first + i];
        const auto &v = b.updates[i];
        if (u.sample != v.sample || u.ramp_samples != v.ramp_samples ||
            fields(u.properties) != fields(v.properties))
            throw std::runtime_error("object metadata update");
    }
}

// M7-2 的绝对对照在省块处重发已生效的整组属性。按序核对全部真实更新，
// 对照侧额外的更新只可在上一斜坡结束后以零时长重发同一属性。
void metadata_with_resends(const DecodedObject &actual, const DecodedObject &reference,
                           std::uint64_t frame_start, std::uint64_t &settled) {
    if (std::tie(actual.kind, actual.speaker, actual.lfe) !=
        std::tie(reference.kind, reference.speaker, reference.lfe) ||
        fields(actual.properties) != fields(reference.properties))
        throw std::runtime_error("absolute reference initial properties");
    const ObjectProperties *previous = &reference.properties;
    auto next = actual.updates.begin();
    for (const auto &update : reference.updates) {
        const auto sample = frame_start + update.sample;
        if (next != actual.updates.end() && next->sample == update.sample &&
            next->ramp_samples == update.ramp_samples &&
            fields(next->properties) == fields(update.properties)) {
            ++next;
        } else if (update.ramp_samples || sample < settled || fields(*previous) != fields(update.properties)) {
            throw std::runtime_error("absolute reference changes trajectory");
        }
        settled = sample + update.ramp_samples;
        previous = &update.properties;
    }
    if (next != actual.updates.end())
        throw std::runtime_error("missing absolute reference update");
}

std::vector<std::byte> packet() {
    std::uint32_t n = 0;
    if (!std::cin.read(reinterpret_cast<char *>(&n), sizeof(n)) || !n || n > 16384)
        throw std::runtime_error("packet length");
    std::vector<std::byte> data(n);
    if (!std::cin.read(reinterpret_cast<char *>(data.data()), n))
        throw std::runtime_error("short packet");
    return data;
}

DecodedFrame decode(Decoder &decoder, const std::vector<std::byte> &raw, int objects) {
    auto frame = decoder.decode(raw);
    if (!frame || !frame->has_value())
        throw std::runtime_error(std::string(decoder.refusal_reason()));
    auto result = std::move(frame->value());
    if (result.concealed || result.sample_rate_hz != 48000 || result.samples != 2048 ||
        result.objects.size() != static_cast<size_t>(objects))
        throw std::runtime_error("decoded shape");
    return result;
}

int main(int argc, char **argv) {
    const bool allow_resends = argc == 4 && std::string(argv[3]) == "--settled-resends";
    if (argc != 3 && !allow_resends)
        return 2;
    unsigned frames = 0, entries = 0;
    try {
        const std::string mode(argv[1]);
        DecoderConfig config;
        if (mode == "core")
            config.decoding = DecodingMode::kCore;
        else if (mode != "full")
            return 2;
        const int objects = std::stoi(argv[2]);
        std::vector<std::uint64_t> settled;
        Decoder continuous(config);
        std::unique_ptr<Decoder> cold, absolute;
        while (std::cin.peek() != EOF) {
            int entry = std::cin.get();
            if (entry == 1) {
                cold = std::make_unique<Decoder>(config);
                absolute = std::make_unique<Decoder>(config);
                if (allow_resends) settled.assign(objects, 0);
                ++entries;
            } else if (entry != 0 || !cold)
                throw std::runtime_error("missing entry");
            auto raw = packet();
            auto baseline = packet();
            auto linear = decode(continuous, raw, objects);
            auto actual = decode(*cold, raw, objects);
            auto reference = decode(*absolute, baseline, objects);
            for (int i = 0; i < objects; ++i) {
                const auto &a = actual.objects[i];
                const auto &b = reference.objects[i];
                metadata(linear.objects[i], a, entry == 1);
                if (allow_resends)
                    metadata_with_resends(a, b, static_cast<std::uint64_t>(frames) * 2048, settled[i]);
                else
                    metadata(a, b);
                if (a.samples.size() != 2048 || b.samples.size() != 2048)
                    throw std::runtime_error("PCM length");
                if (std::memcmp(a.samples.data(), b.samples.data(), 2048 * sizeof(float))) {
                    for (size_t j = 0; j < 2048; ++j)
                        if (std::memcmp(&a.samples[j], &b.samples[j], sizeof(float)))
                            throw std::runtime_error("object " + std::to_string(i) + " sample " +
                                                     std::to_string(j));
                }
            }
            ++frames;
        }
    } catch (const std::exception &e) {
        std::cerr << "frame " << frames << ": " << e.what() << '\n';
        return 1;
    }
    std::cout << frames << ' ' << entries << '\n';
    return frames ? 0 : 2;
}
