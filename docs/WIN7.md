# Windows 7 兼容性设计

## 1. 目标

在 **Windows 7 SP1 x64** 上原生运行，不依赖：

- VxKex / KernelEx 等兼容层；
- UCRT 可再发行包（`vcruntime140.dll` / `api-ms-win-crt-*`）；
- Windows 8+ 的 API 垫片（除 YY-Thunks 编译进二进制的桩）。

## 2. 两层问题

| 层 | 失败表现 | 方案 |
|---|---|---|
| CRT | `api-ms-win-crt-runtime-l1-1-0.dll is missing` | VC-LTL5；引擎 `/MT`；Rust `-Z build-std` |
| Windows API | `The procedure entry point ... could not be located in KERNEL32.dll` | YY-Thunks；源码级动态加载/回退 |

## 3. 引擎侧（C++/CUDA）

### 3.1 静态 CRT

- `STRATA_PORTABLE=ON` 让 CMake 使用 `MultiThreaded`（`/MT`）。
- 已验证 `strata.exe` 只依赖 `KERNEL32.dll`、`ADVAPI32.dll`、`cudart64_110.dll`、`cublas64_11.dll`，没有 `api-ms-win-crt-*`。
- 仍然建议链接 VC-LTL5：某些静态 CRT 路径可能引用 UCRT 符号，VC-LTL5 把它们重定向到 `msvcrt.dll`，并提供 Win7 可用的实现。

### 3.2 VC-LTL5 集成

资产：

```text
assets/win7/vc-ltl/x64/
├─ libucrt.lib
├─ libvcruntime.lib
├─ ucrt.lib
└─ vcruntime.lib
```

CMake 注入（`build.rs` 或工具链文件）：

```cmake
target_link_directories(strata PRIVATE assets/win7/vc-ltl/x64)
target_link_libraries(strata PRIVATE libucrt libvcruntime ucrt vcruntime)
```

注意：链接顺序要让 VC-LTL5 的库先于系统默认库；必要时使用 `/NODEFAULTLIB:ucrt.lib` 等。

### 3.3 YY-Thunks 集成

资产：

```text
assets/win7/yy-thunks/YY_Thunks_for_Win7.obj
```

链接：

```cmake
target_link_options(strata PRIVATE
  "assets/win7/yy-thunks/YY_Thunks_for_Win7.obj"
  "/NODEFAULTLIB:kernel32.lib"
  "kernel32.lib")
```

顺序关键：YY-Thunks 的 `.obj` 必须在 `kernel32.lib` 的导入桩之前解析，否则 Win8+ API 仍会从 `kernel32.lib` 绑定。

### 3.4 CPU Sets（必须补丁）

`strata.exe` 当前静态导入：

```text
SetThreadSelectedCpuSets
GetSystemCpuSetInformation
```

这三个 API 在 Windows 10 1607+ 才可用；`dumpbin` 还显示 `GetThreadSelectedCpuSets`（同为 Win10 CPU Sets API）。Win7 加载器会拒绝启动。

2026-12-08 的 YY.Depends.Analyzer 结果（Target 6.1.7600）在 KERNEL32 下列出 `GetSystemCpuSetInformation` 和 `SetThreadSelectedCpuSets`，Supported OS 均为 `10.0.10240`；`GetThreadSelectedCpuSets` 由 dumpbin 另行确认。

补丁设计：

1. 在 `compat/win7_cpu_affinity.hpp` 中提供：
   ```cpp
   using GetSystemCpuSetInformationFn = BOOL (WINAPI*)(PSYSTEM_CPU_SET_INFORMATION, ULONG, PULONG, HANDLE, ULONG);
   using SetThreadSelectedCpuSetsFn = BOOL (WINAPI*)(HANDLE, const ULONG*, ULONG);
   ```
2. 运行时 `GetModuleHandleW(L"kernel32.dll")` + `GetProcAddress`。
3. 若解析失败：
   - `SetThreadGroupAffinity`（Win7 支持处理器组，最多 64 逻辑处理器一组）；
   - `SetThreadAffinityMask`（单组）；
   - 拓扑查询用 `GetLogicalProcessorInformationEx`。
4. 回退失败时保持默认调度并记录 warning，不阻止引擎启动。
5. 环境变量 `STRATA_WIN7_CPU_AFFINITY=0` 可关闭。

需要修改的上游位置：

- `engine/src/kernels/cpu/pool_affinity_win.hpp`
- `engine/src/kernels/cpu/pool.cpp`
- `engine/src/program/generate.cpp`

验收：`dumpbin /imports strata.exe` 不再出现这两个符号。

### 3.5 其他 Win8+ API

