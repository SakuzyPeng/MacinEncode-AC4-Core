#include "iclforge/ac4/decoder/decoder.hpp"
#include "ac4_object_render.hpp"
#include <cstdint>
#include <fstream>
#include <iomanip>
#include <iostream>
#include <string>
#include <vector>

int main(int argc, char** argv) {
    if (argc != 4) return 1;
    std::ifstream source(argv[1], std::ios::binary);
    const std::string prefix(argv[2]);
    const unsigned expected = std::stoul(argv[3]);
    std::ofstream ess(prefix+".ess", std::ios::binary), mix(prefix+".mix", std::ios::binary), events(prefix+".events");
    std::ofstream pos(prefix+".positions");
    if (!source || !ess || !mix || !events || !pos) return 2;
    iclforge::ac4::Decoder decoder;
    iclforge::apps::Ac4ObjectRenderer renderer(iclforge::ac4::DownmixTarget::k5X);
    unsigned frame=0;
    while (source.peek()!=EOF) {
        uint32_t bytes=0;
        source.read(reinterpret_cast<char*>(&bytes),sizeof(bytes));
        if (!source || !bytes || bytes>16384) return 3;
        std::vector<std::byte> raw(bytes);
        source.read(reinterpret_cast<char*>(raw.data()),bytes);
        if (!source) return 4;
        auto result=decoder.decode(raw);
        if (!result || !result->has_value()) {std::cerr<<frame<<" "<<decoder.refusal_reason()<<"\n"; return 5;}
        const auto& out=result->value();
        if (out.concealed || out.objects.size()!=expected || out.samples!=2048 || out.sample_rate_hz!=48000) return 6;
        std::vector<std::vector<float>> speakers;
        renderer.render(out,speakers);
        if (speakers.size()!=6) return 7;
        for (unsigned i=0;i<expected;++i) {
            const auto& o=out.objects[i];
            if (o.samples.size()!=2048) return 8;
            ess.write(reinterpret_cast<const char*>(o.samples.data()),2048*sizeof(float));
            for (const auto& u:o.updates) pos<<frame<<' '<<i<<' '<<frame*2048+u.sample<<' '<<std::setprecision(15)<<u.properties.position[0]<<' '<<u.properties.position[1]<<' '<<u.properties.position[2]<<'\n';
            for (const auto& u:o.updates) events<<frame<<' '<<i<<' '<<frame*2048+u.sample<<' '<<u.ramp_samples<<' '<<std::setprecision(9)<<u.properties.gain_db<<'\n';
        }
        for (const auto& ch:speakers) {if(ch.size()!=2048) return 9; mix.write(reinterpret_cast<const char*>(ch.data()),2048*sizeof(float));}
        ++frame;
    }
    std::cout<<frame<<" frames, latency "<<decoder.latency_samples()<<"\n";
    return frame && ess && mix && events && pos ? 0 : 10;
}
