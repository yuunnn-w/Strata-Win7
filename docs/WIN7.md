# Windows 7 兼容

目标是在 Windows 7 SP1 x64 上原生运行，不依赖 VxKex / KernelEx 这类兼容层，也不要求系统装 UCRT
可再发行包（`vcruntime140.dll`、`api-ms-win-crt-*`），除了编译进二进制的 YY-Thunks 桩。
只有 x64。

## 1. 两类问题

| 问题 | 现象 | 做法 |
|---|---|---|
| C 运行库 | `api-ms-win-crt-runtime-l1-1-0.dll is missing` | VC-LTL5 把 UCRT 的导入换成 `msvcrt.dll`；引擎 `/MT`；Rust 用 `-Z build-std` 的 win7 目标 |
| 系统 API | `The procedure entry point … could not be located in KERNEL32.dll`，或整个 DLL 不存在 | YY-Thunks 提供桩；我们自己动太高的 API 就改成运行时探测加回退 |

## 2. 版本要求

| 项目 | 值 |
|---|---|
| 系统 | Windows 7 SP1 x64 |
| 显卡驱动 | 474.11（R470 分支，Win7 的最后一个；CUDA 11.4 要求 ≥ 471.11） |
| CUDA 工具包 | 11.4.2（Win7 驱动能带的最高版本） |
| VC-LTL5 | 5.3.1 |
| YY-Thunks | 1.2.3 |

VC-LTL5 与 YY-Thunks 的下载 URL 和 SHA256 固定在 `assets/win7/assets.lock`，
`tools/fetch-assets.ps1` 按它下载、校验 SHA256 并解压到 `assets/win7/`（已存在的文件会跳过），
构建脚本和 CI 只认这份锁定文件。升级时两个版本号一起改，
然后重链接三个 C++ 程序和 Rust 外壳（构建脚本会检测资产比产物新并强制重链接）。

## 3. 引擎与视觉（C++）

- `STRATA_PORTABLE=ON` 让 CMake 用 `/MT` 静态 CRT，产物不依赖 UCRT DLL。
- 链接时加上 VC-LTL5 的导入库并把 `kernel32.lib` 放在 YY-Thunks 的 `.obj` 之后：
  `/LIBPATH:<assets/win7/vc-ltl/x64> /NODEFAULTLIB:kernel32.lib <YY_Thunks_for_Win7.obj> kernel32.lib`。
  顺序很重要，先解析到 `kernel32.lib` 的导入桩，Win8+ 的 API 就不会被绑死。
- Win10 才有的 CPU Sets API 由补丁 `0005` 改成运行时解析加处理器组亲和性回退（见
  [PATCHING.md](PATCHING.md)）；探测会识别返回 `ERROR_NOT_SUPPORTED` 的桩导出，选择失败也会回退。
- 运行期依赖只剩：`KERNEL32`、`ADVAPI32`、`msvcrt`、`ole32`、`cudart64_110`、`cublas64_11`。

## 4. Rust 服务器

- 目标 `x86_64-win7-windows-msvc`，配 `-Z build-std=std,panic_abort`。工具链按日期固定
  （`tools/build-shell.ps1` 的 `-Toolchain`，当前 `nightly-2026-12-17`）：滚动安装的 `nightly`
  有时组件不全，`build-std` 会失败，所以要用一个完整安装过的日期版本，升级时换日期并重新验证。
- `build.rs` 在 `STRATA_WIN7_LTL=1` 时链接同一套 VC-LTL5 导入库和 YY-Thunks 桩；不设置时就是普通
  Windows 构建，方便日常开发。
- `win7/combase_thunks.c`：`windows` crate（经 sysinfo）会用 raw-dylib 直接绑到 `combase.dll`，
  而这个 DLL 从 Windows 8 才有，Win7 加载器会直接拒绝启动。这个文件自己定义
  `__imp_CoTaskMemAlloc`，运行时从 `ole32.dll` 取同名导出（6.1 上有，更新的系统里是转发），
  链接器因此不会引入 combase 的导入项。构建脚本用 `cl /c` 编它，找不到 `cl.exe` 会给出警告。
