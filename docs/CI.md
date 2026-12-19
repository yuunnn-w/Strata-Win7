# CI 与发布

三个工作流（`ci.yml`、`weekly.yml`、`resume.yml`）加两个可复用的 composite action
（`.github/actions/win7-assets`、`.github/actions/engine-toolchain`）。
全部跑在 GitHub 托管的 runner 上，不依赖任何本地或自建机器。

## 1. 什么时候会自动跑

自动触发只有两种情况：

1. **每周定时（`weekly.yml`，周一 03:17 UTC）检查上游。**
   - 上游最新 tag 与 `UPSTREAM.lock` 一致 → 只打印一条 notice，直接结束，**不构建、不测试、不发布**。
   - 上游有新 tag → 报错退出；顺手用新 tag 试一下补丁系列还能不能应用（不改 `UPSTREAM.lock`），
     把结论写进 issue，然后把仓库变量 `WIN7_CI_ENABLED` 设为 `false`（熔断）。构建 job 不运行。
2. **熔断后的修复推送（`resume.yml`，push 到 `main`）。**
   只有 CI 处于熔断状态（`WIN7_CI_ENABLED == "false"`）**并且**这次推送改到了
   `patches/`、`UPSTREAM.lock`、`tools/`、`assets/`、`.github/workflows/` 或 `shell/` 时，才跑完整流水线：
   锁校验 → 构建 → Win7 审计 → 网页测试 → 打包 → 发布 release → 解除熔断。
   其他 push（文档、网页、或者没动补丁的提交）什么都不触发。

熔断期间每周定时会被 `guard` 跳过；如果修复推送后流水线仍然失败（比如补丁还是失效），
熔断保持关闭，之后的推送只要不改上面那些路径就不会再触发。

手动入口：`ci.yml` 的 `workflow_dispatch` 跑一次全量校验（不发布）；`weekly.yml` 的
`workflow_dispatch` 勾选 `force` 可强制构建并发布；`resume.yml` 的 `workflow_dispatch` 无条件跑恢复流水线。

## 2. 三个工作流的 job

### ci.yml（手动全量校验，不发布）

| job | runner | 做什么 |
|---|---|---|
| `patch-check` | ubuntu | `python tools/patch_doctor.py --check` |
| `test-shell` | ubuntu | `cargo test --locked`（协议、tokenizer、chat、HTTP 端到端） |
| `tokenizer-golden` | ubuntu | 下载 Qwen4 的 tokenizer.json 与 chat template（13 MB，不含权重），生成 fixture GGUF，跑 15 组逐 token 对比 |
| `build-shell` | windows-2022 | 宿主目标的 `cargo build --release --locked` |
| `build-native` | windows-2022 | 装 VS2019 + CUDA 11.4.2 → `tools/build-engine.ps1` → `tools/build-vision.ps1` → 收集三个 CUDA 运行库 DLL，产出 `native-build` |
| `build-shell-win7` | windows-2022 | `win7-assets` → `nightly-2026-12-17` → `tools/build-shell.ps1 -Win7`，产出 `shell-win7` |
| `win7-audit` | windows-2022 | 对引擎、视觉、Win7 外壳跑 `tools/win7_audit.py`（含 YY.Depends.Analyzer），findings 必须为 0 |
| `test-web` | ubuntu | `node tools/mdcheck.mjs`、`python3 tools/i18n_check.py`、起一个不带引擎的服务跑 `tools/web_smoke.js`（Playwright + chromium） |
| `package` | windows-2022 | `tools/package.ps1` 产出 zip 与 `SHA256SUMS`（CUDA DLL 来自 `native-build` artifact） |

### weekly.yml（定时 + 手动）

`guard`（熔断检查）→ `upstream`（上游比对与诊断）→ 只有 `build == true` 时才跑
`build-native`、`build-shell-win7`、`win7-audit`、`test-web`、`publish`（内容与 ci 相同，多一步
“这个 pin 还没有 release 就发布一个”）。

`upstream` 这一步的漂移诊断：用 `git ls-remote` 找到最新 tag 和 commit，写一份临时的
`build/next.lock`，跑 `patch_doctor --check --lock build/next.lock --workdir .upstream-next`，
结果写进 issue：补丁还能应用（只差改 lock 并推送）还是已经失效（需要 rebase）。

### resume.yml（熔断后恢复）

`gate` → `upstream`（锁必须与上游一致）→ `build-native`、`build-shell-win7`、`test-web` →
`win7-audit` → `resume`（打包、`gh variable set WIN7_CI_ENABLED true`、发布 release、保留最近 4 个）。

