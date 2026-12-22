Strata-Win7 — Windows 7 / CUDA 11.4 / sm_75 + sm_80 + sm_86
==========================================

Runs the Strata Qwen4-35B-A3B engine on Windows 7 SP1 x64 with the NVIDIA
474.11 driver, behind an OpenAI-compatible server and a local web page.
The shipped weights are Qwen4-35B-A3B GSQ-RCO IQ3_S with the Q8_0 PLE table;
see MODEL.txt for source and licence.

Requirements
------------
- Windows 7 SP1 x64
- NVIDIA sm_75 / sm_80 / sm_86 GPU, driver 474.11; the RTX 3060 12 GB and
  RTX A4000 16 GB (sm_86) are the reference cards. Other architectures are
  compiled in but have not been tested on physical GPUs.
- The CUDA 11.4 runtime DLLs shipped in this folder
- About 41 GB of model files (18.0 GB model + 21.76 GB PLE table + 1.1 GB
  picture encoder and drafter) and 32 GB or more of system RAM; the PLE table
  is read from disk and does not stay in RAM

Quick start
-----------
1. Keep this folder together: strata-server.exe, strata-engine.exe,
   strata-vision.exe, web/, the CUDA DLLs and strata.toml.
2. The model files live in this folder:
     trunk40.gguf          the 40-block trunk view (GSQ-RCO IQ3_S)
     pack-trunk40/         the native pack (index, dense blobs, ...)
     ple-Q8_0.gguf         the PLE table at Q8_0 (21.76 GB)
     expert-profile.bin    expert-cache profile (40 layers x 256 experts)
     mmproj-BF16.gguf      image encoder weights (needed for picture input)
     qwen4-35b-a3b-dflash2.q4_0-selq4.pack, draft_vocab.bin
                           the DFlash2 drafter, used on all four VRAM profiles
   All paths in strata.toml are relative to that file, so the folder can be
   moved as a whole.
3. Pick the configuration for your card and run it:
     start.bat              the default, sized for 16 GB
     start-16g.bat          RTX A4000 16 GB
     start-12g.bat          RTX 3060 12 GB (development reference)
     start-8g.bat           8 GB cards
     start-6g.bat           6 GB cards
   Each one is a two-line script: strata-server.exe --config profiles\strata-XXg.toml
4. Open:
     http://127.0.0.1:8080/            chat (Chinese by default; About > Settings
                                       switches the language)
     http://127.0.0.1:8080/monitor.html  request log and hardware monitor
     http://127.0.0.1:8080/health      health
   OpenAI clients use http://127.0.0.1:8080/v1.

Notes
-----
- Native (IQ) packs need engine arg --spec >= 2; all four profiles enable the
  DFlash2 drafter with --spec 8 on 12 GB / 16 GB and --spec 4 on 6 GB / 8 GB.
  6g and 8g omit vram_reserve_mib on purpose so the engine's small-card auto
  reserve sizing stays active (an explicit value turns it off).
- Picture input needs both the engine flag --vision (no argument, already set)
  and the [vision] section pointing at strata-vision.exe + mmproj-BF16.gguf;
  both are on in every profile.
- The server binds to 127.0.0.1 by default. If you expose it to the network,
  set an API key (--api-key, [server] api_keys, or api_key_env).
- Engine stderr goes to logs/engine.log next to the executables; the sessions/
  folder holds the conversation spill and can be deleted when the server is down.
- Keep cudart64_110.dll, cublas64_11.dll and cublasLt64_11.dll beside the exe.
- A few start-up notes in logs/engine.log are harmless: "large pages refused
  ... VirtualAlloc error 1314" means the account lacks the Lock pages in
  memory privilege (grant it in secpol.msc to remove the note; the engine
  falls back to 4 KB pages), and "strata aux cpus: not available on this
  system" is a Linux-only feature.
- SHA256SUMS lists every shipped file; check it with sha256sum -c SHA256SUMS.
  logs/ and the contents of sessions/ are runtime output and are not listed.

License
-------
GPL-3.0-only. Third-party notices are in NOTICE.
