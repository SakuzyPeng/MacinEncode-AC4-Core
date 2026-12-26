"""逐组写入检查点。仅在同版本驱动、相同输入指纹和工具下续跑，归档按稳定次序排列。"""

import gzip
import json
from concurrent.futures import ThreadPoolExecutor, as_completed
from pathlib import Path

from audit import sha


def serialize(record):
    return json.dumps(record, allow_nan=False, sort_keys=True, separators=(",", ":"), ensure_ascii=False)


def fingerprint(stages, paths=()):
    here = Path(__file__).resolve().parent
    files = [here / (name + ".py") for name in ["batch", "audit", "measure", "materials", *stages]]
    files += list(paths)
    return {path.name: sha(path.read_bytes()) for path in files}


def batch(jobs, dest, metadata, items, run, *, interval=10):
    """只在所有任务都完成后写最终归档。长任务中途退出时保留已经核对完的组。"""
    pending = dest.with_suffix(".jsonl")
    tasks = dict(items)
    assert len(tasks) == len(items)
    done = {}
    meta = {**metadata, "keys": sorted(tasks)}
    if pending.exists():
        with pending.open() as src:
            assert json.loads(next(src)) == meta, "检查点版本不匹配，请为新实验另用文件名"
            for line in src:
                key, result = json.loads(line)
                assert key in tasks and key not in done
                done[key] = result
    else:
        pending.write_text(serialize(meta) + "\n")
    with ThreadPoolExecutor(jobs) as pool, pending.open("a") as out:
        futures = {pool.submit(run, task): key for key, task in tasks.items() if key not in done}
        for f in as_completed(futures):
            key = futures[f]
            try:
                row = f.result()
            except Exception as exc:
                for other in futures:
                    other.cancel()
                raise RuntimeError(key) from exc
            done[key] = row
            out.write(serialize([key, row]) + "\n")
            out.flush()
            if len(done) % interval == 0 or len(done) == len(tasks):
                print(len(done), "/", len(tasks), key, flush=True)
    assert done.keys() == tasks.keys()
    data = serialize({"environment": metadata, "rows": done}).encode()
    dest.write_bytes(gzip.compress(data, compresslevel=9, mtime=0))
    assert gzip.decompress(dest.read_bytes()) == data
    return done