- 服务器自身的网络与进程代码只用 Win7 可用的 API；tokio 的 IOCP（`GetQueuedCompletionStatusEx`）是
  Vista 起的。硬件采样会调 `nvidia-smi`、PDH 与 powrprof，这些都存在于 Win7。
- 最终导入表：`KERNEL32`、`WS2_32`、`ADVAPI32`、`NTDLL`、`PSAPI`、`PDH`、`POWRPROF`、`SHELL32`、
  `OLEAUT32`、`msvcrt`，没有 `api-ms-win-*`、没有 UCRT、没有 `combase`。

## 5. CUDA 运行库

随包发布三个 DLL（按 CUDA Toolkit EULA 再分发），它们只依赖 `KERNEL32`：

```text
cudart64_110.dll   CUDA 11.4.2
cublas64_11.dll    cuBLAS 11.6.1（依赖 cublasLt64_11.dll）
cublasLt64_11.dll
```

必须和 `strata-engine.exe` 放在同一个目录。

## 6. 一个包对应多种显卡

引擎编成 `sm_75` / `sm_80` / `sm_86` 的原生 cubin 加 `sm_86` 的 PTX：Turing（GTX 16 / RTX 20 / T4000）、
Ampere（RTX 30 / A 系列）用同一个二进制，不需要为 A4000 重编。
`build-engine.ps1` 构建完会用 `cuobjdump --list-elf` / `--list-ptx` 核对产物里确实有对应架构，
而不是只信 CMake 的缓存。上游支持的最低计算能力是 sm_75，sm_50–sm_70 的实验路径不进稳定包。

## 7. 怎么检查

```bash
python tools/win7_audit.py --engine build/engine-v35-multi/strata.exe \
    --cuda-bin "C:\Program Files\NVIDIA GPU Computing Toolkit\CUDA\v11.4" --out build/audit
```

脚本做三件事：

1. `dumpbin /imports`：发现 `api-ms-win-*` 或名单里的 Win8+ API 就报错。
2. `YY.Depends.Analyzer /Target:6.1.7600 /IgnoreReady`：逐个 DLL 段看 `Supported OS`，
   高于 6.1 且没有 YY-Thunks 桩的函数算作问题（不是系统 API 的 CUDA 导出会被跳过）。
3. 把两份报告写在 `--out` 目录里。

`tools/win7_known_gaps.txt` 现在是空的，任何新的导入都会让 CI 失败。四个程序
（引擎、设备工具、视觉、服务器）都要过这一关。

## 8. 启动日志里的常见提示

- `large pages refused ... VirtualAlloc error 1314; using 4 KB pages`：运行账户没有“锁定内存页”权限
  （`SeLockMemoryPrivilege`，Windows 默认不授予）。引擎自动退回 4 KB 页，功能不受影响；要消除提示可在
  `secpol.msc` → 本地策略 → 用户权限分配 → 锁定内存页 给运行账户授权后重启。
- `strata aux cpus: not available on this system`：aux cpus 是 Linux 专有特性，Windows 上固定打印，
  不影响运行。
- `host CPU Set selection ...`：仅当系统导出了 CPU Sets API 但调用被拒绝时出现；补丁 0005 会退回
  处理器组亲和性，正常时不会再出现。

## 9. 还没验证的

| 项目 | 状态 |
|---|---|
| Win7 SP1 真机启动与推理 | 已做真机验证：服务、推理与页面可启动 |
| RTX A4000 16 GB、6 GB / 8 GB 显存档 | 未做，配置按预算推算 |
| sm_75 / sm_80 实机 | 只有编译与 fatbin 内容验证 |
| Win7 上的绝对性能 | 未测；可能低于 Win10 上的同一配置 |

Win7 上的浏览器基线是 Chrome 109 或 Firefox 115 ESR，网页按这两个版本写。
