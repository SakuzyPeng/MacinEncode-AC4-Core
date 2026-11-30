"""从仓库根目录运行 python3 replay.py simple|aspx|m2 OUT。需要 DRP、forge-probe、GPAC 和 ffprobe。"""
import argparse
import hashlib
import json
import re
import shutil
import struct
import subprocess
import sys
from pathlib import Path
from tempfile import TemporaryDirectory

import numpy as np
import soundfile as sf

ROOT = Path(subprocess.check_output(["git", "rev-parse", "--show-toplevel"], text=True).strip())
sys.path.insert(0, str(ROOT / "tools"))
from check_m2_short_timing import DRP_OPTIONS

FORGE = ROOT / "artifacts/m2-acceptance-0b86ebf/forge/forge-build/forge-probe"
RATE_PROBE = ROOT / "artifacts/review-m6-43c12e9"
SOURCES = {
    "simple": (RATE_PROBE / "noise15-128-simple.ac4", "c4cc3390ed865e2fee4f244a9725d3a387f3b8147cc4f5416bbc2927772937de"),
    "aspx": (RATE_PROBE / "noise15-128-aspx.ac4", "9b5ed7a0c3dc77d2717643895bafe41cdf0cc1de3d28a16d5dc15e8fc2909b0b"),
    "m2": (ROOT / "artifacts/m2-payload-pass-a8ef5d2/right-0db-8192.ac4", "222016dfead25e9f13051d9f454f282f4fe49a190c40685031a4e5c8b87021db"),
}

def sha(data):
    return hashlib.sha256(data).hexdigest()

def crc_byte(i):
    v = i << 8
    for _ in range(8):
        v = ((v << 1) ^ (0x8005 if v & 0x8000 else 0)) & 0xffff
    return v

CRC_TABLE = tuple(map(crc_byte, range(256)))

def crc(data):
    v = 0
    for x in data:
        v = ((v << 8) & 0xffff) ^ CRC_TABLE[(v >> 8) ^ x]
    return v

def sync(raw):
    assert 0 < len(raw) < 65535
    body = struct.pack(">H", len(raw)) + raw
    return b"\xac\x41" + body + struct.pack(">H", crc(body))

def raw_packets(stream):
    result, at = [], 0
    while at < len(stream):
        assert at + 4 <= len(stream) and stream[at:at+2] == b"\xac\x41"
        n = int.from_bytes(stream[at+2:at+4], "big")
        assert 0 < n < 65535 and at+6+n <= len(stream)
        assert crc(stream[at+2:at+6+n]) == 0
        result.append(stream[at+4:at+4+n])
        at += 6+n
    assert at == len(stream)
    return result

def var2(v):
    groups = [v & 3]
    while v >= 4:
        v = (v >> 2) - 1
        groups.append(v & 3)
    return "".join(f"{x:02b}{int(i != 0)}" for i,x in reversed(list(enumerate(groups))))

