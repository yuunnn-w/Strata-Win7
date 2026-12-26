# 构建

构建机不需要是 Windows 7，只有产物要能在 Win7 上跑。下面是验证过的组合。

## 1. 工具链

| 组件 | 版本 | 说明 |
|---|---|---|
| Visual Studio | VS2019 Build Tools 16.11（MSVC 14.29.30133） | CUDA 11.4 不支持 VS2022 的编译器 |
| Windows SDK | 10.0.19041 或 10.0.26100 | 只用头和导入库 |
| CUDA | 11.4.2（V11.4.120） | 装在 `C:\Program Files\NVIDIA GPU Computing Toolkit\CUDA\v11.4` |
| CMake | 4.4.5；脚本找 `C:\Program Files\CMake\bin\cmake.exe`，没有时用 PATH 上的 cmake | 不要用 w64devkit 里的 CMake |
| Ninja | 1.13.2；本地放独立副本 `tools/ninja.exe`，没有时用 PATH 上的 ninja | 放在 w64devkit 旁边会让 CMake 推断出 MinGW 的 ld/windres |
| Rust（Win7 产物） | `nightly-2026-12-20` + `rust-src` | `-Z build-std` 需要完整组件，所以按日期固定 |
| Rust（测试） | stable 1.100.1 | 单元测试与集成测试跑宿主目标 |
| Python | 3.14 | 只跑工具脚本 |
| Node | 26 | 只跑网页测试，不进发布包 |
| VC-LTL5 / YY-Thunks | 5.3.1 / 1.2.3 | 按 `assets/win7/assets.lock` 下载校验并解压：`tools\fetch-assets.ps1`（本地可加 `-Proxy http://127.0.0.1:7890`） |
etch-assets.ps1`（本地可加 `-Proxy http://127.0.0.1:7890`） |

## 2. 取上游源码并打补丁

一般不用手动做——`tools/build-engine.ps1` 会读 `UPSTREAM.lock`，自己 clone / checkout / 应用补丁。
手工重放只用于调试补丁：

```powershell
git clone https://github.com/Niko1221/Strata.git vendor/strata
git -C vendor/strata checkout (Select-String -Path UPSTREAM.lock -Pattern 'commit = "([^"]+)"').Matches[0].Groups[1].Value
Get-Content patches/series | ForEach-Object { git -C vendor/strata apply "patches/$_" }
```

检查补丁能不能干净重放：

```bash
python tools/patch_doctor.py --check      # 在 .upstream 里逐个 git apply，任何 fuzz 都算失败
python tools/upstream_check.py --fail-on-drift   # lock 与上游最新 tag 是否一致
```

需要走代理时（GitHub 可以，ModelScope 不行）：`build-engine.ps1 -Proxy http://127.0.0.1:7890`。

## 3. 引擎

```powershell
.\tools\build-engine.ps1 -Configuration Release -BuildDir build\engine
```

脚本做的事：载入 VS2019 的 `vcvars64.bat` 环境、设 `CUDA_PATH`、取上游源码、按 `patches/series`
打补丁、配置并构建 `strata` 和 `strata-device`。关键参数：

| 参数 | 作用 |
|---|---|
| `-DSTRATA_GEOMETRY=q4_lite` | Qwen4-35B-A3B 的形状。默认的 `flash_next` 是 Qwen3.8-Flash-Next，跑不了 Qwen4 |
| `-DCMAKE_CUDA_STANDARD=17` | nvcc 11.4 没有 C++20 |
| `-DCMAKE_CUDA_ARCHITECTURES=75-real;80-real;86-real;86-virtual` | 一个 fatbin 覆盖 Turing + Ampere，另带 sm_86 的 PTX。PowerShell 里分号列表必须加引号 |
| `-DCMAKE_CUDA_FLAGS=--pre-include=<cuda11_compat.hpp>` | 给所有 CUDA 翻译单元注入 CUDA 12 API 的兼容声明 |
| `-DSTRATA_PORTABLE=ON` | `/MT` 静态 CRT |
| `-DSTRATA_BUILD_TESTS=OFF` 和关掉所有其它引擎家族 / 后端（Inkling、Hy4、Hy4.1-Flash、Ling32、split、NemoChonk、DeepSeek-V4.1、Glimmer、Muse-Glimmer、HIP、SYCL、Blackwell 追加） | 非目标形状，省编译时间也少一处补丁面。这里把上游每一个家族开关都显式写下来：上游加新家族或改默认值时，不会悄悄把那几万行编进 CUDA 11.4 的产物里 |
| `-DCMAKE_EXE_LINKER_FLAGS` | 指向 `assets/win7` 的 VC-LTL5 库与 YY_Thunks_for_Win7.obj |

