# Strata (Win7 / CUDA 11.4 / sm_75+sm_80+sm_86)

- Upstream: `Strata <product_version>` (engine `<engine_version>`), commit `<commit>`
- Build: CUDA 11.4.2, MSVC 14.29, CMake 4.4, Rust stable/nightly
- Target: Windows 7 SP1 x64, NVIDIA RTX 3060 12GB (sm_86), driver 474.11

## Verification

- [ ] Engine configured, compiled and linked
- [ ] `strata-device --list-devices` reports sm_86
- [ ] Win7 import audit / YY.Depends.Analyzer: zero entries
- [ ] Rust shell tests pass
- [ ] Model smoke test (if a model was available)
- [ ] Win7 real-machine smoke test (if available)

## Artifacts

- `strata-server.exe` — Rust OpenAI server
- `strata-engine.exe` — patched Strata engine (GGUF)
- `strata-vision.exe` — image encoder (mmproj, CPU reader)
- `cudart64_110.dll`, `cublas64_11.dll`, `cublasLt64_11.dll`
- `SHA256SUMS`

Model weights and `mmproj-BF16.gguf` are provided by the model directory, not this package.

## Notes

DFlash2 is compiled in; MTP is the default drafter. See `docs/ARCHITECTURE.md` for the capability matrix and known limits.
