- The build fetches ONNX Runtime again. The GitHub release archive it was
  pinned to is gone, so a fresh checkout could not build anything that links
  ONNX Runtime. It now takes the same 1.24.2 linux x86_64 library, byte for
  byte, from the `com.microsoft.onnxruntime:onnxruntime` jar on Maven
  Central, by checksum.
