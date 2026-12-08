# 实验记录

记录日期、环境、命令、结果。不要写未实际执行的测量。

---

## 2026-12-08：CUDA 11.4 构建可行性

### 环境

```text
Host OS:        Windows 10/11 x64（构建机）
GPU:            NVIDIA GeForce RTX 3060 12GB（sm_86），驱动 621.47（构建机）
CUDA:           11.4.2 / V11.4.120（另有 13.4，仅用于对比）
MSVC:           VS2019 Build Tools 16.11 / 14.29.30133
CMake:          4.4.5（官方安装版）
Ninja:          独立副本（避免 w64devkit 的 ld/windres 污染）
Rust:           1.98.1 stable；nightly 已安装
Python:         3.14.6（仅工具）
```

### 上游

```text
repo:    https://github.com/Niko1221/Strata.git
tag:     v0.2.29
commit:  3f72fa282604d2405e00a73c928c5076bc0c0df0
engine:  0.1.77
```

### 构建配置

```text
CMAKE_CUDA_ARCHITECTURES=86
CMAKE_CUDA_STANDARD=17
STRATA_ENABLE_CUDA=ON
STRATA_BUILD_TESTS=OFF
STRATA_NATIVE_EXPERTS=ON
STRATA_PORTABLE=ON
STRATA_BUILD_INKLING=OFF
STRATA_BUILD_INKLING2=OFF
STRATA_BUILD_HY4_FLASH=OFF
STRATA_BUILD_HY4=OFF
CMAKE_CUDA_FLAGS=--pre-include=<...>/cuda11_compat.hpp
```

### 结果

- 配置成功。
- `strata.exe` 链接成功，约 95,009,792 字节。
- `strata-device.exe` 链接成功。
- `strata.exe --help` 正常打印参数。
- `strata-device --list-devices`：

```text
device 0: NVIDIA GeForce RTX 3060
  compute capability 8.6, 12.0 GiB
```

### 依赖审计

`dumpbin /dependents strata.exe`：

```text
cudart64_110.dll
cublas64_11.dll
KERNEL32.dll
ADVAPI32.dll
```

`dumpbin /imports`：

```text
cudart64_110.dll  -> KERNEL32.dll
cublas64_11.dll   -> cublasLt64_11.dll, KERNEL32.dll
cublasLt64_11.dll -> KERNEL32.dll
```

`strata.exe` 中发现两个 Win10 CPU Sets API：

```text
SetThreadSelectedCpuSets
GetSystemCpuSetInformation
```

结论：Win7 需要 CPU Sets 回退补丁；CUDA DLL 目前未发现 UCRT/Win8+ 依赖（仍需 YY.Depends.Analyzer 逐函数确认）。

### 编译错误与修复

| 文件 | 错误 | 修复 |
|---|---|---|
| `pdl.hpp` | `cudaLaunchConfig_t` / `cudaLaunchAttribute` undefined | `CUDART_VERSION >= 12000` 保护 |
| `sampler.cu` | cluster API undefined | CUDA < 12 直接返回 false |
| `qsa_select.cu` / `fused_gr.cu` / `native_bf16.cu` / `mla_latent_attn.cu` / `verify_kernels.cu` | cluster API | `cuda11_compat.hpp` 提供类型/回退 |
| `qsa_decode_attn.cu` | `__grid_constant__` undefined | CUDA < 11.7 退化为 `const` |
| `qsa_prompt_attn.cu` | 局部 constexpr 在 lambda 中不可求值 | `if constexpr (KV_MODE == 1 && PF)` |
| `fused_gr.cu` | `cudaGraphInstantiate(..., flags)` 参数不足 | `cudaGraphInstantiateWithFlags` |
| `verify.cpp` | 节点优先级 API 不存在 | 条件编译 |
| `vmm.cpp` / `expert_cache.cpp` | `cudaDriverEntryPointQueryResult` 不存在 | 三参数 `cudaGetDriverEntryPoint` 分支 |
| `remote_experts.cpp` | `cudaInitDevice` 不存在 | `cudaSetDevice` + `cudaSetDeviceFlags` |
| `session.cpp` / `mtp.cpp` / `q36_engine.cu` | graph instantiate | `WithFlags` |
| `pinned.cu` | constexpr 在 lambda 中捕获 | `static constexpr` |
| `iq_kernels.cu` | C++20 模板 lambda | C++17 泛型 lambda + `s26_expand` |
| `moe_fused_iq.cu` | `if constexpr` 在 lambda 中不可求值 | `enum : bool` 常量 |
| `prefill.cpp` | MSVC 19.29 解析 range-for 初始化器 lambda 失败 | lambda 提前到命名变量 |
| `gdn_tc.cuh` | ptxas 不认识 `movmatrix` | 两次 warp shuffle 的 8x8 b16 转置 |

