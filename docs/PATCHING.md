# 补丁与上游更新

本仓库不改上游的推理逻辑，只让它能在 CUDA 11.4 + MSVC 14.29 + C++17 + Windows 7 上编译和运行。
所有改动都在 `patches/` 里，按 `patches/series` 的顺序应用。

## 1. 机制

- `UPSTREAM.lock` 固定上游仓库、tag、commit 和版本号。构建脚本只认这个文件。
- `tools/build-engine.ps1` 先 `git reset --hard <commit>` 回到干净源码，再按 `series` 依次 `git apply`。
  严格应用失败会退回 `--3way` 并明确告警，最终失败就停止构建。
- `tools/patch_doctor.py` 在干净的检出上检查每个补丁能否无 fuzz 应用、补丁头是否齐全、
  关键保护宏是否还在、`git diff --check` 是否干净。CI 每次都会跑它。

生成补丁（在新版上游源码上手工改完之后）：

```bash
git -C .upstream diff -- <这个补丁涉及的文件> > patches/000X-*.patch   # 新文件先 git add -N
```

然后把原来的 `Subject/Upstream-Area/Guard/Why/Remove-When` 头拼回文件最前面。
用脚本写补丁文件时要保证是 LF 换行，CRLF 会让 `git apply` 把每一行都当成带尾随空格。

## 2. 补丁头

每个补丁文件在 diff 之前必须有：

```text
Subject: 一句话说明
Upstream-Area: 涉及的上游路径
Guard: 保护这个改动的宏或条件
Why: 不改会怎样
Remove-When: 上游满足什么条件时可以删掉
```

## 3. 现在的八个补丁

### 0001-cuda11-api-compat

CUDA 12 才有的 launch / graph / driver-entry API。

- 新增 `engine/include/strata/cuda/cuda11_compat.hpp`，只在 `CUDART_VERSION < 12000` 时生效：
  `cudaGraphInstantiate(exec, graph, flags)` 三参重载转发到 `cudaGraphInstantiateWithFlags`；
  `cudaGetDriverEntryPoint(name, ptr, flags, result)` 四参重载补上 11.x 没有的查询结果参数；
  `cudaLaunchConfig_t` / `cudaLaunchAttribute` / `cudaLaunchKernelEx` / cluster occupancy 只在
  `__CUDACC__` 下声明，回退实现用 `<<<>>>` 发射。
- `.cu` 由构建参数 `--pre-include` 注入这个头；宿主 `.cpp`（`session.cpp`、`verify.cpp`、`mtp.cpp`、
  `vmm.cpp`、`expert_cache.cpp`、`dflash2.cpp`、`remote_experts.cpp`）各只加一行 include。
  这样上游新写的调用点保持 CUDA 12 的写法也能编过，通常不需要再打补丁。
- 剩下的个别地方仍然要直接改：`pdl.hpp` 的 host 侧 PDL 路径、`sampler.cu` 的 cluster 采样、
  `qsa_*_attn.cu` 的 `__grid_constant__` 与 lambda 内 constexpr、`fused_gr.cu` 的显式捕获、
  `verify.cpp` 的节点优先级 API。
- CUDA 11.8 才有的 FP8 / BF16 头文件与硬件转换（v0.2.37 起覆盖）：`kv_fp8.hpp` 的 `<cuda_fp8.h>` 只在
  `CUDART_VERSION >= 11080` 下包含，硬件 `__nv_cvt_*` 分支只在它且 `__CUDA_ARCH__ >= 890` 时走，其余走自带的纯整数/浮点
  E4M3 转换（包括
  `kv_fp8x2_to_half2` 的 `__floats2half2_rn` 回退）；`backends/cuda/native_bf16.cuh` 在 `< 11080` 时用
  整数四舍五入转 BF16（与上游 HIP 分支同一个公式）；`core/flag_order.hpp` 补 `#include` 兼容头，因为它用了
  `cudaDriverEntryPointQueryResult` 和四参数 `cudaGetDriverEntryPoint`，被宿主 `.cpp` 间接包含时同样要生效。

### 0002-cxx17-compat

nvcc 11.4 没有 C++20，另外它对 lambda 里引用函数作用域的 `constexpr` 局部量有 bug（会报
"the value of \*this cannot be used as a constant"）。做法是把这类常量改成
`static constexpr`（或在非 lambda 路径用 `enum : bool`），需要参与编译期判断的改成模板参数函数。

- `pinned.cu`、`prefill/kernels.cu`、`dense_i8_tc.cu`、`moe_fused_iq_body.inc`、`whole_stage.inc`、
  `q8_tc_exact_v2.cuh`：核函数作用域的局部 `constexpr` 改 `static constexpr`。新增 `.inc` 或新 kernel
  wrapper 时把它的作用域常量一起改，否则 `if constexpr` 在 lambda 里会报同一个错。