产物在 `build\engine\strata.exe`（发布包里改名 `strata-engine.exe`）和 `strata-device.exe`。
脚本最后会用 `cuobjdump --list-elf` / `--list-ptx` 核对产物里真的有请求的架构，缺了就报错。

## 4. 视觉编码器

```powershell
.\tools\build-vision.ps1        # 产物 build\vision\bin\strata-vision.exe
```

它编的是上游 `terminal/tools/vision` 里的小工程，同样链接 VC-LTL5 与 YY-Thunks。

## 5. Rust 服务器

```powershell
cd shell
cargo test --workspace --locked           # 宿主目标，跑全部单元测试与 HTTP 端到端测试
.\tools\build-shell.ps1 -Win7             # 发布产物（win7 目标 + build-std + VC-LTL5/YY-Thunks）
```

不加 `-Win7` 得到的是普通 Windows 版，只能在本机调试用。

## 6. 系统兼容检查

```bash
python tools/win7_audit.py --engine build/engine/strata.exe \
    --cuda-bin "C:\Program Files\NVIDIA GPU Computing Toolkit\CUDA\v11.4" --out build/audit
```

引擎、`strata-device`、`strata-vision`、`strata-server` 都要跑一遍，findings 必须为 0。
做法见 [WIN7.md](WIN7.md) 第 7 节。

## 7. 组装发布包

```powershell
.\tools\package.ps1 -EngineBuild build\engine `
  -VisionExe build\vision\bin\strata-vision.exe `
  -ShellExe shell\target\x86_64-win7-windows-msvc\release\strata-server.exe `
  -Out dist -MetadataDir <模型目录>
