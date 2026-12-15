# 构建指南

本文只记录**已验证可用**的工具链与命令。任何版本变化都要在 `docs/EXPERIMENTS.md` 留记录。

## 1. 工具链版本

| 组件 | 版本 | 说明 |
|---|---|---|
| Windows | Windows 10/11 构建机；目标 Windows 7 SP1 x64 | 构建机不需要是 Win7 |
| Visual Studio | VS2019 Build Tools 16.11（MSVC 14.29.30133） | CUDA 11.4 不支持 VS2022 的 14.44 |
| Windows SDK | 10.0.26100（或 VS2019 自带 10.0.19041） | 只用于编译 |
| CUDA | 11.4.2（V11.4.120） | `C:\Program Files\NVIDIA GPU Computing Toolkit\CUDA\v11.4` |
| CMake | 4.4.x（官方安装版） | 不要使用 w64devkit 自带的 CMake |
| Ninja | 独立副本（`tools/ninja.exe`） | 不要放在 w64devkit 目录旁边，否则 CMake 会推断 MinGW 的 ld/windres |
| Rust | 最新 stable；Win7 构建用最新 nightly | `Cargo.lock` 固定依赖 |
| Python | 3.11+ | 仅工具脚本（patch doctor / upstream check） |

## 2. 环境初始化（PowerShell）

```powershell
# VS2019 环境（注意：不要把 vcvars 的输出重定向到 nul，会破坏环境初始化）
& "C:\Program Files (x86)\Microsoft Visual Studio\2019\BuildTools\VC\Auxiliary\Build\vcvars64.bat"

$env:CUDA_PATH = "C:\Program Files\NVIDIA GPU Computing Toolkit\CUDA\v11.4"
$env:CUDA_PATH_V11_4 = $env:CUDA_PATH
$env:PATH = "$env:CUDA_PATH\bin;$env:PATH"
```

## 3. 应用补丁

```powershell
git clone https://github.com/Niko1221/Strata.git vendor/strata
git -C vendor/strata checkout 3f72fa282604d2405e00a73c928c5076bc0c0df0

Get-Content patches/series | ForEach-Object {
  git -C vendor/strata apply --3way "..\patches\$_"
}
```

## 4. 配置引擎

路径中的反斜杠在 CMake `-D` 参数里容易触发转义错误（例如 `\P`）。RC/MT 使用**正斜杠**或让 CMake 从 PATH 查找。

```powershell
$src = "D:\Code\LLM\Strata-Win7\Strata-Win7\vendor\strata\engine"
$build = "D:\Code\LLM\Strata-Win7\Strata-Win7\build\engine"
$ninja = "D:\Code\LLM\Strata-Win7\Strata-Win7\tools\ninja.exe"
$compat = "$src\include\strata\cuda\cuda11_compat.hpp"

cmake -S $src -B $build -G Ninja `
  -DCMAKE_MAKE_PROGRAM="$ninja" `
  -DCMAKE_C_COMPILER=cl -DCMAKE_CXX_COMPILER=cl `
  -DCMAKE_RC_COMPILER="C:/Program Files (x86)/Windows Kits/10/bin/10.0.26100.0/x64/rc.exe" `
  -DCMAKE_MT="C:/Program Files (x86)/Windows Kits/10/bin/10.0.26100.0/x64/mt.exe" `
  -DCMAKE_BUILD_TYPE=Release `
  -DCMAKE_CUDA_COMPILER="$env:CUDA_PATH\bin\nvcc.exe" `
  -DCUDAToolkit_ROOT="$env:CUDA_PATH" `
  "-DCMAKE_CUDA_ARCHITECTURES=75-real;80-real;86-real;86-virtual" `
  -DCMAKE_CUDA_STANDARD=17 `
  -DCMAKE_CUDA_FLAGS="--pre-include=$compat" `
  -DSTRATA_GEOMETRY=q4_lite `
  -DSTRATA_ENABLE_CUDA=ON `
  -DSTRATA_BUILD_TESTS=OFF `
  -DSTRATA_NATIVE_EXPERTS=ON `
  -DSTRATA_PORTABLE=ON `
  -DSTRATA_BUILD_INKLING=OFF -DSTRATA_BUILD_INKLING2=OFF `
  -DSTRATA_BUILD_HY4_FLASH=OFF -DSTRATA_BUILD_HY4=OFF