`gate` 的判定逻辑：

```bash
workflow_dispatch                     -> run
vars.WIN7_CI_ENABLED != "false"       -> skip（没熔断，普通 push 不触发）
fused 且本次推送改了 patches/ UPSTREAM.lock tools/ assets/ .github/workflows/ shell/ -> run
否则                                  -> skip
```

## 3. 版本与 release

| 名称 | 含义 |
|---|---|
| `VERSION` | 外壳 + 补丁的版本，例如 `0.2.7` |
| `UPSTREAM.lock.product_version` | 上游产品版本，例如 `0.2.34` |
| `UPSTREAM.lock.engine_version` | 上游引擎版本，例如 `0.1.84` |
| release tag | `v<product_version>-win7.<run_number>` |
| release 标题 | `Strata 0.2.34 (Win7 / CUDA 11.4 / sm_75+sm_80+sm_86)` |

release 的 notes 用 `gh release create --generate-notes`，不单独维护 notes 文档。
发布内容是 `tools/package.ps1` 产出的 zip（不含权重）。只保留最近 4 个：

```bash
gh release list --limit 100 --json tagName,createdAt \
  | jq -r 'sort_by(.createdAt) | reverse | .[4:] | .[].tagName' \
  | xargs -r -n1 gh release delete --yes --cleanup-tag
```

先创建新的再删旧的；只删 tag，不动 `main`。

## 4. Runner 与工具链

| runner | 用途 | 有什么 |
|---|---|---|
| `ubuntu-latest` | 补丁检查、上游检查、Rust 测试、网页测试、tokenizer golden | Python、Rust、Node（装 Playwright 用） |
| `windows-2022` | 引擎/视觉构建、Win7 外壳构建、审计、打包 | CMake 3.31、Ninja 1.13、VS2022、Windows SDK 10.0.19041/22621/26100、Python、7-Zip |

托管 runner 缺两样东西，由 `.github/actions/engine-toolchain` 现装：

- **VS2019 Build Tools（MSVC 14.29）**：nvcc 11.4 只接受 2017–2019 的宿主编译器，镜像里的 VS2022 不行。
  只装 `Microsoft.VisualStudio.Component.VC.Tools.x86.x64` 一个组件，SDK 用镜像自带的。
- **CUDA 11.4.2**：只装 `nvcc`、`cudart`、`cublas`、`cublas_dev` 四个子包
  （`Jimver/cuda-toolkit`，network 安装）。路径就是脚本期望的
  `C:\Program Files\NVIDIA GPU Computing Toolkit\CUDA\v11.4`。

Win7 兼容库（VC-LTL5、YY-Thunks）由 `.github/actions/win7-assets` 处理：按
`assets/win7/assets.lock` 用 `tools/fetch-assets.ps1` 下载、校验 SHA256、解压到 `assets/win7/`，
并用 `actions/cache` 按 lock 哈希缓存。

托管 `windows-2022` 磁盘约 14 GB，所以只装必要组件、安装后删除引导程序，构建脚本按 CPU 核数
自适应并发（`build-engine.ps1` / `build-vision.ps1` 里 `$jobs`）。引擎的完整构建在这个 runner 上
约 40–60 分钟，所以自动流程只在有新版本时才跑它。

## 5. 权限与变量

| 名称 | 类型 | 用途 |
|---|---|---|
| `WIN7_CI_ENABLED` | repository variable | 熔断开关；`false` 时 weekly 跳过、resume 只看修复推送 |
| `CI_ADMIN_TOKEN` | secret（fine-grained PAT） | 写 Actions variables、开 issue |
| `GITHUB_TOKEN` | 自动 | 检出、上传 artifact、创建 release |

第三方二进制只从 `assets/win7/assets.lock` 里固定了 SHA256 的 URL 取；Python 工具依赖标准库。
不在日志里打印 token。

## 6. 失败时

| 失败 | 行为 |
|---|---|
| 周更发现上游新 tag | `upstream` 失败；`WIN7_CI_ENABLED=false`；开 issue（含补丁诊断结论）；不构建 |
| 熔断后的修复推送里补丁仍不能应用 | resume 失败；熔断保持 `false`；不发布；后续不改补丁的推送被 `gate` 跳过 |
| 构建或测试失败 | 该次运行失败，不发布，不改变熔断状态 |
| Win7 审计 findings > 0 | 失败，不发布 |
| 发布失败 | 不删除旧 release |
