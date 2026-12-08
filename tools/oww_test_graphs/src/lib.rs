//! Hand-made ONNX graphs that stand where an openWakeWord wake head goes, for
//! tests of what the scorer does with a head that is not a good one, or with
//! a head of another window than the pinned heads' sixteen embeddings. Each is
//! the bytes of an ONNX model, with its text form beside it; the heads that
//! differ only in their window are built at compile time by one function,
//! whose documentation holds their text form once.
//!
//! **Clocks:** nothing here passes frames, indices or time.

/// An ONNX graph of one `Identity` node over a float `[1, 16, 96]` input:
/// it takes a head's window and answers 1 536 values where one score is read.
/// Its text form:
///
/// ```text
/// ir_version: 8
/// opset_import { version: 13 }
/// graph {
///   name: "identity"
///   node { input: "x" output: "y" op_type: "Identity" }
///   input { name: "x" type { tensor_type { elem_type: 1
///     shape { dim { dim_value: 1 } dim { dim_value: 16 } dim { dim_value: 96 } } } } }
///   output { name: "y" type { tensor_type { elem_type: 1
///     shape { dim { dim_value: 1 } dim { dim_value: 16 } dim { dim_value: 96 } } } } }
/// }
/// ```
pub const IDENTITY_OVER_A_WINDOW: &[u8] = &[
    0x08, 0x08, 0x3a, 0x4e, 0x0a, 0x10, 0x0a, 0x01, 0x78, 0x12, 0x01, 0x79, 0x22, 0x08, 0x49, 0x64,
    0x65, 0x6e, 0x74, 0x69, 0x74, 0x79, 0x12, 0x08, 0x69, 0x64, 0x65, 0x6e, 0x74, 0x69, 0x74, 0x79,
    0x5a, 0x17, 0x0a, 0x01, 0x78, 0x12, 0x12, 0x0a, 0x10, 0x08, 0x01, 0x12, 0x0c, 0x0a, 0x02, 0x08,
    0x01, 0x0a, 0x02, 0x08, 0x10, 0x0a, 0x02, 0x08, 0x60, 0x62, 0x17, 0x0a, 0x01, 0x79, 0x12, 0x12,
    0x0a, 0x10, 0x08, 0x01, 0x12, 0x0c, 0x0a, 0x02, 0x08, 0x01, 0x0a, 0x02, 0x08, 0x10, 0x0a, 0x02,
    0x08, 0x60, 0x42, 0x02, 0x10, 0x0d,
];

/// An ONNX graph over a float `[1, 16, 96]` input that answers one float
/// that is never a number: the sum of the window, less itself, divided by
/// itself, which is 0 / 0. It is a head's shape, a window in and one value
/// out, and every score of it is NaN. Its text form:
///
/// ```text
/// ir_version: 8
/// opset_import { version: 13 }
/// graph {
///   name: "nan"
///   node { input: "x" output: "s" op_type: "ReduceSum"
///          attribute { name: "keepdims" i: 0 type: INT } }
///   node { input: "s" input: "s" output: "z" op_type: "Sub" }
///   node { input: "z" input: "z" output: "y" op_type: "Div" }
///   input { name: "x" type { tensor_type { elem_type: 1
///     shape { dim { dim_value: 1 } dim { dim_value: 16 } dim { dim_value: 96 } } } } }
///   output { name: "y" type { tensor_type { elem_type: 1 shape { } } } }
/// }
/// ```
pub const A_HEAD_ANSWERING_NO_NUMBER: &[u8] = &[
    0x08, 0x08, 0x3a, 0x6f, 0x0a, 0x22, 0x0a, 0x01, 0x78, 0x12, 0x01, 0x73, 0x22, 0x09, 0x52, 0x65,
    0x64, 0x75, 0x63, 0x65, 0x53, 0x75, 0x6d, 0x2a, 0x0f, 0x0a, 0x08, 0x6b, 0x65, 0x65, 0x70, 0x64,
    0x69, 0x6d, 0x73, 0x18, 0x00, 0xa0, 0x01, 0x02, 0x0a, 0x0e, 0x0a, 0x01, 0x73, 0x0a, 0x01, 0x73,
    0x12, 0x01, 0x7a, 0x22, 0x03, 0x53, 0x75, 0x62, 0x0a, 0x0e, 0x0a, 0x01, 0x7a, 0x0a, 0x01, 0x7a,
    0x12, 0x01, 0x79, 0x22, 0x03, 0x44, 0x69, 0x76, 0x12, 0x03, 0x6e, 0x61, 0x6e, 0x5a, 0x17, 0x0a,
    0x01, 0x78, 0x12, 0x12, 0x0a, 0x10, 0x08, 0x01, 0x12, 0x0c, 0x0a, 0x02, 0x08, 0x01, 0x0a, 0x02,
    0x08, 0x10, 0x0a, 0x02, 0x08, 0x60, 0x62, 0x0b, 0x0a, 0x01, 0x79, 0x12, 0x06, 0x0a, 0x04, 0x08,
    0x01, 0x12, 0x00, 0x42, 0x02, 0x10, 0x0d,
];

