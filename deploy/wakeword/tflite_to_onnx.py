#!/usr/bin/env python3
"""Convert exported Marusia wake graph to kws.onnx + kws_state.npz.

The output ONNX has audio input `x` [1,8,40], recurrent state inputs/outputs
`st_0..st_16`, and two probability heads [1,8,2].

Usage:
    python3 deploy/wakeword/tflite_to_onnx.py export-dir out.onnx

Requires: numpy, onnx
"""

from __future__ import annotations

import json
import os
import sys

import numpy as np
import onnx
from onnx import TensorProto as TP
from onnx import helper as H
from onnx import numpy_helper as NH


def build(export_dir: str, out: str) -> None:
    with open(os.path.join(export_dir, "graph.json"), encoding="utf-8") as f:
        graphs = json.load(f)
    weights = np.load(os.path.join(export_dir, "weights.npz"))
    graph = graphs[0]

    nodes = []
    inits = []
    counter = [0]

    def new_name(prefix="t"):
        counter[0] += 1
        return f"{prefix}{counter[0]}"

    def add_const(arr, name=None):
        name = name or new_name("c")
        inits.append(NH.from_array(np.asarray(arr), name))
        return name

    const_cache = {}

    def get_const(idx):
        key = f"s0_t{idx}"
        if key not in weights.files:
            return None
        if idx not in const_cache:
            const_cache[idx] = add_const(weights[key], f"w{idx}")
        return const_cache[idx]

    env = {graph["inputs"][0]: "x"}
    handles = {}
    current = {}
    init_state = {}

    handle_s1 = {}
    for op in graphs[1]["ops"]:
        if op["op"] == "VAR_HANDLE":
            handle_s1[op["out"][0]] = op["opt"]["name"]
        elif op["op"] == "ASSIGN_VARIABLE":
            init_state[handle_s1[op["in"][0]]] = weights[f"s1_t{op['in'][1]}"]

    for name, arr in init_state.items():
        input_name = f"st_{len(current)}"
        current[name] = input_name
        init_state[name] = (input_name, arr)

    def tensor(idx):
        return env[idx] if idx in env else get_const(idx)

    def transpose(x, perm):
        out_name = new_name()
        nodes.append(H.make_node("Transpose", [x], [out_name], perm=perm))
        return out_name

    def relu(x, activation):
        if activation == 1:
            out_name = new_name()
            nodes.append(H.make_node("Relu", [x], [out_name]))
            return out_name
        if activation == 3:
            out_name = new_name()
            nodes.append(
                H.make_node(
                    "Clip",
                    [x, add_const(np.float32(0)), add_const(np.float32(6))],
                    [out_name],
                )
            )
            return out_name
        return x

    def same_pad(inp, kernel, stride):
        out_dim = -(-inp // stride)
        total = max((out_dim - 1) * stride + kernel - inp, 0)
        left = total // 2
        return left, total - left

    for op in graph["ops"]:
        code, ins, outs, opt = op["op"], op["in"], op["out"], op["opt"]
        if code == "CALL_ONCE":
            continue
        if code == "VAR_HANDLE":
            handles[outs[0]] = opt["name"]
            continue
        if code == "READ_VARIABLE":
            env[outs[0]] = current[handles[ins[0]]]
            continue
        if code == "ASSIGN_VARIABLE":
            current[handles[ins[0]]] = tensor(ins[1])
            continue

        out_name = new_name()
        if code == "RESHAPE":
            shape = (
                weights[f"s0_t{ins[1]}"]
                if len(ins) > 1 and f"s0_t{ins[1]}" in weights.files
                else np.array(opt["shape"])
            )
            nodes.append(H.make_node("Reshape", [tensor(ins[0]), add_const(shape.astype(np.int64))], [out_name]))
        elif code == "PAD":
            pads = weights[f"s0_t{ins[1]}"].astype(np.int64)
            nodes.append(H.make_node("Pad", [tensor(ins[0]), add_const(np.r_[pads[:, 0], pads[:, 1]])], [out_name]))
        elif code == "CONCATENATION":
            nodes.append(H.make_node("Concat", [tensor(i) for i in ins], [out_name], axis=opt["axis"]))
        elif code == "STRIDED_SLICE":
            begin, end, strides = (weights[f"s0_t{i}"].astype(np.int64) for i in ins[1:4])
            starts, ends, axes, steps = [], [], [], []
            for dim in range(len(begin)):
                starts.append(0 if (opt["bm"] >> dim) & 1 else int(begin[dim]))
                ends.append(2**31 - 1 if (opt["em"] >> dim) & 1 else int(end[dim]))
                axes.append(dim)
                steps.append(int(strides[dim]))
            nodes.append(
                H.make_node(
                    "Slice",
                    [
                        tensor(ins[0]),
                        add_const(np.array(starts, np.int64)),
                        add_const(np.array(ends, np.int64)),
                        add_const(np.array(axes, np.int64)),
                        add_const(np.array(steps, np.int64)),
                    ],
                    [out_name],
                )
            )
        elif code in ("CONV_2D", "DEPTHWISE_CONV_2D"):
            w = weights[f"s0_t{ins[1]}"]
            bias = weights[f"s0_t{ins[2]}"]
            x = tensor(ins[0])
            in_shape = graph["shapes"][str(ins[0])]
            kh, kw = w.shape[1:3]
            eff_kh = (kh - 1) * opt["dh"] + 1
            eff_kw = (kw - 1) * opt["dw"] + 1
            if opt["pad"] == 0:
                top, bottom = same_pad(in_shape[1], eff_kh, opt["sh"])
                left, right = same_pad(in_shape[2], eff_kw, opt["sw"])
                pads = [top, left, bottom, right]
            else:
                pads = [0, 0, 0, 0]
            if code == "CONV_2D":
                kernel = add_const(np.transpose(w, (0, 3, 1, 2)).copy())
                group = 1
            else:
                kernel = add_const(np.transpose(w, (3, 0, 1, 2)).copy())
                group = int(w.shape[3])
            x_nchw = transpose(x, [0, 3, 1, 2])
            y_nchw = new_name()
            nodes.append(
                H.make_node(
                    "Conv",
                    [x_nchw, kernel, add_const(bias.astype(np.float32))],
                    [y_nchw],
                    strides=[opt["sh"], opt["sw"]],
                    dilations=[opt["dh"], opt["dw"]],
                    pads=pads,
                    group=group,
                    kernel_shape=[kh, kw],
                )
            )
            out_name = relu(transpose(y_nchw, [0, 2, 3, 1]), opt["act"])
        elif code == "MAX_POOL_2D":
            in_shape = graph["shapes"][str(ins[0])]
            if opt["pad"] == 0:
                top, bottom = same_pad(in_shape[1], opt["fh"], opt["sh"])
                left, right = same_pad(in_shape[2], opt["fw"], opt["sw"])
                pads = [top, left, bottom, right]
            else:
                pads = [0, 0, 0, 0]
            y_nchw = new_name()
            nodes.append(
                H.make_node(
                    "MaxPool",
                    [transpose(tensor(ins[0]), [0, 3, 1, 2])],
                    [y_nchw],
                    kernel_shape=[opt["fh"], opt["fw"]],
                    strides=[opt["sh"], opt["sw"]],
                    pads=pads,
                )
            )
            out_name = transpose(y_nchw, [0, 2, 3, 1])
        elif code in ("MUL", "ADD"):
            y = new_name()
            nodes.append(H.make_node("Mul" if code == "MUL" else "Add", [tensor(ins[0]), tensor(ins[1])], [y]))
            out_name = relu(y, opt["act"])
        elif code == "LOGISTIC":
            nodes.append(H.make_node("Sigmoid", [tensor(ins[0])], [out_name]))
        elif code == "SOFTMAX":
            nodes.append(H.make_node("Softmax", [tensor(ins[0])], [out_name], axis=-1))
        else:
            raise NotImplementedError(code)
        env[outs[0]] = out_name

    output_names = []
    for k, idx in enumerate(graph["outputs"]):
        name = f"out{k}"
        nodes.append(H.make_node("Identity", [env[idx]], [name]))
        output_names.append(name)

    state_inputs = []
    state_outputs = []
    for _, (iname, arr) in init_state.items():
        state_inputs.append(H.make_tensor_value_info(iname, TP.FLOAT, list(arr.shape)))
        oname = f"n{iname}"
        nodes.append(H.make_node("Identity", [current[_]], [oname]))
        state_outputs.append(H.make_tensor_value_info(oname, TP.FLOAT, list(arr.shape)))

    onnx_graph = H.make_graph(
        nodes,
        "marusia_kws",
        [H.make_tensor_value_info("x", TP.FLOAT, [1, 8, 40])] + state_inputs,
        [H.make_tensor_value_info(name, TP.FLOAT, [1, 8, 2]) for name in output_names] + state_outputs,
        inits,
    )
    model = H.make_model(onnx_graph, opset_imports=[H.make_opsetid("", 13)])
    model.ir_version = 8
    onnx.checker.check_model(model)
    onnx.save(model, out)
    np.savez(out.replace(".onnx", "_state.npz"), **{iname: arr for _, (iname, arr) in init_state.items()})
    print(f"saved: {out} nodes={len(nodes)} states={len(state_inputs)}")


def main() -> int:
    if len(sys.argv) != 3:
        print(f"usage: {sys.argv[0]} export-dir out.onnx", file=sys.stderr)
        return 2
    build(sys.argv[1], sys.argv[2])
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