用 `dumpbin /imports` + YY.Depends.Analyzer 全量扫描，重点名单：

- `GetSystemTimePreciseAsFileTime`
- `WaitOnAddress` / `WakeByAddressSingle`
- `ProcessPrng`
- `GetThreadDescription` / `SetThreadDescription`
- `CreateFile2`
- `GetFirmwareType`
- `GetSystemCpuSetInformation` / `SetThreadSelectedCpuSets`
- `GetTempPath2W`
- `GetPackageFamilyName`
- `SetThreadSelectedCpuSets`

当前 `strata.exe` 只发现 CPU Sets 两项；CUDA DLL 只依赖 `KERNEL32`（仍需 Analyzer 确认具体函数）。

## 4. Rust 外壳侧

### 4.1 目标

`x86_64-win7-windows-msvc` + `-Z build-std=std,panic_abort`。

### 4.2 工具链

```powershell
rustup toolchain install nightly
rustup component add rust-src --toolchain nightly
cargo +nightly build --release -Z build-std=std,panic_abort `
  --target x86_64-win7-windows-msvc
```

### 4.3 链接 VC-LTL5 / YY-Thunks

`build.rs`：

```rust
fn main() {
    let target = std::env::var("TARGET").unwrap_or_default();
    if target.contains("win7") {
        println!("cargo:rustc-link-search=native=assets/win7/vc-ltl/x64");
        println!("cargo:rustc-link-search=native=assets/win7/yy-thunks");
        println!("cargo:rustc-link-arg=assets/win7/yy-thunks/YY_Thunks_for_Win7.obj");
        println!("cargo:rustc-link-arg=/NODEFAULTLIB:kernel32.lib");
        println!("cargo:rustc-link-arg=kernel32.lib");
    }
}
```

### 4.4 运行时行为

- 不在 Rust 侧静态调用 Win10 API；需要时通过 `windows-sys` 动态加载或直接使用 Win7 可用 API。
- Tokio 的 IOCP 在 Win7 可用；`GetQueuedCompletionStatusEx` 是 Vista+，安全。
- 随机数：Rust std 的 `ProcessPrng` 仅在 Win10+ 路径；`build-std` 的 win7 目标会走 `RtlGenRandom` 路径，需验证。
- 时间：`GetSystemTimePreciseAsFileTime` 由 YY-Thunks 回退；或 std 的 win7 目标避免使用。

## 5. CUDA DLL

| DLL | 依赖 | 说明 |
|---|---|---|
| `cudart64_110.dll` | KERNEL32 | CUDA 11.4.2 |
| `cublas64_11.dll` | KERNEL32, cublasLt64_11.dll | cuBLAS 11.6.1 |
| `cublasLt64_11.dll` | KERNEL32 | cuBLASLt |

已用 `dumpbin /imports` 确认只依赖 KERNEL32；仍需 YY.Depends.Analyzer 对具体函数做 Win7 校验。

## 6. 驱动

- Win7 最后驱动分支 R470；目标版本 **474.11**（用户确认）。
- CUDA 11.4 要求驱动 >= 471.11；474.11 满足。
- 发布包不包含驱动；README 说明安装 474.11。

## 7. 验证矩阵

| 检查 | 工具 | 通过标准 |
|---|---|---|
| 静态导入 | `dumpbin /imports` | 无 `api-ms-win-*`；无 Win8+ API（白名单除外） |
| 依赖分析 | `YY.Depends.Analyzer.exe /Target:6.1.7600 /IgnoreReady` | KERNEL32 段无条目（`tools/win7_known_gaps.txt` 已清空） |
| 启动 | Win7 SP1 x64 + 474.11 | 无加载器/SxS 错误 |
| 推理 | 同上 | `/health`、一次 chat、一次流式 |
| Rust 外壳 | 同上 | 启动、HTTP、引擎子进程 |
| 事件日志 | 事件查看器 | 无 SideBySide / 加载器错误 |

## 8. 已知限制

- 仅 x64。
- 多架构 fatbin：sm_75 / sm_80 / sm_86 原生 cubin + sm_86 PTX。RTX 3060 12GB（开发验证）与 RTX A4000 16GB（最终目标）使用 sm_86；其他架构已编译但未做实机验证。A4000 需确认 474.11 INF 包含该卡。
- 12GB 显存需要量化模型；具体 pack 选择见 `docs/ARCHITECTURE.md` 与模型文档。
- DFlash2 已编译，但运行时需要 pack 和额外显存；默认 MTP。
- 视觉、Inkling/Hy4/q4lite、多 GPU 不在第一阶段。
- Win7 上的 CUDA 性能可能低于 Win10；以实测为准。