/// An ONNX graph over a float `[1, 22, 96]` input that answers one float, the
/// sum of the 96 values of its window's oldest embedding. A head of the shape
/// scored, whose every score can be computed by hand from the window it was
/// given. Its text form is that of the crate's private `oldest_of` with `W`
/// 22, the name `oldest_of_22`.
pub const A_HEAD_OF_22: &[u8] = &oldest_of::<{ oldest_of_len(22) }>(22);

/// [`A_HEAD_OF_22`]'s graph with a window of 1 declared for its input, the
/// name `oldest_of_1`.
pub const A_HEAD_OF_1: &[u8] = &oldest_of::<{ oldest_of_len(1) }>(1);

/// [`A_HEAD_OF_22`]'s graph with a window of 41 declared for its input, the
/// name `oldest_of_41`.
pub const A_HEAD_OF_41: &[u8] = &oldest_of::<{ oldest_of_len(41) }>(41);

/// [`A_HEAD_OF_22`]'s graph with a window of 42 declared for its input, the
/// name `oldest_of_42`.
pub const A_HEAD_OF_42: &[u8] = &oldest_of::<{ oldest_of_len(42) }>(42);

/// [`A_HEAD_OF_22`]'s graph with a window of 48 declared for its input, the
/// name `oldest_of_48`.
pub const A_HEAD_OF_48: &[u8] = &oldest_of::<{ oldest_of_len(48) }>(48);

/// [`A_HEAD_OF_22`]'s graph with its window left open: its input is declared
/// `[1, w, 96]`, a dimension of no fixed size. Its text form:
///
/// ```text
/// ir_version: 8
/// opset_import { version: 9 }
/// graph {
///   name: "oldest_of_open"
///   node { input: "x" output: "o" op_type: "Slice"
///          attribute { name: "starts" ints: 0 type: INTS }
///          attribute { name: "ends" ints: 1 type: INTS }
///          attribute { name: "axes" ints: 1 type: INTS } }
///   node { input: "o" output: "y" op_type: "ReduceSum"
///          attribute { name: "keepdims" i: 0 type: INT } }
///   input { name: "x" type { tensor_type { elem_type: 1
///     shape { dim { dim_value: 1 } dim { dim_param: "w" } dim { dim_value: 96 } } } } }
///   output { name: "y" type { tensor_type { elem_type: 1 shape { } } } }
/// }
/// ```
pub const A_HEAD_OF_AN_OPEN_WINDOW: &[u8] = &[
    0x08, 0x08, 0x3a, 0x93, 0x01, 0x0a, 0x36, 0x0a, 0x01, 0x78, 0x12, 0x01, 0x6f, 0x22, 0x05, 0x53,
    0x6c, 0x69, 0x63, 0x65, 0x2a, 0x0d, 0x0a, 0x06, 0x73, 0x74, 0x61, 0x72, 0x74, 0x73, 0x40, 0x00,
    0xa0, 0x01, 0x07, 0x2a, 0x0b, 0x0a, 0x04, 0x65, 0x6e, 0x64, 0x73, 0x40, 0x01, 0xa0, 0x01, 0x07,
    0x2a, 0x0b, 0x0a, 0x04, 0x61, 0x78, 0x65, 0x73, 0x40, 0x01, 0xa0, 0x01, 0x07, 0x0a, 0x22, 0x0a,
    0x01, 0x6f, 0x12, 0x01, 0x79, 0x22, 0x09, 0x52, 0x65, 0x64, 0x75, 0x63, 0x65, 0x53, 0x75, 0x6d,
    0x2a, 0x0f, 0x0a, 0x08, 0x6b, 0x65, 0x65, 0x70, 0x64, 0x69, 0x6d, 0x73, 0x18, 0x00, 0xa0, 0x01,
    0x02, 0x12, 0x0e, 0x6f, 0x6c, 0x64, 0x65, 0x73, 0x74, 0x5f, 0x6f, 0x66, 0x5f, 0x6f, 0x70, 0x65,
    0x6e, 0x5a, 0x18, 0x0a, 0x01, 0x78, 0x12, 0x13, 0x0a, 0x11, 0x08, 0x01, 0x12, 0x0d, 0x0a, 0x02,
    0x08, 0x01, 0x0a, 0x03, 0x12, 0x01, 0x77, 0x0a, 0x02, 0x08, 0x60, 0x62, 0x0b, 0x0a, 0x01, 0x79,
    0x12, 0x06, 0x0a, 0x04, 0x08, 0x01, 0x12, 0x00, 0x42, 0x02, 0x10, 0x09,
];

