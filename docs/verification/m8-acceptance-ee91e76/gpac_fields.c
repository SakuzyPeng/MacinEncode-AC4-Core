/* 读取 GPAC 解出的 dac4 字段。Codec 字符串另由 gpac inspect 的 PID 属性核对。 */
#include <stdio.h>
#include <gpac/isomedia.h>
#include <gpac/mpeg4_odf.h>

int main(int argc, char **argv) {
    if (argc != 2) return 2;
    GF_ISOFile *f = gf_isom_open(argv[1], GF_ISOM_OPEN_READ, NULL);
    if (!f) return 3;
    GF_AC4Config *cfg = gf_isom_ac4_config_get(f, 1, 1);
    if (!cfg) { gf_isom_close(f); return 4; }
    GF_AC4PresentationV1 *p = gf_list_get(cfg->stream.presentations, 0);
    GF_AC4SubStreamGroupV1 *g = p ? gf_list_get(p->substream_groups, 0) : NULL;
    GF_AC4SubStream *s = g ? gf_list_get(g->substreams, 0) : NULL;
    int ok = s && s->b_ajoc && !s->b_static_dmx;
    if (ok) printf("%u %u %u\n", p->mdcompat, s->n_dmx_objects_minus1+1, s->n_umx_objects_minus1+1);
    gf_odf_ac4_cfg_del(cfg);
    gf_isom_close(f);
    return ok ? 0 : 5;
}
