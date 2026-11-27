"""deb_archive: a Debian binary package, fetched by checksum and unpacked."""

def _deb_archive_impl(rctx):
    rctx.download(
        url = rctx.attr.urls,
        sha256 = rctx.attr.sha256,
        output = "pkg.deb",
    )
    rctx.extract("pkg.deb", output = "deb")
    rctx.extract("deb/data.tar.xz")
    rctx.delete("pkg.deb")
    rctx.delete("deb")
    rctx.file("BUILD.bazel", rctx.read(rctx.attr.build_file))

deb_archive = repository_rule(
    implementation = _deb_archive_impl,
    doc = "Downloads a .deb by sha256, unpacks its data.tar.xz at the " +
          "repository root and writes `build_file` as the repository's " +
          "BUILD.bazel.",
    attrs = {
        "build_file": attr.label(
            mandatory = True,
            doc = "The BUILD file to lay over the unpacked package.",
        ),
        "sha256": attr.string(
            mandatory = True,
            doc = "The sha256 of the .deb file.",
        ),
        "urls": attr.string_list(
            mandatory = True,
            doc = "Mirrors serving the same bytes, tried in order.",
        ),
    },
)
