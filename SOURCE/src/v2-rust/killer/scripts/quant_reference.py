#!/usr/bin/env python3
"""Reference data for tests/quant_ggml_reference.rs from the `gguf` Python package (gguf-py, the
llama.cpp project's own reader, whose `gguf.quants` module has numpy ports of ggml's dequantizers).

    pip install gguf numpy
    python scripts/quant_reference.py synthetic OUT_DIR
    python scripts/quant_reference.py tensors OUT_DIR model1.gguf [model2.gguf ...]
    KILLER_QUANT_REF_DIR=OUT_DIR cargo test --test quant_ggml_reference -- --nocapture

`synthetic` writes random blocks of every type Killer dequantizes (with finite f16 / f32 scale
fields) and, for the types gguf-py can quantize, blocks quantized from random floats.
`tensors` picks the two smallest tensors of each type in each real GGUF file (the first 1M
elements of each, whole blocks). Either way it appends lines
to OUT_DIR/manifest.tsv; the Rust test dequantizes the same bytes with Killer and compares:

    synthetic <TYPE> <type id> <block size> <type size> <n elements> <raw file> <reference file>
    tensor    <TYPE> <type id> <block size> <type size> <n elements> <gguf path> <tensor name> <reference file>
    skip      <TYPE> <reason>

Reference files are little-endian float32.
"""
import os
import sys

import numpy as np
import gguf
from gguf import GGMLQuantizationType as T
from gguf.constants import GGML_QUANT_SIZES

# The types Killer dequantizes (src/inference/gguf.rs GgmlType::unsupported_reason).
SUPPORTED = ["F32", "F16", "BF16", "Q4_0", "Q4_1", "Q5_0", "Q5_1", "Q8_0", "Q2_K", "Q3_K", "Q4_K", "Q5_K", "Q6_K", "Q8_K", "IQ4_NL", "IQ4_XS", "TQ2_0"]

# Byte offsets of the f16 scale fields in one block (ggml-common.h block_* structs). Random bytes
# there could be inf / NaN, which would make the comparison meaningless, so they are overwritten.
F16_SCALES = {
    "Q4_0": [0], "Q4_1": [0, 2], "Q5_0": [0], "Q5_1": [0, 2], "Q8_0": [0],
    "Q2_K": [80, 82], "Q3_K": [108], "Q4_K": [0, 2], "Q5_K": [0, 2], "Q6_K": [208],
    "IQ4_NL": [0], "IQ4_XS": [0], "TQ2_0": [64],
}
F32_SCALES = {"Q8_K": [0]}

TENSORS_PER_TYPE = 2       # per file
MAX_COMPARED = 1 << 20     # elements per tensor: a prefix of whole blocks


def manifest(out_dir):
    return open(os.path.join(out_dir, "manifest.tsv"), "a", encoding="utf-8", newline="\n")


def reference(data, qtype):
    """gguf-py's dequantization as flat float32, or None when it has none for this type."""
    try:
        return np.asarray(gguf.quants.dequantize(data, qtype), dtype=np.float32).reshape(-1)
    except NotImplementedError:
        return None


def synthetic(out_dir):
    rng = np.random.default_rng(20261205)
    os.makedirs(out_dir, exist_ok=True)
    with manifest(out_dir) as m:
        for name in SUPPORTED:
            qt = T[name]
            block, size = GGML_QUANT_SIZES[qt]
            n_blocks = 64 if block > 1 else 4096
            raw = rng.integers(0, 256, size=(n_blocks, size), dtype=np.uint8)
            for off in F16_SCALES.get(name, []):
                # positive and negative scales from 2^-8 to ~2
                scale = (rng.uniform(0.004, 2.0, n_blocks) * rng.choice([-1.0, 1.0], n_blocks)).astype(np.float16)
                raw[:, off:off + 2] = scale.view(np.uint8).reshape(n_blocks, 2)
            for off in F32_SCALES.get(name, []):
                scale = rng.uniform(-0.05, 0.05, n_blocks).astype(np.float32)
                raw[:, off:off + 4] = scale.view(np.uint8).reshape(n_blocks, 4)
            if name == "F32":
                raw = rng.standard_normal(n_blocks).astype(np.float32).view(np.uint8).reshape(n_blocks, size)
            jobs = [("random", raw)]
            try:
                floats = (rng.standard_normal(n_blocks * block) * 0.1).astype(np.float32).reshape(1, -1)
                jobs.append(("quantized", np.ascontiguousarray(gguf.quants.quantize(floats, qt)).view(np.uint8).reshape(n_blocks, size)))
            except (NotImplementedError, TypeError, ValueError):
                pass
            for tag, data in jobs:
                ref = reference(data, qt)
                if ref is None:
                    m.write(f"skip\t{name}\tgguf-py has no dequantizer for {name}\n")
                    print(f"SKIP {name}: gguf-py has no dequantizer")
                    break
                stem = f"syn_{name}_{tag}"
                data.tofile(os.path.join(out_dir, stem + ".bin"))
                ref.astype("<f4").tofile(os.path.join(out_dir, stem + ".f32"))
                m.write(f"synthetic\t{name}\t{int(qt)}\t{block}\t{size}\t{ref.size}\t{stem}.bin\t{stem}.f32\n")
                print(f"wrote {stem}: {n_blocks} blocks, {ref.size} elements")


def tensors(out_dir, paths):
    os.makedirs(out_dir, exist_ok=True)
    with manifest(out_dir) as m:
        for path in paths:
            reader = gguf.GGUFReader(path)
            by_type = {}
            for t in reader.tensors:
                by_type.setdefault(t.tensor_type.name, []).append(t)
            print(f"{os.path.basename(path)}: " + ", ".join(f"{k} x{len(v)}" for k, v in sorted(by_type.items())))
            for name, ts in sorted(by_type.items()):
                if name not in SUPPORTED:
                    m.write(f"skip\t{name}\tKiller does not dequantize {name} ({os.path.basename(path)})\n")
                    continue
                ts = sorted(ts, key=lambda t: int(t.n_elements))[:TENSORS_PER_TYPE]
                for t in ts:
                    qt = t.tensor_type
                    block, size = GGML_QUANT_SIZES[qt]
                    data = np.asarray(t.data)
                    if name in ("F32", "F16"):
                        data = data.reshape(-1)[:MAX_COMPARED]
                    else:
                        # whole blocks from the start of the tensor (BF16: one element per block)
                        data = data.view(np.uint8).reshape(-1, size)[:MAX_COMPARED // block]
                    ref = reference(data, qt)
                    if ref is None:
                        m.write(f"skip\t{name}\tgguf-py has no dequantizer for {name}\n")
                        continue
                    stem = f"t_{os.path.basename(path)}_{t.name}".replace("/", "_")
                    ref.astype("<f4").tofile(os.path.join(out_dir, stem + ".f32"))
                    m.write(f"tensor\t{name}\t{int(qt)}\t{block}\t{size}\t{ref.size}\t{os.path.abspath(path)}\t{t.name}\t{stem}.f32\n")
                    print(f"  {name:7} {t.name}: {ref.size} elements")


def main():
    if len(sys.argv) < 3 or sys.argv[1] not in ("synthetic", "tensors"):
        print(__doc__)
        return 2
    print(f"gguf-py {getattr(gguf, '__version__', '?')}, numpy {np.__version__}")
    if sys.argv[1] == "synthetic":
        synthetic(sys.argv[2])
    else:
        tensors(sys.argv[2], sys.argv[3:])
    return 0


if __name__ == "__main__":
    sys.exit(main())
