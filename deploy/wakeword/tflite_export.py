#!/usr/bin/env python3
"""Export Marusia factory TFLite wake model to graph.json + weights.npz.

Usage:
    python3 deploy/wakeword/tflite_export.py model.bin outdir

Requires: numpy, tflite
"""

from __future__ import annotations

import json
import os
import sys

import numpy as np
import tflite as T

NAMES = {
    getattr(T.BuiltinOperator, name): name
    for name in dir(T.BuiltinOperator)
    if name.isupper()
}
DTYPES = {
    0: np.float32,
    1: np.float16,
    2: np.int32,
    3: np.uint8,
    4: np.int64,
    6: np.bool_,
    9: np.int8,
}


def const_tensor(model, graph, idx):
    tensor = graph.Tensors(idx)
    buf = model.Buffers(tensor.Buffer())
    size = buf.DataLength()
    if size == 0:
        return None
    arr = np.frombuffer(buf.DataAsNumpy().tobytes(), DTYPES[tensor.Type()])
    arr = arr.reshape([tensor.Shape(i) for i in range(tensor.ShapeLength())]).copy()
    quant = tensor.Quantization()
    if tensor.Type() == 9 and quant is not None and quant.ScaleLength():
        scale = np.array([quant.Scale(i) for i in range(quant.ScaleLength())], np.float32)
        if quant.ZeroPointLength():
            zp = np.array([quant.ZeroPoint(i) for i in range(quant.ZeroPointLength())], np.float32)
        else:
            zp = np.zeros_like(scale)
        if len(scale) == 1:
            return (arr.astype(np.float32) - zp[0]) * scale[0]
        shape = [1] * arr.ndim
        shape[quant.QuantizedDimension()] = -1
        return (arr.astype(np.float32) - zp.reshape(shape)) * scale.reshape(shape)
    return arr


def builtin_options(op, code):
    opt = op.BuiltinOptions()
    if opt is None:
        return {}
    if code == "CONV_2D":
        x = T.Conv2DOptions()
        x.Init(opt.Bytes, opt.Pos)
        return {
            "pad": x.Padding(),
            "sw": x.StrideW(),
            "sh": x.StrideH(),
            "act": x.FusedActivationFunction(),
            "dw": x.DilationWFactor(),
            "dh": x.DilationHFactor(),
        }
    if code == "DEPTHWISE_CONV_2D":
        x = T.DepthwiseConv2DOptions()
        x.Init(opt.Bytes, opt.Pos)
        return {
            "pad": x.Padding(),
            "sw": x.StrideW(),
            "sh": x.StrideH(),
            "act": x.FusedActivationFunction(),
            "dw": x.DilationWFactor(),
            "dh": x.DilationHFactor(),
            "mult": x.DepthMultiplier(),
        }
    if code in ("MUL", "ADD"):
        x = (T.MulOptions if code == "MUL" else T.AddOptions)()
        x.Init(opt.Bytes, opt.Pos)
        return {"act": x.FusedActivationFunction()}
    if code == "CONCATENATION":
        x = T.ConcatenationOptions()
        x.Init(opt.Bytes, opt.Pos)
        return {"axis": x.Axis(), "act": x.FusedActivationFunction()}
    if code == "STRIDED_SLICE":
        x = T.StridedSliceOptions()
        x.Init(opt.Bytes, opt.Pos)
        return {
            "bm": x.BeginMask(),
            "em": x.EndMask(),
            "ell": x.EllipsisMask(),
            "nax": x.NewAxisMask(),
            "shr": x.ShrinkAxisMask(),
        }
    if code == "MAX_POOL_2D":
        x = T.Pool2DOptions()
        x.Init(opt.Bytes, opt.Pos)
        return {
            "pad": x.Padding(),
            "sw": x.StrideW(),
            "sh": x.StrideH(),
            "fw": x.FilterWidth(),
            "fh": x.FilterHeight(),
            "act": x.FusedActivationFunction(),
        }
    if code == "SOFTMAX":
        x = T.SoftmaxOptions()
        x.Init(opt.Bytes, opt.Pos)
        return {"beta": x.Beta()}
    if code == "RESHAPE":
        x = T.ReshapeOptions()
        x.Init(opt.Bytes, opt.Pos)
        return {"shape": [x.NewShape(i) for i in range(x.NewShapeLength())]}
    if code == "VAR_HANDLE":
        x = T.VarHandleOptions()
        x.Init(opt.Bytes, opt.Pos)
        return {
            "name": (x.SharedName() or b"").decode(),
            "container": (x.Container() or b"").decode(),
        }
    if code == "CALL_ONCE":
        x = T.CallOnceOptions()
        x.Init(opt.Bytes, opt.Pos)
        return {"sub": x.InitSubgraphIndex()}
    return {}


def export(path: str, out: str) -> None:
    with open(path, "rb") as f:
        model = T.Model.GetRootAsModel(f.read(), 0)

    os.makedirs(out, exist_ok=True)
    weights = {}
    graphs = []

    for sg in range(model.SubgraphsLength()):
        graph = model.Subgraphs(sg)
        ops = []
        shapes = {}
        for i in range(graph.TensorsLength()):
            tensor = graph.Tensors(i)
            shapes[i] = [tensor.Shape(j) for j in range(tensor.ShapeLength())]
            value = const_tensor(model, graph, i)
            if value is not None:
                weights[f"s{sg}_t{i}"] = value

        for k in range(graph.OperatorsLength()):
            op = graph.Operators(k)
            code = NAMES[model.OperatorCodes(op.OpcodeIndex()).BuiltinCode()]
            ops.append(
                {
                    "op": code,
                    "in": [op.Inputs(j) for j in range(op.InputsLength())],
                    "out": [op.Outputs(j) for j in range(op.OutputsLength())],
                    "opt": builtin_options(op, code),
                }
            )

        graphs.append(
            {
                "ops": ops,
                "shapes": {str(k): v for k, v in shapes.items()},
                "inputs": [graph.Inputs(j) for j in range(graph.InputsLength())],
                "outputs": [graph.Outputs(j) for j in range(graph.OutputsLength())],
            }
        )

    with open(os.path.join(out, "graph.json"), "w", encoding="utf-8") as f:
        json.dump(graphs, f)
    np.savez(os.path.join(out, "weights.npz"), **weights)
    print(
        f"exported: graphs={len(graphs)} consts={len(weights)} "
        f"ops={[len(g['ops']) for g in graphs]}"
    )


def main() -> int:
    if len(sys.argv) != 3:
        print(f"usage: {sys.argv[0]} model.bin outdir", file=sys.stderr)
        return 2
    export(sys.argv[1], sys.argv[2])
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