### DFlash2 定位过程

1. `dflash2.cu` 单独编译：`nvcc error : 'cicc' died with status 0xC0000005 (ACCESS_VIOLATION)`。
2. 尝试 `-O1`、`-G`、去掉 top-k 的 `#pragma unroll`、去掉兼容头强制包含：仍崩溃。
3. 截断为“仅设备代码”：编译成功，说明崩溃在 host 半。
4. 按 host 函数前缀逐个启用：`p02` 开始崩溃，定位到 `df2_attn_tc_env_ok()`。
5. 该函数使用静态局部 lambda：
   ```cpp
   static const bool ok = [] { ... }();
   ```
   改为普通辅助函数后，完整文件编译通过。
6. 重新构建 `strata.exe`（DFlash2 启用），链接成功。

### 结论

- CUDA 11.4 + sm_86 的编译/链接可行。
- 主要补丁集中在 CUDA 12 启动 API、C++17 语法、`movmatrix`、一个 nvcc 静态 lambda bug。
- DFlash2 已编译；运行时待验证。
- Win7 剩余阻塞：CPU Sets 静态导入、VC-LTL5/YY-Thunks（Rust hello world 已验证）、Rust 外壳 Win7 构建、真机测试。

### 未验证

- 真实 Qwen4 模型推理（需要 13GB+ 权重）。
- Win7 真机启动/推理。
- 引擎的 YY.Depends.Analyzer 零缺失（当前 3 个 CPU Sets 已知缺口；Rust hello world 报告为空）。
- Rust 外壳（非 hello world）的 Win7 构建。
- DFlash2 运行时正确性/性能。
- cublas 在 474.11 驱动上的实际性能。

---

## 2026-12-08：补丁系列可复现性

- 4 个补丁在干净 clone（commit `3f72fa2`）上 `git apply --check` 全部通过。
- 干净 clone + 补丁 + 上述 CMake 配置可成功构建 `strata.exe`（结果见构建日志）。
- 补丁列表：
  - `0001-cuda11-api-compat.patch`
  - `0002-cxx17-compat.patch`
  - `0003-gdn-movmatrix-fallback.patch`
  - `0004-dflash2-enable.patch`

---

## 待补充

- Win7 CPU Sets 回退后的导入审计。
- Rust 外壳 Win7 构建日志（hello world 已成功）。
- 真实模型冒烟：模型名、量化、上下文、显存、首 token、decode tok/s。
- Win7 真机：驱动、CUDA DLL、启动、推理、事件日志。
- 引擎 YY.Depends.Analyzer 零缺失报告（当前 3 个已知 CPU Sets 缺口）。


---

## 2026-12-08：Rust 外壳与 OpenAI 冒烟

- Rust workspace 编译、单元测试通过（`cargo test`）。
- `cargo build --release --locked` 产出 `strata-server.exe`（约 3.0 MB）。
- 本地启动 mock 模式，验证：
  - `GET /health` → 200，`engine.mode="mock"`，`context=32768`；
  - `GET /v1/models` → OpenAI 模型列表；
  - `POST /v1/chat/completions` 非流式 → 标准 `chat.completion` JSON；
  - `POST /v1/chat/completions` 流式 → `chat.completion.chunk` + `[DONE]`。
- 该结果只验证 HTTP/SSE/协议骨架；真实 tokenizer/引擎在 M3 接入。

## 2026-12-08：补丁系列最终形态

- 补丁从 5 个精简为 4 个：CMake profile 改为 `build-engine.ps1` 的 `-D` 参数，不再修改上游 CMake。
- 干净 clone + 4 个补丁 + CUDA 11.4 构建成功（DFlash2 启用）。


## 2026-12-08：Qwen4 q4_lite 几何构建

- 在同一份打补丁的上游树上追加 `-DSTRATA_GEOMETRY=q4_lite`（Qwen4-35B-A3B 的编译形状）。
- 配置/编译/链接成功：`strata.exe` 约 98.6 MB（比 flash_next 的 95 MB 更大，q4_lite 额外编译了 Qwen4/GDN/loop 相关代码）。
- `strata.exe --help` 退出码 0。
- 该构建仍使用 CUDA 11.4.2 + MSVC 14.29 + C++17 + sm_86；CPU Sets 的三个 Win10 导入仍需 M2 处理。
- 结论：GGUF 路径的**编译**已走通；真实 Qwen4 权重推理、MTP/DFlash2 运行时和 3060 性能仍待验证。

---

## 待补充：A4000 16GB