/// The name of an `oldest_of` graph, less the window's digits.
const NAME_STEM: &[u8] = b"oldest_of_";

/// The two nodes of an `oldest_of` graph, each a `GraphProto.node` field
/// (tag `0x0a`) and its length: the `Slice` of the first row, then the
/// `ReduceSum` without keepdims.
const NODES: &[u8] = &[
    0x0a, 0x36, 0x0a, 0x01, 0x78, 0x12, 0x01, 0x6f, 0x22, 0x05, 0x53, 0x6c, 0x69, 0x63, 0x65, 0x2a,
    0x0d, 0x0a, 0x06, 0x73, 0x74, 0x61, 0x72, 0x74, 0x73, 0x40, 0x00, 0xa0, 0x01, 0x07, 0x2a, 0x0b,
    0x0a, 0x04, 0x65, 0x6e, 0x64, 0x73, 0x40, 0x01, 0xa0, 0x01, 0x07, 0x2a, 0x0b, 0x0a, 0x04, 0x61,
    0x78, 0x65, 0x73, 0x40, 0x01, 0xa0, 0x01, 0x07, 0x0a, 0x22, 0x0a, 0x01, 0x6f, 0x12, 0x01, 0x79,
    0x22, 0x09, 0x52, 0x65, 0x64, 0x75, 0x63, 0x65, 0x53, 0x75, 0x6d, 0x2a, 0x0f, 0x0a, 0x08, 0x6b,
    0x65, 0x65, 0x70, 0x64, 0x69, 0x6d, 0x73, 0x18, 0x00, 0xa0, 0x01, 0x02,
];

/// The graph's input `x`, a `GraphProto.input` field (tag `0x5a`) of 23
/// bytes, up to the `dim_value` of its second dimension, the window, which
/// follows as one varint byte.
const INPUT_TO_WINDOW: &[u8] = &[
    0x5a, 0x17, 0x0a, 0x01, 0x78, 0x12, 0x12, 0x0a, 0x10, 0x08, 0x01, 0x12, 0x0c, 0x0a, 0x02, 0x08,
    0x01, 0x0a, 0x02, 0x08,
];

/// The rest of the input, its third dimension of 96, and the graph's output
/// `y`, a float of no dimensions (tag `0x62`).
const INPUT_REST_AND_OUTPUT: &[u8] = &[
    0x0a, 0x02, 0x08, 0x60, 0x62, 0x0b, 0x0a, 0x01, 0x79, 0x12, 0x06, 0x0a, 0x04, 0x08, 0x01, 0x12,
    0x00,
];

