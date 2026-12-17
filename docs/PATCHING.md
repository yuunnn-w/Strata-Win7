# 补丁指南

## 1. 目录与顺序

```text
patches/
├─ series
├─ 0001-cuda11-api-compat.patch
├─ 0002-cxx17-compat.patch
├─ 0003-gdn-movmatrix-fallback.patch
├─ 0004-dflash2-enable.patch
└─ README.md
```

`series` 每行一个补丁文件名，按应用顺序排列。构建脚本和 CI 都只读 `series`，不假设文件名。

## 2. 补丁头部约定

每个补丁的第一段（在 diff 之前）必须说明：

```text
Subject: 一句话说明
Upstream-Area: engine/src/...（涉及的上游区域）
Guard: CUDART_VERSION < 12000 / STRATA_WIN7_* / CMAKE_*
Why: 为什么必须改；不改会怎样
Remove-When: 上游原生支持时删除
```

`git format-patch` 的邮件头不是必需的；`git apply` 能应用的 unified diff 即可。

## 3. 改动原则

1. **能加兼容层就不改上游逻辑。**
   - CUDA 12 API：加 `cuda11_compat.hpp`，用 `--pre-include` 注入。
   - DFlash2 不可用：加 `dflash2_absent.cpp`，用 CMake 选项切换。
2. **所有改动带版本保护。**
   - `#if defined(CUDART_VERSION) && CUDART_VERSION < 12000`。
   - `#if defined(STRATA_WIN7_NO_DFLASH2)`。
   - 这样同一份源码在 CUDA 12/13 上仍然编译。
3. **不破坏现代构建。**
   - CI 的 `build-modern` job 用 CUDA 13 做 compile-only。
   - 任何 `#if` 必须有 `#else` 分支保留原行为。
4. **不混入无关改动。**
   - 不格式化、不重命名、不升级第三方库。
   - 一个补丁只解决一类问题，便于 rebase。
5. **上游修复后删除补丁。**
   - 在 `patches/README.md` 的“已废弃”表记录版本和原因。

## 4. 已实现补丁说明

### 0001-cuda11-api-compat

- 新增 `engine/include/strata/cuda/cuda11_compat.hpp`（`CUDART_VERSION < 12000` 才生效）：
  - **重载 shim**：`cudaGraphInstantiate(exec, graph, flags)` 三参形式（11.x 只有五参）转发到
    `cudaGraphInstantiateWithFlags`；`cudaGetDriverEntryPoint(name, ptr, flags, result)` 四参形式与
    `cudaDriverEntryPointQueryResult` 枚举（11.x 没有查询结果参数）。
    上游调用点保持 CUDA 12 写法原样编译，**新出现的调用点不再需要打补丁**。
  - launch-attribute 部分（`cudaLaunchConfig_t`/`cudaLaunchAttribute`/`cudaLaunchKernelEx`/
    `cudaOccupancyMaxActiveClusters`）只在 `__CUDACC__` 下声明（回退发射用 `<<<>>>`，宿主编译器不能解析）；
    cluster 路径由调用点先检查 sm_90/PTX，sm_86 不会真正走 cluster。
- 覆盖方式：`.cu` 由 `--pre-include` 注入；宿主 .cpp（`session.cpp`/`mtp.cpp`/`verify.cpp`/`vmm.cpp`/
  `expert_cache.cpp`/`dflash2.cpp`）各只加一行 `#include <strata/cuda/cuda11_compat.hpp>`，不再逐处改写调用。
- `pdl.hpp`：host 侧 PDL 代码加 `CUDART_VERSION >= 12000`。
- `sampler.cu`：cluster 采样在 CUDA < 12 直接返回 false。
- `qsa_decode_attn.cu`：`__grid_constant__` 在 CUDA < 11.7 退化为 `const`。
- `qsa_prompt_attn.cu`：`if constexpr (PREFETCH)` 改为直接模板表达式（nvcc 11.4 对 lambda 内局部 constexpr 有 bug）。
- `fused_gr.cu`：lambda 里 `sm`/`down_smem` 显式捕获（nvcc 11.4 的 constexpr 捕获问题）。
- `verify.cpp`：`cudaGraphInstantiateFlagUseNodePriority` 与节点优先级 API 条件编译。
- `remote_experts.cpp`：`cudaInitDevice` → `cudaSetDevice` + `cudaSetDeviceFlags`。

### 0002-cxx17-compat

- `pinned.cu`：局部 `constexpr` 改为 `static constexpr`（lambda 使用）。
- `iq_kernels.cu`：C++20 模板 lambda 改为 C++17 泛型 lambda + `s26_expand` 辅助。
- `moe_fused_iq.cu` 与共享的 `moe_fused_iq_body.inc`：wrapper 的 `GU`/`NT`/`F16`/`DM16` 与共享体内局部 `constexpr bool` 改为 `static constexpr bool`（外层非 lambda 路径用 `enum : bool`），并把 lambda 中仍被 nvcc 11.4 误捕获的 `KLEAN` 改为仅依赖模板参数的 `iq_klean_on<>()`；共享 include 同时覆盖主文件与 Qwen3.6 形状副本。
- `kernels.cu`：`gr_write_norm_rs_tok_kernel` 的 `V8` 改为 `static constexpr bool`，避免同一 lambda 常量捕获问题。
- `r9700_q4_draft.hpp`：lambda 内的变长数组改用完整限定的 `TreePlan16::kMaxT`，绕过 MSVC 14.29 把外层局部常量误当作捕获成员的问题。
- `prefill.cpp`：range-for 初始化器里的 lambda 提前到命名变量（MSVC 19.29 解析 bug）。