- `iq_kernels.cu`：C++20 的模板 lambda 改成 C++17 泛型 lambda 加 `s26_expand` 辅助；`kStageSplit` 改 `static constexpr`。
- `moe_fused_iq.cu` 与共享的 `.inc`：wrapper（`native_kernel` / `queued_kernel` / `whole_stage_kernel` /
  `native_kernel_dm16`）的 `GU`/`NT`/`F16`/`DM16` 等同样处理，
  lambda 里的 `KLEAN` 改成只看模板参数的 `iq_klean_on<WT, GU, WW, NT, F16>()`，条件必须和上游的
  `KLEAN` 保持完全一致（上游加了 `T_Q2_K` / `T_Q3_K` 就要一起加）。
- `r9700_q4_draft.hpp`：lambda 内的数组界写成完整限定的 `strata::spec::TreePlan16::kMaxT`，
  绕开 MSVC 14.29 把外层局部常量当成捕获成员的问题。
- `prefill.cpp`：range-for 初始化器里的 lambda 提前命名（MSVC 19.29 解析 bug）。

### 0003-gdn-movmatrix-fallback

`gdn_tc.cuh` 里的 `movmatrix.sync.aligned.m8n8.trans.b16` 是 PTX 7.8（CUDA 11.8）才认识的指令，
在 11.4 用两次 `__shfl_sync` 实现同一个 8×8 b16 转置。外层守卫跟着上游（v0.2.37 起上游把它放宽为
`STRATA_GDN_TC_SM80 || STRATA_GDN_TC_SM75`，补丁的内外两层守卫都要跟着放）。

### 0004-dflash2-enable

`dflash2.cu` 里 `df2_attn_tc_env_ok()` 的函数静态局部 lambda 会让 nvcc 11.4 的 `cicc` 崩溃，改成普通
辅助函数。另外提供 `STRATA_WIN7_NO_DFLASH2` 开关和 `dflash2_absent.cpp` 占位，让不需要投机解码的
构建也能链接通过。交付构建不开这个开关，DFlash2 实际启用。

### 0005-win7-cpu-sets

`GetSystemCpuSetInformation`、`GetThreadSelectedCpuSets`、`SetThreadSelectedCpuSets` 是 Windows 10
才有的导出，静态导入会让 Win7 加载器在 `main` 之前就拒绝启动。补丁改成运行时
`GetModuleHandle` + `GetProcAddress`，取不到就用 `GetThreadGroupAffinity` / `SetThreadGroupAffinity`
（Vista 起就有）做可逆的处理器组亲和性绑定；Win10 以上走原来的 CPU Sets 路径，行为不变。
可用性探测会实际调用一次 `GetThreadSelectedCpuSets`，导出存在但返回 `ERROR_NOT_SUPPORTED`
的桩也按不可用处理；CPU Sets 选择被拒绝时同样退回处理器组亲和性，不会让宿主线程留在原地。
`STRATA_WIN7_CPU_AFFINITY=0` 可以整体关掉。

### 0006-q4lite-cuda11

`.strata` 引擎 `strata-q4-lite` 是另一个 C++20 工程，不在交付范围内，但补丁保留，
让它在 CUDA 11.4 / MSVC 19.29 下也能编出来（`fp8_soft.hpp` 顶替 11.8 才有的 `<cuda_fp8.h>`、
函数内定义的 `St`/`Sl` 提到命名空间作用域、给宿主编译器 `/FI` 注入兼容头、补 `/EHsc`）。

### 0007-unbuffered-engine-stderr

引擎的 `main` 本来就把 `stdout` 设成无缓冲（崩溃前的那些行不能丢）。`stderr` 在 MSVC 下一旦是
管道就会块缓冲：服务器把引擎的 stderr 接成管道写进 `logs/engine.log`，于是监控页的会话缓存计数、
调参工具在启动失败时读的日志尾巴都会滞后几 KB 的日志。补丁在同一个位置补上
`std::setvbuf(stderr, nullptr, _IONBF, 0)`，理由与上游那行 `stdout` 完全相同，不加平台分支。

### 0008-layer-major-stage-guard

上游 `engine/src/prefill/prefill.cpp` 的 layer-major 预填充循环 `lm_run` 在专家缓存较小（实测 ≤2,321 槽、暂存 ring 只有 8 槽）时会自动启用。预取循环的节流条件 `pending < max_pending` 可能在当前条目自己的专家 `u` 还没暂存时就退出循环；随后的 `if (stage_of[u] < 0)` 分支假定“未暂存就是常驻显存”，去读 `host_res[e]`。非驻留专家的 `host_res` 是 `-1`，`device_slot(-1)` 返回 `nullptr`，融合 kernel 从 `nullptr + 0x36a80` 读权重越界。这个异步非法访问通常在后面的 PLE 行上传处才报出来（`prefill: the PLE rows' upload failed: an illegal memory access`），长提示下 400，严重时直接把引擎进程打死。