- 最终目标为 RTX A4000 16GB（sm_86）；当前验证机为 RTX 3060 12GB。
- 需要在 A4000 上验证：驱动 474.11 的 INF 支持、Qwen4 权重加载、显存占用、decode/首 token、`quant_quality.py` 的 IQ3_S vs UD-Q4_K_XL 对比。

---

## 2026-12-08：上游 Server 能力与引擎协议核对（静态分析）

- 上游 `terminal/serve/server.py`（10,616 行）、`frontend.py`（3,237 行）、`server_parts/`（约 3,300 行）已通读；端点/字段/流式/工具/思考/结构化/监控/鉴权清单见 `docs/SERVER_PARITY.md`。
- **协议核对结论**：
  - `GEN <max_new> [key=value ...] <id,id,...>`：ids 是**逗号分隔**（`server.py` 的 `','.join(...)`）。
  - `DONE` 是**位置参数**：`DONE <generated> <prompt_tokens> <prompt_ms> <decode_ms> <finish> [<accepted> <offered> <reused> <hits> <lookups> <ram_blobs> <file_blobs> <file_mb> <prompt_read> <offloaded>]`（`_parse_done`）。
  - `LP <logprob> [id:logprob ...]` 紧跟 `T <id>`；`PP` 带进度；`RESUME` 报告复用 tokens。
  - 取消 `STOP`；退出 `QUIT`；VRAM 控制 `VRAM [<reserve_mib> [<device>]]`。
- **当前 Rust 实现与上述不符**：`process.rs` 用空格拼 ids，`protocol.rs` 按 `key=value` 解析 `DONE`。这不是推测，是上游源码的明确行为；M3 必须先重写协议层并加 fixture。
- **Golden 资产**：上游 `terminal/tests/data/qwen4/golden.json` 有 15 组 Qwen4 模板/分词用例（含 tools/thinking/image），可作为 Rust tokenizer/chat 的硬门禁。
- **网页基线**：上游 `terminal/serve/web/`（MIT）已含对话/监控/i18n/KaTeX/字体；本项目决定改编而非重写，详见 `docs/WEBUI.md`。

## 待补充：真实引擎协议冒烟

- 用 `strata.exe --serve` + 真实/ mock 模型，验证：
  - `GEN` 逗号 ids 被接受；
  - `DONE` 位置字段解析；
  - `LP` 行与 `T` 的同 flush；
  - `STOP` 后 `DONE cancel`，下一个请求正常；
  - `VRAM` 命令返回 `expert_slots/expert_cache_mib/vram_free_mib`。
- 该实验尚未运行；完成后把命令、输出片段、引擎版本记录到本节。

## 2026-12-09：Win7 三个二进制的 CRT/API 审计（M2 收尾）

**目标**：确认 `strata.exe`、`strata-vision.exe`、`strata-server.exe` 在 Win7 SP1 上可加载。

**链接方式**

- `strata.exe`：CMake 构建时通过 `-DCMAKE_EXE_LINKER_FLAGS` 注入
  `/LIBPATH:<assets>/win7/vc-ltl/x64 /NODEFAULTLIB:kernel32.lib <YY_Thunks_for_Win7.obj> kernel32.lib`。
- `strata-vision.exe`：同上，另加 `-DCMAKE_MSVC_RUNTIME_LIBRARY=MultiThreaded`（静态 C++ 运行库）。
  /MD 时它仍导入 `MSVCP140.dll`；改成 /MT 后消失。
- `strata-server.exe`：nightly + `-Z build-std=std,panic_abort --target x86_64-win7-windows-msvc`，
  `build.rs` 在 `STRATA_WIN7_LTL=1` 时注入同样的链接参数。

**结果（dumpbin /imports）**

| 二进制 | 导入 DLL |
|---|---|
| `strata.exe` | KERNEL32, ADVAPI32, cublas64_11, cudart64_110, msvcrt |
| `strata-vision.exe` | KERNEL32, msvcrt |
| `strata-server.exe` | KERNEL32, ADVAPI32, WS2_32, ntdll, msvcrt |

无 `api-ms-win-*`、无 UCRT、无 `VCRUNTIME140`/`MSVCP140`。`win7_audit.py` findings 为空；
`YY.Depends.Analyzer /Target:6.1.7600 /IgnoreReady` 的 KERNEL32 段没有条目（只列出无法分析的
cublas/cudart 导入）。Analyzer 在 Git Bash 下要把 `MSYS_NO_PATHCONV=1 MSYS2_ARG_CONV_EXCL='*'`
置上，否则 `/Target:` 会被当成路径。

**CPU Sets**：0005 补丁后，`dumpbin /imports | findstr CpuSet` 无输出；回退的
`GetThreadGroupAffinity` 路径用独立 cl 程序验证过（pin core 2 → mask 0x4 → 恢复 0xffffff）。