def make_toc(prefix, sizes):
    bits = prefix + ("10" if len(sizes) == 2 else "00"+var2(0))
    for size in sizes:
        high = size >> 10
        bits += f"{int(high != 0)}{size & 1023:010b}" + (var2(high) if high else "")
    bits += "0" * (-len(bits) % 8)
    return int(bits, 2).to_bytes(len(bits)//8, "big")

def split(raw, layout, index):
    # 已登记的固定拓扑。动态核心的索引表在 85 位之后，显式 wait_frames 再占 3 位。
    bits = "".join(f"{v:08b}" for v in raw[:24])
    assert int(bits[:2], 2) == 2 and int(bits[2:12], 2) == index
    if layout == "m2":
        assert bits[12] == "0"
        start, count = 93, 4
    else:
        assert bits[12:16] == "1000"
        start, count = 88, 2
    pos = start
    def take(n):
        nonlocal pos
        v = int(bits[pos:pos+n], 2)
        pos += n
        return v
    def variable():
        v = take(2)
        while take(1):
            v = (v+1)*4+take(2)
        return v
    count_field = take(2)
    assert (count_field if count_field else 4+variable()) == count
    sizes = []
    for _ in range(count):
        extra, low = take(1), take(10)
        sizes.append(low + (variable()*1024 if extra else 0))
    toc = make_toc(bits[:start], sizes)
    assert len(toc) == (pos+7)//8 and raw.startswith(toc)
    at, subs = len(toc), []
    for n in sizes:
        assert n > 0 and at+n <= len(raw)
        subs.append(raw[at:at+n])
        at += n
    assert not any(raw[at:])
    return bits[:start], toc, subs, len(raw)-at

def extend_audio(sub, amount):
    # Part 2 6.2.2.2, Part 1 4.3.4.1：在 audio_data 与 metadata 之间加整字节全零 fill_bits。
    word = int.from_bytes(sub[:2], "big")
    n = word >> 1
    assert word & 1 == 0 and n+2 < len(sub) and amount >= 0 and n+amount < 32768
    return ((n+amount)<<1).to_bytes(2, "big") + sub[2:2+n] + bytes(amount) + sub[2+n:]

def variant(original, layout, raw_size, declared, target_frame):
    packets = []
    probe = None
    trail, totals, toc_lengths = [], [], []
    for k, (prefix, old_toc, old_subs, old_fill) in enumerate(original):
        subs = old_subs.copy()
        original_sum = sum(map(len, old_subs))
        inner = 0
        if k == target_frame and declared is not None:
            inner = declared-original_sum
            ch = 1 if layout == "m2" else 0
            subs[ch] = extend_audio(subs[ch], inner)
        sizes = list(map(len, subs))
        toc = make_toc(prefix, sizes)
        semantic = toc + b"".join(subs)
        wanted = raw_size if raw_size is not None and (layout != "m2" or k == target_frame) else len(old_toc)+original_sum+old_fill
        assert wanted >= len(semantic)
        raw = semantic + bytes(wanted-len(semantic))
        p2, t2, s2, fill = split(raw, layout, k)
        assert (p2,t2,s2) == (prefix,toc,subs)
        if inner == 0:
            assert t2 == old_toc and s2 == old_subs
        packets.append(raw)
        trail.append(fill)
        totals.append(sum(sizes))
        toc_lengths.append(len(toc))
        if k == target_frame:
            probe = dict(frame=k, raw_bytes=wanted, toc_bytes=len(toc), substream_sizes=sizes,
                         substream_sum=sum(sizes), trailing_fill=fill, added_inside_audio=inner)
    return packets, dict(target_frame=probe, trailing_fill_range=[min(trail),max(trail)],
                         substream_sum_range=[min(totals),max(totals)],toc_bytes_range=[min(toc_lengths),max(toc_lengths)])

def drp_pcm(media, folder, layout, mode):
    wav = folder / "decoded.wav"
    options = list(DRP_OPTIONS)
    if layout != "m2":
        core = mode == "core"
        options += ["--ac4dec-ajoc-core-enabled",str(core).lower(),"--ac4dec-out-cplx-level","5.1" if core else "objects"]
    elif mode == "objects":
        options += ["--ac4dec-out-cplx-level","objects"]
    r = subprocess.run([shutil.which("drp"),*options,"--audio-out-file",wav,media],cwd=folder,
                       capture_output=True,text=True,timeout=60)
    log = r.stdout+r.stderr
    status = dict(exit_code=r.returncode, eos="EoS detected" in log,
                  crc_report_no=bool(re.search(r"CRC errors\s*:\s*No\b",log)),
                  error_lines=list(dict.fromkeys(re.findall(r"(?im)^.*(?:\[ERROR\]|failed to parse|parsing error).*$",log)))[:8])
    if r.returncode or not wav.is_file():
        raise RuntimeError((media.name,mode,status,log[-800:]))
    pcm, rate = sf.read(wav,dtype="int16",always_2d=True)
    assert rate == 48000 and pcm.shape[1] == 6 and sf.info(wav).subtype == "PCM_16"
    wav.unlink()
    return pcm, status

def mp4_packets(ac4, destination, expected):
    subprocess.run(["MP4Box","-quiet","-add",ac4,"-new",destination],check=True,capture_output=True)
    r = subprocess.check_output(["ffprobe","-v","error","-ignore_editlist","1","-select_streams","a:0",
                                 "-show_packets","-show_entries","packet=pos,size","-of","json",destination])
    data = destination.read_bytes()
    packets = [data[int(p["pos"]):int(p["pos"])+int(p["size"])] for p in json.loads(r)["packets"]]
    assert packets == expected
    return sha(data)

def compare(pcm, reference, layout):
    assert pcm.shape == reference.shape
    changed = np.any(pcm != reference, axis=1)
    idx = np.flatnonzero(changed)
    r = dict(samples_per_channel=len(pcm),channels=pcm.shape[1],pcm16le_sha256=sha(pcm.astype("<i2",copy=False).tobytes()),
             nonzero_values=int(np.count_nonzero(pcm)),different_values=int(np.count_nonzero(pcm!=reference)),
             changed_sample_bounds=[int(idx[0]),int(idx[-1])] if len(idx) else [])
    if layout == "m2":
        r["pulse_left_right"] = [int(pcm[3392+21184,0]),int(pcm[3392+21197,1])]
        r["before_after_markers"] = [int(pcm[3392+8896,0]),int(pcm[3392+34560,1])]
    return r

def iclforge(packets, directory, objects):
    packed = directory/"frames.bin"
    packed.write_bytes(b"".join(struct.pack("<I",len(raw))+raw for raw in packets))
    prefix = directory/"icl"
    r = subprocess.run([FORGE,packed,prefix,str(objects)],capture_output=True,text=True,timeout=60)
    assert r.returncode == 0 and f"{len(packets)} frames" in r.stdout, (r.returncode,r.stderr)
    ess = prefix.with_suffix(".ess").read_bytes()
    assert len(ess) == len(packets)*2048*objects*4
    return dict(frames=len(packets),objects_each_frame=objects,essence_f32le_sha256=sha(ess),
                positions_sha256=sha(prefix.with_suffix(".positions").read_bytes()),
                gain_events_sha256=sha(prefix.with_suffix(".events").read_bytes()))

def run(layout, out):
    source, expected = SOURCES[layout]
    stream = source.read_bytes()
    assert sha(stream)==expected and crc(b"123456789")==0xfee8
    originals = [split(raw,layout,i) for i,raw in enumerate(raw_packets(stream))]
    m2 = layout == "m2"
    probe = 10 if m2 else 32
    modes = ["default","objects"] if m2 else ["core","objects"]
    cases = [("reference",None,None,True)]
    if m2:
        cases += [("tail-one",8212,None,True),("inside-one",8212,8193,True),("tail-9216",9216,None,True)]
    else:
        assert len({len(toc) for _,toc,_,_ in originals}) == 1
        toc_bytes = len(originals[0][1])
        for n in sorted({8000,8191,8192,8193,toc_bytes+8191,toc_bytes+8192,toc_bytes+8193,9216}):
            cases.append((f"raw-{n}",n,None,n==9216))
        for n in [8191,8192,8193]:
            cases.append((f"declared-{n}",9216,n,n in (8192,8193)))
    out.mkdir(parents=True,exist_ok=True)
    rows=[];references={}; object_ref=None
    for name,target,declared,do_mp4 in cases:
        packets, fields = variant(originals,layout,target,declared,probe)
        with TemporaryDirectory(prefix=layout+"-",dir=out) as td:
            tmp=Path(td)
            ac4=tmp/"probe.ac4"
            sync_bytes=b"".join(map(sync,packets))
            assert raw_packets(sync_bytes) == packets
            if name=="reference": assert sync_bytes==stream
            ac4.write_bytes(sync_bytes)
            entry = dict(case=name,**fields,ac41_sha256=sha(sync_bytes),drp={})
            forge=iclforge(packets,tmp,2 if m2 else 15)
            if object_ref is None: object_ref=forge
            entry["iclforge"]=dict(**forge,equal_to_reference=forge==object_ref)
            containers={"ac41":ac4}
            if do_mp4:
                mp4=tmp/"probe.mp4"
                entry["gpac_mp4_sha256"]=mp4_packets(ac4,mp4,packets)
                containers["mp4"]=mp4
            for container,media in containers.items():
                for mode in modes:
                    key=container+"_"+mode
                    pcm,status=drp_pcm(media,tmp,layout,mode)
                    if key not in references:
                        assert name=="reference" and np.any(pcm)
                        references[key]=pcm.copy()
                    entry["drp"][key]=dict(**status,**compare(pcm,references[key],layout))
            print(layout,name,fields["target_frame"],"DRP differences",
                  {k:r["different_values"] for k,r in entry["drp"].items()},"ICL match",entry["iclforge"]["equal_to_reference"],flush=True)
            rows.append(entry)
            (out/(layout+".json")).write_text(json.dumps(dict(layout=layout,source_sha256=expected,rows=rows),indent=2)+"\n")
    return rows

if __name__ == "__main__":
    parser=argparse.ArgumentParser(description=__doc__)
    parser.add_argument("layout",choices=SOURCES)
    parser.add_argument("out",type=Path)
    args=parser.parse_args()
    run(args.layout,args.out.resolve())