```

`-MetadataDir` 用来附带 `expert-profile.bin` 与 `draft_vocab.bin`（它们由权重派生，不是权重本体）。
包内容见 [ARCHITECTURE.md](ARCHITECTURE.md) 第 8 节；`SHA256SUMS` 在打包时生成，用
`sha256sum -c SHA256SUMS` 校验。权重和 `mmproj-BF16.gguf` 不在包里，来源见 `MODEL.txt`。

本机长期使用的交付目录（权重已经在里面）用同一个来源刷新：

```bash
python tools/sync_delivery.py --engine-build build/engine   # 默认写 ../交付包，--dry-run 只看会改什么
sha256sum -c SHA256SUMS
```

它只重写与仓库 / 构建产物不一致的文件（四个 exe、CUDA DLL、`web/`、四个 profile、根 `strata.toml`、
`start*.bat`、`VERSION`、`LICENSE` / `NOTICE`、`MODEL.txt` / `WIN7-README.txt` / `AGENT_GUIDE.md`、
`sessions/README.txt`）和 `SHA256SUMS`；权重、`pack-trunk40/`、`logs/`、`sessions/` 里的运行产物一律不动。
根 `strata.toml` 由 `profiles/strata-16g.toml` 去掉 `../` 生成，所以两处的参数不会走偏。

**真机回归**（有目标显卡的机器上跑，每个发布轮的最后一步）：

```bash
.\strata-server.exe --config profiles\strata-12g.toml --port 8097      # 在交付目录里，另开一个终端
python tools/smoke_test.py --base http://127.0.0.1:8097
```

`tools/smoke_test.py` 按顺序查这几件事，也就是历史上真出过问题的地方：`/props` 报出的版本与
`VERSION` / `UPSTREAM.lock` 一致、模型加载、文本输出、长前缀复用、`/metrics` 的会话缓存计数、
图片输入、解码速度，以及 apply / preview / rollback 往返 —— 回滚后配置文件必须与 apply 之前逐字节相同。
每项打一行 `ok` 或 `FAIL`，全部通过返回 0；`--skip reuse,cache,image,benchmark,agent` 可以只跑快的部分，
`--unload` 在结束时卸载模型。

## 8. 网页的离线测试

```bash
node --check web/app.js
node tools/mdcheck.mjs                 # Markdown 渲染规则，21 个用例
node tools/web_smoke.js http://127.0.0.1:8099/   # 需要 Playwright；先用 --no-config 起一个不带引擎的服务
```

```bash
python tools/i18n_check.py          # 代码与 HTML 里出现的每个 tr()/data-i18n 键都要在 zh.json 里有条目
```

中文是完整维护的那一份语言文件，缺一个键就意味着中文界面里混进英文。其他语言允许不全，
`i18n.js` 会回退到代码里的英文原文，所以只对 `zh` 报错。`--show-unused` 会额外列出没有任何
字面调用的条目（很多键是运行时拼出来的，仅供参考）。

## 9. 常见问题

| 现象 | 原因 | 处理 |
|---|---|---|
| CMake 用了 `ld.exe` / `windres.exe` | 用了 w64devkit 的 CMake 或 ninja | 换官方 CMake，ninja 用 `tools/ninja.exe` 或不在 w64devkit 旁边的那个 |
| `Cannot find compiler 'cl.exe' in PATH` | vcvars 的输出被重定向到 nul，环境没导入 | 直接调用 `vcvars64.bat`，不要重定向 |
| `Invalid character escape '\P'` | `-D` 参数里传了带反斜杠的 Windows 路径 | RC/MT 路径用正斜杠 |
| `-std=c++20 is not defined` | nvcc 11.4 | `CMAKE_CUDA_STANDARD=17` |
| `cudaLaunchConfig_t` 未定义 | 缺 CUDA 12 的类型 | 确认 `--pre-include=cuda11_compat.hpp` 生效 |
| `movmatrix` 不是已知指令 | ptxas 11.4 | 补丁 0003 的 shuffle 回退 |
| `cicc died 0xC0000005` | nvcc 11.4 对某些构造崩溃（常见于 lambda 里的局部 constexpr、静态局部 lambda） | 按 [PATCHING.md](PATCHING.md) 的方法改写构造；0002 / 0004 里有现成例子 |
| `-Z build-std` 报缺标准库源 | 用了组件不全的 nightly | 用 `build-shell.ps1` 里固定的日期版本 |
| 升级 VC-LTL / YY-Thunks 后产物没变 | 它们是链接期输入，构建系统不按内容跟踪 | 脚本会检测资产更新并删除产物重链接；Rust 侧由 `build.rs` 的 `rerun-if-changed` 处理 |
| 在 Win7 上启动即失败，提示找不到某个 DLL | 二进制导入了 Win8+ 才有的 DLL | 跑 `tools/win7_audit.py`；`combase.dll` 这类问题按 `shell/crates/strata-server/win7/combase_thunks.c` 的做法处理 |

## 10. 改上游版本时

1. `python tools/upstream_check.py` 看有没有新 tag。
2. 改 `UPSTREAM.lock`，跑 `python tools/patch_doctor.py --check`，需要重做的补丁按
   [PATCHING.md](PATCHING.md) 处理。
3. 全量构建引擎与视觉，跑审计。
4. `cargo test --workspace --locked`、`node --check`、`node tools/mdcheck.mjs`。
5. 更新 `VERSION`、`shell/Cargo.toml`、`shell/crates/strata-server/src/lib.rs` 里的
   `UPSTREAM_VERSION`、`profiles/*.toml` 与 `strata.toml` 的头注释，以及文档里引用的版本号。
6. 如果上游网页有值得合并的改动，按 [web/UPSTREAM.md](../web/UPSTREAM.md) 记录基线并合并。
7. `python tools/sync_delivery.py` 刷新交付目录，在真机上跑一遍 `python tools/smoke_test.py`（第 7 节），
   全绿之后 `sha256sum -c SHA256SUMS` 校验一遍，清掉 `logs/`、`sessions/` 里的运行产物。
