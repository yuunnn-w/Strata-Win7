Strata-Win7 — Windows 7 / CUDA 11.4 / sm_86
==========================================

Runs the Strata Qwen4-35B-A3B engine on Windows 7 SP1 x64 with the NVIDIA
474.11 driver, behind an OpenAI-compatible server and a local web page.
The shipped weights are Qwen4-35B-A3B GSQ-RCO IQ3_S with the Q8_0 PLE table;
see MODEL.txt for source and licence.

Requirements
------------
- Windows 7 SP1 x64
- NVIDIA RTX 3060 12 GB or RTX A4000 16 GB (sm_86), driver 474.11
- The CUDA 11.4 runtime DLLs shipped in this folder

Quick start
-----------
1. Keep this folder together: strata-server.exe, strata-engine.exe,
   strata-vision.exe, web/, the CUDA DLLs and strata.toml.
2. Put the model files in this same folder (or edit strata.toml to point at
   them):
     trunk40.gguf          the 40-block trunk view (GSQ-RCO IQ3_S)
     ple-Q8_0.gguf         the PLE table at Q8_0 (21.76 GB)
     pack-trunk40/         the native pack (index.txt, dense.bin, ...)
     expert-profile.bin    optional expert-cache profile
     mmproj-BF16.gguf      optional, for pictures
   All engine paths in strata.toml are relative to this file, so the folder can
   be moved as a whole.
3. Run:
     strata-server.exe
4. Open:
     http://127.0.0.1:8080/            chat
     http://127.0.0.1:8080/monitor.html monitoring
     http://127.0.0.1:8080/health      health
   OpenAI clients use http://127.0.0.1:8080/v1.

Notes
-----
- Native (IQ) packs need engine arg --spec 2 (already set in strata.toml).
- The server binds to 127.0.0.1 by default. If you expose it to the network,
  set an API key (--api-key, [server] api_keys, or api_key_env).
- Engine stderr goes to logs/engine.log next to the executables.
- Keep cudart64_110.dll, cublas64_11.dll and cublasLt64_11.dll beside the exe.

License
-------
GPL-3.0-only. Third-party notices are in NOTICE.