### 0003-gdn-movmatrix-fallback

- `gdn_tc.cuh`：`movmatrix.sync.aligned.m8n8.trans.b16` 在 CUDA < 11.8 用两次 `__shfl_sync` 实现 8x8 b16 转置。

### 0004-dflash2-enable

- `dflash2.cu`：`df2_attn_tc_env_ok()` 的静态局部 lambda 改为普通辅助函数，绕过 nvcc 11.4 `cicc` 崩溃。
- `dflash2.cpp`：可选 `STRATA_WIN7_NO_DFLASH2` 早退，返回明确错误并回退到 MTP/lookup。
- 新增 `dflash2_absent.cpp`：仅用于禁用 DFlash2 的 profile，提供链接占位。

### 0006-q4lite-cuda11

- 新增 `engine/include/strata/cuda/fp8_soft.hpp`：CUDA < 11.8 没有 `<cuda_fp8.h>`，用软件 E4M3 类型顶替
  （FP8 scorer 是 opt-in，sm_86 不会运行，但必须能编译）。
- `q4_qsa_bw.cu`：`cuda_fp8.h` 改为 `CUDART_VERSION >= 11080` 条件包含，低版本走 `fp8_soft.hpp`。
- `q4_serve_batch.hpp`：函数内的 `St`/`Sl` 提到命名空间作用域（MSVC 19.29 的 `std::construct_at`
  不接受函数局部类作为 `std::vector` 元素）。
- `q4lite/CMakeLists.txt`：`Q4LITE_WIN7_COMPAT` 块给宿主编译器 `/FI` 注入兼容头与 CUDA 头路径、补 `/EHsc`。
- graph instantiate 的三参调用已由 0001 的兼容头重载覆盖，本补丁不再逐处修改 `q4_engine.cu`/`q4_mtp.cu`。

### 构建 profile 不是补丁

C++17、arch 86、关闭 Inkling/Hy4 等选项由 `tools/build-engine.ps1` 的 `-D` 参数控制。上游 `CMakeLists.txt`/`cmake/` 保持原样，减少未来上游 CMake 改动带来的冲突。

## 5. 添加新补丁

1. 在上游干净 checkout 上做最小修改。
2. 生成补丁：
   ```bash
   git -C vendor/strata diff > ../patches/0006-xxx.patch
   ```
   新文件先 `git add -N`，确保 diff 包含。
3. 在补丁头部写 `Subject/Upstream-Area/Guard/Why/Remove-When`。
4. 把文件名加入 `patches/series` 的正确位置。
5. 运行：
   ```bash
   python tools/patch_doctor.py --check
   ```
6. 在 `docs/EXPERIMENTS.md` 记录改动原因和验证结果。

## 6. 上游更新与 rebase

```bash
git -C vendor/strata fetch --tags
git -C vendor/strata checkout <new-tag/commit>

while read p; do
  git -C vendor/strata apply --3way "patches/$p" || break
done < patches/series
```

冲突处理：

- 不要用 `git apply --reject` 后把 `.rej` 手工拼进去；回到上游对应位置重新理解代码。
- 如果上游新增了 CUDA 12 依赖，优先扩展 `cuda11_compat.hpp` / guard，而不是改业务逻辑。
- 如果上游修复了某个补丁，删除补丁并更新 `patches/README.md`。
- 如果上游改了函数签名，补丁跟随签名调整，不要用宏强行重命名。

## 7. 补丁医生（patch_doctor.py）

检查项：

1. `UPSTREAM.lock` 格式、commit 是否存在。
2. `series` 中每个文件存在、顺序无重复。
3. 在干净 clone 上逐个 `git apply --check`，不允许 fuzz。
4. 补丁头部包含必需字段。
5. 关键 guard 标记存在（例如 `CUDART_VERSION >= 12000`、`STRATA_WIN7_NO_DFLASH2`）。
6. `git diff --check` 无空白错误。
7. 可选：应用后用 CUDA 13 做 compile-only，确保不破坏现代构建。

## 8. 能力开关

| 开关 | 默认 | 作用 |
|---|---|---|
| `STRATA_WIN7_NO_DFLASH2=1` | 未定义 | 用 `dflash2_absent.cpp` 替代 DFlash2，`load()` 返回错误，回退 MTP |
| `STRATA_WIN7_CPU_AFFINITY=0` | 未定义 | 关闭 Win7 CPU 亲和性回退 |
| `STRATA_EXPERIMENTAL_SM60` | OFF | 不进入稳定包；正式多架构目标为 sm_75 / sm_80 / sm_86 |
| `STRATA_BUILD_TESTS` | OFF | 发布构建关闭上游测试，减少编译时间 |

## 9. 失败模式

| 失败 | 处理 |
|---|---|
| 补丁 apply 失败 | 停止，不自动跳过；输出 `git apply --3way` 的冲突文件 |
| 编译出现新的 `cicc died` | 用“逐函数启用”法定位（见 `docs/EXPERIMENTS.md`），改写触发构造 |
| Win7 审计出现新 API | 先查 YY-Thunks 覆盖；未覆盖则加动态加载/回退补丁 |
| 上游删除/重命名文件 | 补丁标记为 `needs-rebase`，CI 熔断，等待人工处理 |