```

关键参数：

- `CMAKE_CUDA_STANDARD=17`：nvcc 11.4 不支持 C++20。
- `CMAKE_CUDA_ARCHITECTURES=75-real;80-real;86-real;86-virtual`：一个 fatbin 包含 Turing、Ampere 的原生 cubin 和 sm_86 PTX。上游正式支持下限是 sm_75；sm_60/70 等实验路径不进入稳定交付。PowerShell 中分号列表必须加引号。
- `STRATA_GEOMETRY=q4_lite`：Qwen4-35B-A3B 的模型形状；默认的 `flash_next` 是 Qwen3.8-Flash-Next，不能用于 Qwen4。
- `--pre-include=.../cuda11_compat.hpp`：给所有 CUDA 翻译单元提供 CUDA 12 launch API 的回退类型。
- `STRATA_PORTABLE=ON`：`/MT` 静态 CRT，避免 UCRT DLL。
- 关闭 Inkling/Hy4/Inkling2：非 Qwen4 目标，减少编译时间和补丁面。

## 5. 编译

```powershell
cmake --build $build --target strata -j 12
cmake --build $build --target strata-device -j 8
```

产物：

```text
build/engine/strata.exe          # q4_lite，多架构 fatbin
build/engine/strata-device.exe
```

## 6. 运行验证

```powershell
$env:PATH = "$env:CUDA_PATH\bin;$env:PATH"
.\build\engine\strata-device.exe --list-devices
```

预期（RTX 3060）：

```text
device 0: NVIDIA GeForce RTX 3060
  compute capability 8.6, 12.0 GiB
```

`strata.exe --help` 应打印完整参数表，不依赖模型。

## 7. Rust 外壳

```powershell
cd shell
cargo build --release --locked
cargo test --locked
```

Win7 目标：

```powershell
rustup toolchain install nightly
rustup component add rust-src --toolchain nightly
cargo +nightly build --release -Z build-std=std,panic_abort `
  --target x86_64-win7-windows-msvc
```

## 7.5 视觉编码器（strata-vision）

视觉输入使用 CPU 版 `strata-vision`（mmproj-BF16.gguf，own tower）：

```powershell
.\tools\build-vision.ps1
```

或手动：

```powershell
cmake -S vendor\strata\terminal\tools\vision -B build\vision -G Ninja `
  -DCMAKE_BUILD_TYPE=Release -DSTRATA_PORTABLE=OFF
cmake --build build\vision --target strata-vision -j 8
```

产物：`build\vision\bin\strata-vision.exe`。Win7 注入 VC-LTL5/YY-Thunks 同引擎。

## 8. 常见问题

| 现象 | 原因 | 处理 |
|---|---|---|
| CMake 用 `ld.exe`/`windres.exe` 链接 | 使用了 w64devkit 的 CMake/Ninja | 用官方 CMake + 独立 ninja；不要把 ninja 放在 w64devkit 目录旁 |
| `Cannot find compiler 'cl.exe' in PATH` | vcvars 输出被重定向破坏，或 PATH 被覆盖 | 直接 `call vcvars64.bat`，不要 `>nul` |
| `Invalid character escape '\P'` | `-DCMAKE_RC_COMPILER` 传了带反斜杠的路径 | 改用正斜杠 |
| `-std=c++20 is not defined` | nvcc 11.4 | 使用 `CMAKE_CUDA_STANDARD=17` |
| `cudaLaunchConfig_t` undefined | CUDA 12 API | 确保 `--pre-include=cuda11_compat.hpp` |
| `movmatrix` unknown instruction | CUDA 11.4 ptxas | 已由 `gdn_tc.cuh` 的 shuffle 回退处理 |
| `cicc died 0xC0000005` | nvcc 11.4 对静态局部 lambda 的 bug | 已由 `df2_attn_tc_env_ok` 改写处理；新崩溃需按 `docs/PATCHING.md` 定位 |
| Rust 找不到 MSVC 链接器 | 未在 VS 环境里运行 cargo | 先 `vcvars64.bat`，再 cargo |
| `api-ms-win-crt-*.dll missing` | 链接了动态 UCRT | 使用 VC-LTL5 / `-Z build-std`；检查 target |
| Win7 加载失败，缺 CPU Sets API | `SetThreadSelectedCpuSets` 等 Win10 API | 已由 `patches/0005-win7-cpu-sets.patch` 回退 |

## 9. 发布包

```powershell
.\tools\package.ps1 -EngineBuild build\engine -VisionExe build\vision\bin\strata-vision.exe -ShellExe shell\target\release\strata-server.exe -Out dist
```

可选 `-MetadataDir <模型目录>` 附带 `expert-profile.bin` 与 `draft_vocab.bin`。
包内容见 [ARCHITECTURE.md](ARCHITECTURE.md) §8 与 [CI.md](CI.md) §4.2。