上游开启 layer-major 的条件是非显存专家占比 ≥55%、溢出字节 ≥4 GiB 且提示长度 ≥2 倍分块；6 GB / 8 GB 档的小专家缓存还会被上游“小专家缓存提示路径”直接切进 layer-major，所以这不是边缘情况。

补丁做两件事：预取节流条件永远放行 `staged <= u`（当前专家优先入队）；进入 `stage_of[u] < 0` 分支时先看 `rslot = host_res[...]`，`rslot >= 0` 才按常驻取 `device_slot(rslot)`，否则调 `stage_one(u)` 现场暂存并等待（`stage_one` 内部已经等待 ring 槽上一次的复用事件，安全）。不关闭 layer-major，保留它对小缓存长提示的预填充加速。用 compute-sanitizer 12.8 memcheck 跑过 4K/12K 提示（0 条非法访问），并在 845 / 1477 / 2321 / 5263 槽下用 3,979 / 11,579 / 34,379 token 全新提示实测全部 HTTP 200。

## 4. 不算补丁的东西

构建选项都由 `tools/build-engine.ps1` 通过 `-D` 传入，上游的 `CMakeLists.txt` 保持原样：

| 选项 | 值 |
|---|---|
| `STRATA_GEOMETRY` | `q4_lite`（Qwen4 的形状） |
| `CMAKE_CUDA_STANDARD` | 17 |
| `CMAKE_CUDA_ARCHITECTURES` | `75-real;80-real;86-real;86-virtual` |
| `CMAKE_CUDA_FLAGS` | `--pre-include=<cuda11_compat.hpp>` |
| `STRATA_ENABLE_CUDA` / `STRATA_NATIVE_EXPERTS` / `STRATA_PORTABLE` | ON |
| `STRATA_BUILD_INKLING*` / `STRATA_BUILD_HY4*` / `STRATA_BUILD_TESTS` | OFF |

## 5. 跟着上游更新

```bash
git -C .upstream fetch --tags
python tools/upstream_check.py --fail-on-drift      # 报告最新 tag 与 lock 的差异
# 改 UPSTREAM.lock 到新 tag，然后：
python tools/patch_doctor.py --check
```

`patch_doctor` 报错就按文件重做那一个补丁：在 `.upstream` 里 `git apply --reject` 看哪一节被拒，
回到上游的新代码里重新理解，不要在 `.rej` 上硬拼。判断标准：

- 上游新增了 CUDA 12 的 API 用法 → 优先扩 `cuda11_compat.hpp`，不改业务逻辑。
- 上游重构了被补丁覆盖的函数 → 补丁跟着新结构走，不用宏硬顶。
- 上游修好了某个补丁要解决的问题 → 删掉补丁，并在 `patches/README.md` 记录哪个版本起不再需要。
- 上游删了或改名了文件 → 视为需要人工处理，CI 会失败，不要靠 `--3way` 蒙过去。

编译调试不要盲跑全量 `build-engine.ps1`：它每次都 `reset --hard` + `clean -fdx`，改一行也要全编二三十分钟，
而且 ninja 默认遇到第一个失败就停。建议先用 `vendor/strata` 同样的 CMake 参数在 `.upstream/engine` 上另建一个
开发构建目录（例如 `build/engine-dev`），用 `ninja -k 0` 跑一遍——它会编完所有互不影响的目标并列出**全部**编译错误。
`iq_kernels.cu`、`native_mmvq.cu` 这类大文件要跑十几分钟，用 `-k 0` 一轮就能把所有失败 TU 找齐，再一次性修完、
增量重跑（只重编失败的那几个），确认能整链接过之后再跑正式 `build-engine.ps1` 出干净产物。
如果改了代码导致补丁内容变化，在 `.upstream` 里按补丁逐个提交（每个补丁一个 commit，文件归属见 `docs/PATCHING.md` 上面各节），
再用每个 commit 相对其父提交的 `git diff` 重新生成 `.patch`（写 LF），最后跑 `patch_doctor` 确认严格重放且无 fuzz。

改完必须重新验证：`build-engine.ps1` 全量构建、`cuobjdump` 的架构检查（脚本自带）、
`tools/win7_audit.py`、`cargo test --workspace --locked`、交付目录上的实机冒烟。

## 6. 已知坑

- `git diff --check` 会把补丁里空上下文行的单个空格算成尾随空格；生成补丁时清掉。
- 换 VC-LTL5 / YY-Thunks 的资产不会自动触发重链接：`build-engine.ps1`、`build-vision.ps1` 里有
  `Repair-Win7Link` 比较资产与产物的时间戳，`strata-server` 的 `build.rs` 对这些文件声明了
  `rerun-if-changed`。
- 上游把 `moe_fused_iq` 的公共函数体放在 `.inc` 里同时给主文件和 Qwen3.6 形状副本用，
  0002 必须同时覆盖两处。