**Web/HTTP**：真实 Qwen4 tokenizer（fixture GGUF）+ Python mock 引擎的 5 个 axum e2e 测试通过：
非流式、SSE、思考/正文分离、工具调用、health/models。Playwright 驱动真实 Chrome 打开
`http://127.0.0.1:8099/` 与 `/monitor.html`：无 JS 错误，能发消息并显示回复。

## 2026-12-09：0.2.0 `strata-q4-lite` 在 CUDA 11.4 / MSVC 19.29 下的 compile spike

**命令**：`tools/build-q4lite-spike.ps1`（configure + 构建 `strata-q4-lite` 目标）。

**结果**：链接成功，`build/q4lite/strata-q4-lite.exe` 约 110.9 MB；`strata-q4-lite 0.1.77` 可启动。

**必须的修改（已固化为 `patches/0006-q4lite-cuda11.patch`）**

1. `cudaGraphInstantiate(&exec, graph, 0)`（CUDA 12 的 3 参形式）→ `cudaGraphInstantiateWithFlags`，共 8 处
   （`q4_engine.cu` 7 处、`q4_mtp.cu` 1 处）。
2. `cuda_fp8.h`（CUDA 11.8+）→ 新增 `engine/include/strata/cuda/fp8_soft.hpp`：软件 E4M3
   （构造/转 float），`q4_qsa_bw.cu` 用 `CUDART_VERSION` 条件包含。FP8 scorer 是 opt-in
   （`STRATA_BW_Q4_QSA_FP8`，默认关），sm_86 不会走到。
3. `cuda11_compat.hpp` 的 `cudaLaunchKernelEx` 含 `<<<>>>`（nvcc 专有）→ `__CUDACC__` 分支，
   host 编译器得到返回 `cudaErrorNotSupported` 的 stub。
4. `src/q4lite/CMakeLists.txt` 末尾新增 `Q4LITE_WIN7_COMPAT` 块：`include_directories(CUDAToolkit_INCLUDE_DIRS)`、
   `/FI<cuda11_compat.hpp>`、`/EHsc`。`-DQ4LITE_WIN7_COMPAT=<abs path>` 由构建脚本传入。
5. `q4_serve_batch.hpp` 的 `Sl`（函数内局部类）→ 命名空间作用域；`GenReq` 限定为 `serve_detail::GenReq`。
   MSVC 19.29 在 C++20 下用 `std::construct_at` 拒绝函数局部类做 `std::vector` 元素。
6. 构建侧：CUDA 17 标准、`cuda11_compat.hpp` 预包含、`Q4LITE_VENDORED_ZSTD=ON`（不依赖系统 zstd）。

**Win7 链接结果**：再加 `-DCMAKE_MSVC_RUNTIME_LIBRARY=MultiThreaded` 与 VC-LTL5/YY-Thunks 链接参数后，
`strata-q4-lite.exe` 的导入仅 `KERNEL32.dll`、`cudart64_110.dll`，`win7_audit.py` findings 为空。

**未做**：真实 `.strata` 权重加载、显存/速度、Rust 侧 `EngineKind::Q4Lite` 与 `BGEN` 批处理协议。
这些是 0.2.0 的后续工作；本次结论是**编译、链接与 Win7 导入路径已通**。

## 2026-12-09：真实 Qwen4-35B-A3B 权重的准备与引擎启动（GPU 不可用）

- ModelScope 直连（无代理）下载 `unsloth/Qwen4-35B-A3B-GGUF` 的 UD-IQ3_XXS 两片 + mmproj，总计约 29.6 GB，
  速度约 18–30 MB/s。
- `qwen4_split_gguf.py`：1021 张量、trunk 40（MTP 块 1 个被排除）、320 个 merged tensor 拆分。
- `iq_pack.py --compat-bf16`：dense.bin 809 MB + index.txt + native_experts.txt；专家 blob 仍从 native GGUF 读。
- `make_profile.py --no-base --n-layer 40 --n-expert 256`：10,240 对，81,944 B。
- 引擎参数结论：native IQ pack 必须 `--spec >= 2`，否则：
  `"pack-trunk40 is a native (IQ) pack: it needs --native SHARD1, --spec T (T >= 2) and --prefill CHUNK"`。
  加 `--spec 2` 后参数校验通过，唯一的报错是 CUDA 设备不存在。
- 本机 GPU 状态：`Get-PnpDevice` 报 `CM_PROB_PHANTOM`（RTX 3060 已不在机器上），`strata-device --list-devices`
  输出 `(no GPU device)`。因此本次没有推理数据；GPU 恢复后用 HANDOFF §12.1.1 的 argv 直接重试。
