Strata-Win7
===========

Target: Windows 7 SP1 x64, NVIDIA RTX 3060 12GB (sm_86), driver 474.11,
CUDA 11.4 runtime DLLs included in this package.

Quick start
-----------

1. Install NVIDIA 474.11 for Windows 7 x64.
2. Put the model files in a folder, e.g. D:\models\Qwen4-35B-A3B.
   Edit the strata.toml beside the exe: set [model] dir and the file names in
   [engine]; the server reads it automatically.
3. Run:

   strata-server.exe

   (or: strata-server.exe --model-dir D:\models\Qwen4-35B-A3B --port 8080)

4. Open http://127.0.0.1:8080/health and use the OpenAI API at
   http://127.0.0.1:8080/v1.

Notes
-----

- DFlash2 is compiled in but MTP is the default drafter. DFlash2 needs a pack
  and about 1.2 GiB of extra VRAM; enable it explicitly with engine args.
- The server binds to 127.0.0.1 by default. If you expose it, set an API key.
- Logs are written next to the executables unless --log-file is given.
- Keep cudart64_110.dll, cublas64_11.dll and cublasLt64_11.dll beside the exe.

License
-------

MIT for this project. See LICENSE and NOTICE. Model weights are not included.