/// The digits of `window` in decimal: 1 to 3 of them for a window below 128.
const fn digits(window: u8) -> usize {
    if window >= 100 {
        3
    } else if window >= 10 {
        2
    } else {
        1
    }
}

/// The length of the graph's body: the nodes, the name with its tag and
/// length, the input with its window, and the output.
const fn graph_len(window: u8) -> usize {
    NODES.len()
        + 2
        + NAME_STEM.len()
        + digits(window)
        + INPUT_TO_WINDOW.len()
        + 1
        + INPUT_REST_AND_OUTPUT.len()
}

/// The length of [`oldest_of`]'s bytes for `window`: `ir_version`, the graph
/// field's tag and two-byte length, the graph, and `opset_import`.
const fn oldest_of_len(window: u8) -> usize {
    2 + 1 + 2 + graph_len(window) + 4
}

/// Copy `bytes` into `out` at `at`, and return the index after them.
const fn put<const LEN: usize>(out: &mut [u8; LEN], at: usize, bytes: &[u8]) -> usize {
    let mut i = 0;
    while i < bytes.len() {
        out[at + i] = bytes[i];
        i += 1;
    }
    at + bytes.len()
}

/// An ONNX graph over a float `[1, W, 96]` input that answers one float, the
/// sum of the 96 values of its window's oldest embedding: a `Slice` of the
/// first row and a `ReduceSum` over what is left, at opset 9, where both take
/// attributes only. `W` is `window`, 1 to 127, so that it is one varint byte;
/// `LEN` is [`oldest_of_len`] of it, and anything else fails the evaluation
/// of the constant that calls this. Its text form:
///
/// ```text
/// ir_version: 8
/// opset_import { version: 9 }
/// graph {
///   name: "oldest_of_W"
///   node { input: "x" output: "o" op_type: "Slice"
///          attribute { name: "starts" ints: 0 type: INTS }
///          attribute { name: "ends" ints: 1 type: INTS }
///          attribute { name: "axes" ints: 1 type: INTS } }
///   node { input: "o" output: "y" op_type: "ReduceSum"
///          attribute { name: "keepdims" i: 0 type: INT } }
///   input { name: "x" type { tensor_type { elem_type: 1
///     shape { dim { dim_value: 1 } dim { dim_value: W } dim { dim_value: 96 } } } } }
///   output { name: "y" type { tensor_type { elem_type: 1 shape { } } } }
/// }
/// ```
const fn oldest_of<const LEN: usize>(window: u8) -> [u8; LEN] {
    assert!(window >= 1 && window < 128, "a window of 1 to 127");
    assert!(LEN == oldest_of_len(window), "LEN is oldest_of_len(window)");
    let graph = graph_len(window);
    assert!(graph >= 128 && graph < 1 << 14, "a two-byte graph length");
    let mut out = [0; LEN];
    // ir_version 8, then the graph field's tag and its length as a varint.
    let mut at = put(
        &mut out,
        0,
        &[
            0x08,
            0x08,
            0x3a,
            (graph as u8 & 0x7f) | 0x80,
            (graph >> 7) as u8,
        ],
    );
    at = put(&mut out, at, NODES);
    // The graph's name, tag 0x12, then its length and `oldest_of_W`.
    at = put(
        &mut out,
        at,
        &[0x12, (NAME_STEM.len() + digits(window)) as u8],
    );
    at = put(&mut out, at, NAME_STEM);
    let mut place = 1;
    let mut d = 1;
    while d < digits(window) {
        place *= 10;
        d += 1;
    }
    while place > 0 {
        at = put(&mut out, at, &[b'0' + window / place % 10]);
        place /= 10;
    }
    at = put(&mut out, at, INPUT_TO_WINDOW);
    at = put(&mut out, at, &[window]);
    at = put(&mut out, at, INPUT_REST_AND_OUTPUT);
    // opset_import { version: 9 }.
    at = put(&mut out, at, &[0x42, 0x02, 0x10, 0x09]);
    assert!(at == LEN, "every byte written");
    out
}
