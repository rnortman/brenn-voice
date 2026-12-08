"""onnxruntime_jar: one platform's ONNX Runtime library, from its Maven jar."""

# Everything of the jar but the library and its notices.
_DROPPED = [
    "GIT_COMMIT_ID",
    "META-INF",
    "Privacy.md",
    "ai",
]

def _onnxruntime_jar_impl(rctx):
    rctx.download(
        url = rctx.attr.urls,
        sha256 = rctx.attr.sha256,
        output = "onnxruntime.jar",
    )

    # The jar holds the library under one name; the link needs
    # libonnxruntime.so and the loader its soname, libonnxruntime.so.1. Each
    # extraction lays it under one of them, as a regular file.
    for name in ["libonnxruntime.so", "libonnxruntime.so.1"]:
        rctx.extract(
            "onnxruntime.jar",
            rename_files = {rctx.attr.library: "lib/" + name},
        )
    rctx.delete("onnxruntime.jar")
    for entry in _DROPPED:
        rctx.delete(entry)
    rctx.file("BUILD.bazel", rctx.read(rctx.attr.build_file))

onnxruntime_jar = repository_rule(
    implementation = _onnxruntime_jar_impl,
    doc = "Downloads ONNX Runtime's Maven jar by sha256 and leaves the " +
          "shared library `library` names as lib/libonnxruntime.so and " +
          "lib/libonnxruntime.so.1, its ThirdPartyNotices.txt, and " +
          "`build_file` as the repository's BUILD.bazel.",
    attrs = {
        "build_file": attr.label(
            mandatory = True,
            doc = "The BUILD file to lay over the library.",
        ),
        "library": attr.string(
            mandatory = True,
            doc = "The jar entry of the platform's shared library to keep, " +
                  "as ai/onnxruntime/native/linux-x64/libonnxruntime.so.",
        ),
        "sha256": attr.string(
            mandatory = True,
            doc = "The sha256 of the jar.",
        ),
        "urls": attr.string_list(
            mandatory = True,
            doc = "Mirrors serving the same bytes, tried in order.",
        ),
    },
)
